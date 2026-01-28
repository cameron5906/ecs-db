//! Streaming result interface for query execution.
//!
//! This module provides the `ResultStream` trait for streaming query results
//! in batches, allowing efficient processing of large result sets without
//! loading everything into memory.
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_query::executor::{QueryExecutor, QueryOptions, ResultStream};
//!
//! let executor: Box<dyn QueryExecutor> = /* ... */;
//! let mut stream = executor.execute_streaming(&plan, &options)?;
//!
//! while let Some(batch) = stream.next_batch()? {
//!     for entity in batch {
//!         println!("Entity: {:?}", entity.entity_id);
//!     }
//! }
//! ```

use std::time::{Duration, Instant};

use super::query::{EntityQueryResult, ExecutionStats, QueryError, QueryResult};

/// Streaming result interface for query execution.
///
/// This trait allows consuming query results in batches, supporting
/// efficient memory usage for large result sets and enabling early
/// termination via cancellation.
pub trait ResultStream: Send {
    /// Get the next batch of results.
    ///
    /// Returns `Ok(Some(batch))` if more results are available,
    /// `Ok(None)` if the stream is exhausted, or an error.
    fn next_batch(&mut self) -> QueryResult<Option<Vec<EntityQueryResult>>>;

    /// Get current execution statistics.
    ///
    /// Returns `None` if statistics collection was not enabled.
    fn stats(&self) -> Option<&ExecutionStats>;

    /// Cancel the stream.
    ///
    /// After cancellation, `next_batch()` will return `Ok(None)`.
    fn cancel(&mut self);

    /// Check if stream is exhausted.
    fn is_exhausted(&self) -> bool;

    /// Check if stream was cancelled.
    fn is_cancelled(&self) -> bool;

    /// Get the batch size being used.
    fn batch_size(&self) -> usize;
}

/// A simple in-memory result stream.
///
/// This is useful for testing and for small result sets that
/// are already fully materialized.
pub struct VecResultStream {
    entities: Vec<EntityQueryResult>,
    position: usize,
    batch_size: usize,
    cancelled: bool,
    stats: Option<ExecutionStats>,
    start_time: Instant,
}

impl VecResultStream {
    /// Create a new stream from a vector of entities.
    pub fn new(entities: Vec<EntityQueryResult>, batch_size: usize) -> Self {
        Self {
            entities,
            position: 0,
            batch_size,
            cancelled: false,
            stats: None,
            start_time: Instant::now(),
        }
    }

    /// Create a stream with statistics collection enabled.
    pub fn with_stats(mut self) -> Self {
        self.stats = Some(ExecutionStats::new());
        self
    }

    /// Get total number of entities in the stream.
    pub fn total_count(&self) -> usize {
        self.entities.len()
    }

    /// Get number of entities already consumed.
    pub fn consumed(&self) -> usize {
        self.position
    }

    /// Get number of entities remaining.
    pub fn remaining(&self) -> usize {
        self.entities.len().saturating_sub(self.position)
    }
}

impl ResultStream for VecResultStream {
    fn next_batch(&mut self) -> QueryResult<Option<Vec<EntityQueryResult>>> {
        if self.cancelled || self.position >= self.entities.len() {
            return Ok(None);
        }

        let end = (self.position + self.batch_size).min(self.entities.len());
        let batch = self.entities[self.position..end].to_vec();

        self.position = end;

        if let Some(ref mut stats) = self.stats {
            stats.batches_processed += 1;
            stats.entities_matched += batch.len();
            stats.execution_time = self.start_time.elapsed();
        }

        Ok(Some(batch))
    }

    fn stats(&self) -> Option<&ExecutionStats> {
        self.stats.as_ref()
    }

    fn cancel(&mut self) {
        self.cancelled = true;
    }

    fn is_exhausted(&self) -> bool {
        self.position >= self.entities.len()
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    fn batch_size(&self) -> usize {
        self.batch_size
    }
}

/// An empty result stream.
pub struct EmptyResultStream {
    stats: Option<ExecutionStats>,
}

impl EmptyResultStream {
    /// Create a new empty stream.
    pub fn new() -> Self {
        Self { stats: None }
    }

    /// Create an empty stream with stats.
    pub fn with_stats() -> Self {
        Self {
            stats: Some(ExecutionStats::new()),
        }
    }
}

impl Default for EmptyResultStream {
    fn default() -> Self {
        Self::new()
    }
}

impl ResultStream for EmptyResultStream {
    fn next_batch(&mut self) -> QueryResult<Option<Vec<EntityQueryResult>>> {
        Ok(None)
    }

    fn stats(&self) -> Option<&ExecutionStats> {
        self.stats.as_ref()
    }

    fn cancel(&mut self) {
        // No-op for empty stream
    }

    fn is_exhausted(&self) -> bool {
        true
    }

    fn is_cancelled(&self) -> bool {
        false
    }

    fn batch_size(&self) -> usize {
        0
    }
}

/// A stream that wraps another stream with timeout checking.
pub struct TimeoutStream<S: ResultStream> {
    inner: S,
    timeout: Duration,
    start: Instant,
    timed_out: bool,
}

impl<S: ResultStream> TimeoutStream<S> {
    /// Create a new timeout-wrapped stream.
    pub fn new(inner: S, timeout: Duration) -> Self {
        Self {
            inner,
            timeout,
            start: Instant::now(),
            timed_out: false,
        }
    }

    /// Check if timeout has been exceeded.
    pub fn is_timed_out(&self) -> bool {
        self.timed_out
    }

    /// Get elapsed time.
    pub fn elapsed(&self) -> Duration {
        self.start.elapsed()
    }

    /// Get remaining time before timeout.
    pub fn remaining_time(&self) -> Option<Duration> {
        self.timeout.checked_sub(self.start.elapsed())
    }
}

impl<S: ResultStream> ResultStream for TimeoutStream<S> {
    fn next_batch(&mut self) -> QueryResult<Option<Vec<EntityQueryResult>>> {
        if self.timed_out {
            return Err(QueryError::Timeout(self.timeout));
        }

        if self.start.elapsed() > self.timeout {
            self.timed_out = true;
            return Err(QueryError::Timeout(self.timeout));
        }

        self.inner.next_batch()
    }

    fn stats(&self) -> Option<&ExecutionStats> {
        self.inner.stats()
    }

    fn cancel(&mut self) {
        self.inner.cancel();
    }

    fn is_exhausted(&self) -> bool {
        self.timed_out || self.inner.is_exhausted()
    }

    fn is_cancelled(&self) -> bool {
        self.inner.is_cancelled()
    }

    fn batch_size(&self) -> usize {
        self.inner.batch_size()
    }
}

/// A stream that applies limit and offset.
pub struct LimitOffsetStream<S: ResultStream> {
    inner: S,
    limit: Option<usize>,
    offset: usize,
    emitted: usize,
    skipped: usize,
}

impl<S: ResultStream> LimitOffsetStream<S> {
    /// Create a new limit/offset wrapped stream.
    pub fn new(inner: S, limit: Option<usize>, offset: usize) -> Self {
        Self {
            inner,
            limit,
            offset,
            emitted: 0,
            skipped: 0,
        }
    }

    /// Get number of entities emitted so far.
    pub fn emitted(&self) -> usize {
        self.emitted
    }

    /// Get number of entities skipped.
    pub fn skipped(&self) -> usize {
        self.skipped
    }
}

impl<S: ResultStream> ResultStream for LimitOffsetStream<S> {
    fn next_batch(&mut self) -> QueryResult<Option<Vec<EntityQueryResult>>> {
        // Check if we've hit the limit
        if let Some(limit) = self.limit {
            if self.emitted >= limit {
                return Ok(None);
            }
        }

        loop {
            let batch = match self.inner.next_batch()? {
                Some(b) => b,
                None => return Ok(None),
            };

            let mut result = Vec::new();

            for entity in batch {
                // Handle offset
                if self.skipped < self.offset {
                    self.skipped += 1;
                    continue;
                }

                // Handle limit
                if let Some(limit) = self.limit {
                    if self.emitted >= limit {
                        break;
                    }
                }

                result.push(entity);
                self.emitted += 1;
            }

            if !result.is_empty() {
                return Ok(Some(result));
            }

            // If result is empty but we haven't finished skipping offset,
            // the loop will continue to get more batches.
            // If we've finished skipping and still got empty, also continue
            // (the inner stream may have more data).
        }
    }

    fn stats(&self) -> Option<&ExecutionStats> {
        self.inner.stats()
    }

    fn cancel(&mut self) {
        self.inner.cancel();
    }

    fn is_exhausted(&self) -> bool {
        if let Some(limit) = self.limit {
            if self.emitted >= limit {
                return true;
            }
        }
        self.inner.is_exhausted()
    }

    fn is_cancelled(&self) -> bool {
        self.inner.is_cancelled()
    }

    fn batch_size(&self) -> usize {
        self.inner.batch_size()
    }
}

/// Helper to collect all results from a stream.
pub fn collect_stream(
    stream: &mut dyn ResultStream,
) -> QueryResult<Vec<EntityQueryResult>> {
    let mut results = Vec::new();

    while let Some(batch) = stream.next_batch()? {
        results.extend(batch);
    }

    Ok(results)
}

/// Helper to count results without collecting them.
pub fn count_stream(stream: &mut dyn ResultStream) -> QueryResult<usize> {
    let mut count = 0;

    while let Some(batch) = stream.next_batch()? {
        count += batch.len();
    }

    Ok(count)
}

/// Helper to check if stream has any results.
pub fn stream_exists(stream: &mut dyn ResultStream) -> QueryResult<bool> {
    match stream.next_batch()? {
        Some(batch) => Ok(!batch.is_empty()),
        None => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn make_entities(count: usize) -> Vec<EntityQueryResult> {
        (0..count)
            .map(|_| EntityQueryResult::new(Uuid::new_v4()))
            .collect()
    }

    #[test]
    fn test_vec_result_stream() {
        let entities = make_entities(10);
        let mut stream = VecResultStream::new(entities, 3);

        assert_eq!(stream.total_count(), 10);
        assert_eq!(stream.remaining(), 10);
        assert!(!stream.is_exhausted());

        let batch1 = stream.next_batch().unwrap().unwrap();
        assert_eq!(batch1.len(), 3);
        assert_eq!(stream.consumed(), 3);
        assert_eq!(stream.remaining(), 7);

        let batch2 = stream.next_batch().unwrap().unwrap();
        assert_eq!(batch2.len(), 3);

        let batch3 = stream.next_batch().unwrap().unwrap();
        assert_eq!(batch3.len(), 3);

        let batch4 = stream.next_batch().unwrap().unwrap();
        assert_eq!(batch4.len(), 1);

        assert!(stream.next_batch().unwrap().is_none());
        assert!(stream.is_exhausted());
    }

    #[test]
    fn test_vec_result_stream_with_stats() {
        let entities = make_entities(5);
        let mut stream = VecResultStream::new(entities, 2).with_stats();

        stream.next_batch().unwrap();
        stream.next_batch().unwrap();
        stream.next_batch().unwrap();

        let stats = stream.stats().unwrap();
        assert_eq!(stats.batches_processed, 3);
        assert_eq!(stats.entities_matched, 5);
    }

    #[test]
    fn test_vec_result_stream_cancel() {
        let entities = make_entities(10);
        let mut stream = VecResultStream::new(entities, 3);

        stream.next_batch().unwrap();
        stream.cancel();

        assert!(stream.is_cancelled());
        assert!(stream.next_batch().unwrap().is_none());
    }

    #[test]
    fn test_empty_result_stream() {
        let mut stream = EmptyResultStream::new();

        assert!(stream.is_exhausted());
        assert!(stream.next_batch().unwrap().is_none());
        assert_eq!(stream.batch_size(), 0);
    }

    #[test]
    fn test_timeout_stream() {
        let entities = make_entities(10);
        let inner = VecResultStream::new(entities, 3);
        let mut stream = TimeoutStream::new(inner, Duration::from_secs(60));

        assert!(!stream.is_timed_out());
        assert!(stream.remaining_time().is_some());

        let batch = stream.next_batch().unwrap().unwrap();
        assert_eq!(batch.len(), 3);
    }

    #[test]
    fn test_timeout_stream_expired() {
        let entities = make_entities(10);
        let inner = VecResultStream::new(entities, 3);
        let mut stream = TimeoutStream::new(inner, Duration::from_nanos(1));

        // Sleep briefly to ensure timeout
        std::thread::sleep(Duration::from_micros(10));

        let result = stream.next_batch();
        assert!(matches!(result, Err(QueryError::Timeout(_))));
        assert!(stream.is_timed_out());
    }

    #[test]
    fn test_limit_offset_stream() {
        let entities = make_entities(10);
        let inner = VecResultStream::new(entities, 3);
        let mut stream = LimitOffsetStream::new(inner, Some(5), 2);

        let mut total = 0;
        while let Some(batch) = stream.next_batch().unwrap() {
            total += batch.len();
        }

        assert_eq!(total, 5);
        assert_eq!(stream.emitted(), 5);
        assert_eq!(stream.skipped(), 2);
    }

    #[test]
    fn test_limit_offset_stream_offset_only() {
        let entities = make_entities(10);
        let inner = VecResultStream::new(entities, 3);
        let mut stream = LimitOffsetStream::new(inner, None, 3);

        let mut total = 0;
        while let Some(batch) = stream.next_batch().unwrap() {
            total += batch.len();
        }

        assert_eq!(total, 7); // 10 - 3 offset
    }

    #[test]
    fn test_limit_offset_stream_limit_only() {
        let entities = make_entities(10);
        let inner = VecResultStream::new(entities, 3);
        let mut stream = LimitOffsetStream::new(inner, Some(4), 0);

        let mut total = 0;
        while let Some(batch) = stream.next_batch().unwrap() {
            total += batch.len();
        }

        assert_eq!(total, 4);
    }

    #[test]
    fn test_collect_stream() {
        let entities = make_entities(5);
        let mut stream = VecResultStream::new(entities, 2);

        let collected = collect_stream(&mut stream).unwrap();
        assert_eq!(collected.len(), 5);
    }

    #[test]
    fn test_count_stream() {
        let entities = make_entities(7);
        let mut stream = VecResultStream::new(entities, 3);

        let count = count_stream(&mut stream).unwrap();
        assert_eq!(count, 7);
    }

    #[test]
    fn test_stream_exists() {
        let entities = make_entities(3);
        let mut stream = VecResultStream::new(entities, 2);

        assert!(stream_exists(&mut stream).unwrap());

        let mut empty = EmptyResultStream::new();
        assert!(!stream_exists(&mut empty).unwrap());
    }
}
