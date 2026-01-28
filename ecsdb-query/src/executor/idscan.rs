//! ID scan executors for direct entity lookup.
//!
//! This module provides executors that scan entities by direct ID lookup,
//! which is the most efficient access path when entity IDs are already known.
//!
//! # Executor Variants
//!
//! - [`IdScanExecutor`]: Basic ID list scanning
//! - [`SortedIdScanExecutor`]: Optimized for sorted IDs with seek support
//! - [`SingleIdExecutor`]: Fast path for single entity lookup
//! - [`IdScanBuilder`]: Builder for automatic executor selection
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_query::executor::{IdScanExecutor, PlanExecutor};
//! use uuid::Uuid;
//!
//! let ids = vec![Uuid::new_v4(), Uuid::new_v4()];
//! let mut executor = IdScanExecutor::new(ids);
//!
//! while let Some(batch) = executor.next_batch()? {
//!     for id in batch.entity_ids {
//!         println!("Entity: {}", id);
//!     }
//! }
//! ```

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::time::Instant;

use uuid::Uuid;

use super::plan_executor::{EntityBatch, PlanExecutor};
use super::query::{NodeExecutionStats, QueryError, QueryResult};
use super::vectorized::DEFAULT_BATCH_SIZE;

/// Trait for validating entity existence.
///
/// Implementations can check against storage, in-memory sets, or always return true.
pub trait EntityValidator: Send + Sync {
    /// Check if an entity exists.
    fn exists(&self, entity_id: Uuid) -> bool;

    /// Batch check entity existence.
    fn batch_exists(&self, entity_ids: &[Uuid]) -> Vec<bool> {
        entity_ids.iter().map(|id| self.exists(*id)).collect()
    }
}

/// Validator that accepts all entities.
#[derive(Debug, Clone, Default)]
pub struct AcceptAllValidator;

impl EntityValidator for AcceptAllValidator {
    fn exists(&self, _entity_id: Uuid) -> bool {
        true
    }

    fn batch_exists(&self, entity_ids: &[Uuid]) -> Vec<bool> {
        vec![true; entity_ids.len()]
    }
}

/// Validator backed by a set of known entity IDs.
#[derive(Debug, Clone)]
pub struct SetValidator {
    valid_ids: HashSet<Uuid>,
}

impl SetValidator {
    /// Create a new set validator.
    pub fn new(valid_ids: HashSet<Uuid>) -> Self {
        Self { valid_ids }
    }

    /// Create from a vector of IDs.
    pub fn from_vec(ids: Vec<Uuid>) -> Self {
        Self {
            valid_ids: ids.into_iter().collect(),
        }
    }
}

impl EntityValidator for SetValidator {
    fn exists(&self, entity_id: Uuid) -> bool {
        self.valid_ids.contains(&entity_id)
    }
}

/// Statistics for ID scan operations.
#[derive(Debug, Clone, Default)]
pub struct IdScanStats {
    /// Total entities requested.
    pub entities_requested: usize,
    /// Entities found (valid).
    pub entities_found: usize,
    /// Entities missing (invalid).
    pub entities_missing: usize,
    /// Batches produced.
    pub batches_produced: usize,
}

/// Executor that scans entities by direct ID lookup.
///
/// This executor iterates through a list of entity IDs, optionally
/// validating their existence, and yields batches of valid IDs.
pub struct IdScanExecutor {
    /// Entity IDs to scan.
    entity_ids: VecDeque<Uuid>,
    /// Original IDs for reset.
    original_ids: Vec<Uuid>,
    /// Entity validator.
    validator: Arc<dyn EntityValidator>,
    /// Batch size for retrieval.
    batch_size: usize,
    /// Whether to skip missing entities.
    skip_missing: bool,
    /// Execution statistics.
    stats: IdScanStats,
    /// Start time for timing.
    start_time: Instant,
}

impl IdScanExecutor {
    /// Create a new ID scan executor.
    pub fn new(entity_ids: Vec<Uuid>) -> Self {
        let len = entity_ids.len();
        Self {
            entity_ids: entity_ids.clone().into(),
            original_ids: entity_ids,
            validator: Arc::new(AcceptAllValidator),
            batch_size: DEFAULT_BATCH_SIZE,
            skip_missing: true,
            stats: IdScanStats {
                entities_requested: len,
                ..Default::default()
            },
            start_time: Instant::now(),
        }
    }

    /// Set the entity validator.
    pub fn with_validator(mut self, validator: Arc<dyn EntityValidator>) -> Self {
        self.validator = validator;
        self
    }

    /// Set the batch size.
    pub fn with_batch_size(mut self, batch_size: usize) -> Self {
        self.batch_size = batch_size.max(1);
        self
    }

    /// Set whether to skip missing entities.
    pub fn with_skip_missing(mut self, skip: bool) -> Self {
        self.skip_missing = skip;
        self
    }

    /// Get remaining entity count.
    pub fn remaining(&self) -> usize {
        self.entity_ids.len()
    }

    /// Get the statistics.
    pub fn scan_stats(&self) -> &IdScanStats {
        &self.stats
    }
}

impl PlanExecutor for IdScanExecutor {
    fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        if self.entity_ids.is_empty() {
            return Ok(None);
        }

        let batch_count = self.batch_size.min(self.entity_ids.len());
        let batch_ids: Vec<Uuid> = self.entity_ids.drain(..batch_count).collect();

        let exists = self.validator.batch_exists(&batch_ids);

        let mut valid_ids = Vec::with_capacity(batch_count);

        for (id, exists) in batch_ids.iter().zip(exists.iter()) {
            if *exists {
                valid_ids.push(*id);
                self.stats.entities_found += 1;
            } else {
                self.stats.entities_missing += 1;

                if !self.skip_missing {
                    return Err(QueryError::Internal(format!(
                        "Entity not found: {}",
                        id
                    )));
                }
            }
        }

        if valid_ids.is_empty() {
            return self.next_batch();
        }

        self.stats.batches_produced += 1;

        Ok(Some(
            EntityBatch::new(valid_ids).with_sequence(self.stats.batches_produced as u64 - 1),
        ))
    }

    fn reset(&mut self) -> QueryResult<()> {
        self.entity_ids = self.original_ids.clone().into();
        self.stats = IdScanStats {
            entities_requested: self.original_ids.len(),
            ..Default::default()
        };
        self.start_time = Instant::now();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "IdScan".to_string(),
            execution_time: self.start_time.elapsed(),
            rows_input: self.stats.entities_requested,
            rows_output: self.stats.entities_found,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        Some(self.stats.entities_requested)
    }
}

/// Executor optimized for sorted ID lists.
///
/// This executor sorts IDs for sequential access patterns and supports
/// seeking to a specific position.
pub struct SortedIdScanExecutor {
    /// Sorted entity IDs.
    sorted_ids: Vec<Uuid>,
    /// Current position.
    position: usize,
    /// Entity validator.
    validator: Arc<dyn EntityValidator>,
    /// Batch size.
    batch_size: usize,
    /// Statistics.
    stats: IdScanStats,
    /// Start time.
    start_time: Instant,
}

impl SortedIdScanExecutor {
    /// Create a new sorted ID scan executor.
    pub fn new(mut entity_ids: Vec<Uuid>) -> Self {
        entity_ids.sort();
        entity_ids.dedup();

        let len = entity_ids.len();

        Self {
            sorted_ids: entity_ids,
            position: 0,
            validator: Arc::new(AcceptAllValidator),
            batch_size: DEFAULT_BATCH_SIZE,
            stats: IdScanStats {
                entities_requested: len,
                ..Default::default()
            },
            start_time: Instant::now(),
        }
    }

    /// Set the entity validator.
    pub fn with_validator(mut self, validator: Arc<dyn EntityValidator>) -> Self {
        self.validator = validator;
        self
    }

    /// Set the batch size.
    pub fn with_batch_size(mut self, batch_size: usize) -> Self {
        self.batch_size = batch_size.max(1);
        self
    }

    /// Get remaining entity count.
    pub fn remaining(&self) -> usize {
        self.sorted_ids.len().saturating_sub(self.position)
    }

    /// Get the current position.
    pub fn position(&self) -> usize {
        self.position
    }

    /// Get the statistics.
    pub fn scan_stats(&self) -> &IdScanStats {
        &self.stats
    }
}

impl PlanExecutor for SortedIdScanExecutor {
    fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        if self.position >= self.sorted_ids.len() {
            return Ok(None);
        }

        let end = (self.position + self.batch_size).min(self.sorted_ids.len());
        let batch_ids = &self.sorted_ids[self.position..end];

        let exists = self.validator.batch_exists(batch_ids);

        let valid_ids: Vec<Uuid> = batch_ids
            .iter()
            .zip(exists.iter())
            .filter_map(|(id, &exists)| if exists { Some(*id) } else { None })
            .collect();

        self.position = end;
        self.stats.entities_found += valid_ids.len();
        self.stats.entities_missing += batch_ids.len() - valid_ids.len();
        self.stats.batches_produced += 1;

        if valid_ids.is_empty() {
            return self.next_batch();
        }

        Ok(Some(
            EntityBatch::new(valid_ids).with_sequence(self.stats.batches_produced as u64 - 1),
        ))
    }

    fn reset(&mut self) -> QueryResult<()> {
        self.position = 0;
        self.stats = IdScanStats {
            entities_requested: self.sorted_ids.len(),
            ..Default::default()
        };
        self.start_time = Instant::now();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "SortedIdScan".to_string(),
            execution_time: self.start_time.elapsed(),
            rows_input: self.stats.entities_requested,
            rows_output: self.stats.entities_found,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        Some(self.sorted_ids.len().saturating_sub(self.position))
    }

    fn supports_seek(&self) -> bool {
        true
    }

    fn seek(&mut self, entity_id: Uuid) -> QueryResult<()> {
        match self.sorted_ids.binary_search(&entity_id) {
            Ok(pos) => {
                self.position = pos;
                Ok(())
            }
            Err(pos) => {
                self.position = pos;
                Ok(())
            }
        }
    }
}

/// Executor for single entity lookup (optimized fast path).
pub struct SingleIdExecutor {
    /// The entity ID to look up.
    entity_id: Uuid,
    /// Entity validator.
    validator: Arc<dyn EntityValidator>,
    /// Whether execution is complete.
    executed: bool,
    /// Whether the entity was found.
    found: bool,
    /// Start time.
    start_time: Instant,
}

impl SingleIdExecutor {
    /// Create a new single ID executor.
    pub fn new(entity_id: Uuid) -> Self {
        Self {
            entity_id,
            validator: Arc::new(AcceptAllValidator),
            executed: false,
            found: false,
            start_time: Instant::now(),
        }
    }

    /// Set the entity validator.
    pub fn with_validator(mut self, validator: Arc<dyn EntityValidator>) -> Self {
        self.validator = validator;
        self
    }

    /// Get the entity ID.
    pub fn entity_id(&self) -> Uuid {
        self.entity_id
    }

    /// Check if the entity was found.
    pub fn was_found(&self) -> bool {
        self.found
    }
}

impl PlanExecutor for SingleIdExecutor {
    fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        if self.executed {
            return Ok(None);
        }

        self.executed = true;

        if !self.validator.exists(self.entity_id) {
            self.found = false;
            return Ok(None);
        }

        self.found = true;
        Ok(Some(EntityBatch::new(vec![self.entity_id]).with_sequence(0)))
    }

    fn reset(&mut self) -> QueryResult<()> {
        self.executed = false;
        self.found = false;
        self.start_time = Instant::now();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "SingleId".to_string(),
            execution_time: self.start_time.elapsed(),
            rows_input: 1,
            rows_output: if self.found { 1 } else { 0 },
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        Some(1)
    }
}

/// Builder for creating ID scan executors with automatic selection.
pub struct IdScanBuilder {
    /// Entity validator.
    validator: Arc<dyn EntityValidator>,
    /// Batch size.
    batch_size: usize,
    /// Whether to skip missing entities.
    skip_missing: bool,
    /// Threshold for using sorted executor.
    sorted_threshold: usize,
}

impl IdScanBuilder {
    /// Create a new ID scan builder.
    pub fn new() -> Self {
        Self {
            validator: Arc::new(AcceptAllValidator),
            batch_size: DEFAULT_BATCH_SIZE,
            skip_missing: true,
            sorted_threshold: 100,
        }
    }

    /// Set the entity validator.
    pub fn validator(mut self, validator: Arc<dyn EntityValidator>) -> Self {
        self.validator = validator;
        self
    }

    /// Set the batch size.
    pub fn batch_size(mut self, size: usize) -> Self {
        self.batch_size = size.max(1);
        self
    }

    /// Set whether to skip missing entities.
    pub fn skip_missing(mut self, skip: bool) -> Self {
        self.skip_missing = skip;
        self
    }

    /// Set the threshold for using sorted executor.
    pub fn sorted_threshold(mut self, threshold: usize) -> Self {
        self.sorted_threshold = threshold;
        self
    }

    /// Build an executor for a list of entity IDs.
    ///
    /// Automatically selects the best executor based on the ID count:
    /// - Empty list: Returns EmptyExecutor
    /// - Single ID: Returns SingleIdExecutor
    /// - > sorted_threshold IDs: Returns SortedIdScanExecutor
    /// - Otherwise: Returns IdScanExecutor
    pub fn build(self, entity_ids: Vec<Uuid>) -> Box<dyn PlanExecutor> {
        match entity_ids.len() {
            0 => Box::new(super::plan_executor::EmptyExecutor::new()),
            1 => Box::new(
                SingleIdExecutor::new(entity_ids[0]).with_validator(self.validator),
            ),
            n if n > self.sorted_threshold => Box::new(
                SortedIdScanExecutor::new(entity_ids)
                    .with_validator(self.validator)
                    .with_batch_size(self.batch_size),
            ),
            _ => Box::new(
                IdScanExecutor::new(entity_ids)
                    .with_validator(self.validator)
                    .with_batch_size(self.batch_size)
                    .with_skip_missing(self.skip_missing),
            ),
        }
    }

    /// Build a single ID executor.
    pub fn build_single(self, entity_id: Uuid) -> SingleIdExecutor {
        SingleIdExecutor::new(entity_id).with_validator(self.validator)
    }

    /// Build a sorted ID scan executor.
    pub fn build_sorted(self, entity_ids: Vec<Uuid>) -> SortedIdScanExecutor {
        SortedIdScanExecutor::new(entity_ids)
            .with_validator(self.validator)
            .with_batch_size(self.batch_size)
    }
}

impl Default for IdScanBuilder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_ids(count: usize) -> Vec<Uuid> {
        (0..count).map(|_| Uuid::new_v4()).collect()
    }

    #[test]
    fn test_id_scan_executor_basic() {
        let ids = make_ids(10);
        let mut executor = IdScanExecutor::new(ids.clone());

        let mut collected = Vec::new();
        while let Some(batch) = executor.next_batch().unwrap() {
            collected.extend(batch.entity_ids);
        }

        assert_eq!(collected, ids);
        assert_eq!(executor.scan_stats().entities_found, 10);
        assert_eq!(executor.scan_stats().entities_missing, 0);
    }

    #[test]
    fn test_id_scan_executor_batching() {
        let ids = make_ids(25);
        let mut executor = IdScanExecutor::new(ids).with_batch_size(10);

        let mut batch_count = 0;
        while let Some(batch) = executor.next_batch().unwrap() {
            batch_count += 1;
            if batch_count < 3 {
                assert_eq!(batch.len(), 10);
            } else {
                assert_eq!(batch.len(), 5);
            }
        }

        assert_eq!(batch_count, 3);
    }

    #[test]
    fn test_id_scan_executor_with_validator() {
        let ids = make_ids(10);
        let valid_set: HashSet<Uuid> = ids[0..5].iter().copied().collect();
        let validator = Arc::new(SetValidator::new(valid_set));

        let mut executor = IdScanExecutor::new(ids).with_validator(validator);

        let mut collected = Vec::new();
        while let Some(batch) = executor.next_batch().unwrap() {
            collected.extend(batch.entity_ids);
        }

        assert_eq!(collected.len(), 5);
        assert_eq!(executor.scan_stats().entities_found, 5);
        assert_eq!(executor.scan_stats().entities_missing, 5);
    }

    #[test]
    fn test_id_scan_executor_reset() {
        let ids = make_ids(5);
        let mut executor = IdScanExecutor::new(ids.clone());

        executor.next_batch().unwrap();
        executor.next_batch().unwrap();
        assert!(executor.remaining() < 5);

        executor.reset().unwrap();
        assert_eq!(executor.remaining(), 5);

        let mut collected = Vec::new();
        while let Some(batch) = executor.next_batch().unwrap() {
            collected.extend(batch.entity_ids);
        }
        assert_eq!(collected, ids);
    }

    #[test]
    fn test_id_scan_executor_stats() {
        let ids = make_ids(10);
        let mut executor = IdScanExecutor::new(ids);

        while executor.next_batch().unwrap().is_some() {}

        let stats = executor.stats();
        assert_eq!(stats.node_type, "IdScan");
        assert_eq!(stats.rows_input, 10);
        assert_eq!(stats.rows_output, 10);
    }

    #[test]
    fn test_sorted_id_scan_executor_basic() {
        let ids = make_ids(10);
        let mut executor = SortedIdScanExecutor::new(ids.clone());

        let mut collected = Vec::new();
        while let Some(batch) = executor.next_batch().unwrap() {
            collected.extend(batch.entity_ids);
        }

        assert_eq!(collected.len(), 10);
        let mut sorted_ids = ids;
        sorted_ids.sort();
        assert_eq!(collected, sorted_ids);
    }

    #[test]
    fn test_sorted_id_scan_executor_dedup() {
        let mut ids = make_ids(5);
        ids.extend(ids.clone());
        assert_eq!(ids.len(), 10);

        let executor = SortedIdScanExecutor::new(ids);
        assert_eq!(executor.remaining(), 5);
    }

    #[test]
    fn test_sorted_id_scan_executor_seek() {
        let ids = make_ids(100);
        let mut sorted_ids = ids.clone();
        sorted_ids.sort();

        let mut executor = SortedIdScanExecutor::new(ids);

        let target = sorted_ids[50];
        executor.seek(target).unwrap();

        assert_eq!(executor.position(), 50);
        assert_eq!(executor.remaining(), 50);
    }

    #[test]
    fn test_sorted_id_scan_executor_seek_not_found() {
        let ids = make_ids(10);
        let mut executor = SortedIdScanExecutor::new(ids);

        let non_existent = Uuid::new_v4();
        executor.seek(non_existent).unwrap();
    }

    #[test]
    fn test_sorted_id_scan_executor_reset() {
        let ids = make_ids(10);
        let mut executor = SortedIdScanExecutor::new(ids);

        executor.next_batch().unwrap();
        assert!(executor.position() > 0);

        executor.reset().unwrap();
        assert_eq!(executor.position(), 0);
    }

    #[test]
    fn test_single_id_executor_found() {
        let id = Uuid::new_v4();
        let mut executor = SingleIdExecutor::new(id);

        let batch = executor.next_batch().unwrap().unwrap();
        assert_eq!(batch.entity_ids, vec![id]);
        assert!(executor.was_found());

        assert!(executor.next_batch().unwrap().is_none());
    }

    #[test]
    fn test_single_id_executor_not_found() {
        let id = Uuid::new_v4();
        let validator = Arc::new(SetValidator::new(HashSet::new()));
        let mut executor = SingleIdExecutor::new(id).with_validator(validator);

        assert!(executor.next_batch().unwrap().is_none());
        assert!(!executor.was_found());
    }

    #[test]
    fn test_single_id_executor_reset() {
        let id = Uuid::new_v4();
        let mut executor = SingleIdExecutor::new(id);

        executor.next_batch().unwrap();
        assert!(executor.next_batch().unwrap().is_none());

        executor.reset().unwrap();
        let batch = executor.next_batch().unwrap().unwrap();
        assert_eq!(batch.entity_ids, vec![id]);
    }

    #[test]
    fn test_single_id_executor_stats() {
        let id = Uuid::new_v4();
        let mut executor = SingleIdExecutor::new(id);

        executor.next_batch().unwrap();

        let stats = executor.stats();
        assert_eq!(stats.node_type, "SingleId");
        assert_eq!(stats.rows_input, 1);
        assert_eq!(stats.rows_output, 1);
    }

    #[test]
    fn test_id_scan_builder_empty() {
        let mut executor = IdScanBuilder::new().build(vec![]);
        assert!(executor.next_batch().unwrap().is_none());
    }

    #[test]
    fn test_id_scan_builder_single() {
        let id = Uuid::new_v4();
        let mut executor = IdScanBuilder::new().build(vec![id]);

        let batch = executor.next_batch().unwrap().unwrap();
        assert_eq!(batch.entity_ids, vec![id]);
    }

    #[test]
    fn test_id_scan_builder_small_list() {
        let ids = make_ids(50);
        let executor = IdScanBuilder::new().sorted_threshold(100).build(ids.clone());

        let stats = executor.stats();
        assert_eq!(stats.node_type, "IdScan");
    }

    #[test]
    fn test_id_scan_builder_large_list() {
        let ids = make_ids(150);
        let executor = IdScanBuilder::new().sorted_threshold(100).build(ids);

        let stats = executor.stats();
        assert_eq!(stats.node_type, "SortedIdScan");
    }

    #[test]
    fn test_id_scan_builder_with_validator() {
        let ids = make_ids(10);
        let valid_set: HashSet<Uuid> = ids[0..3].iter().copied().collect();
        let validator = Arc::new(SetValidator::new(valid_set));

        let mut executor = IdScanBuilder::new().validator(validator).build(ids);

        let mut count = 0;
        while let Some(batch) = executor.next_batch().unwrap() {
            count += batch.len();
        }

        assert_eq!(count, 3);
    }

    #[test]
    fn test_id_scan_builder_build_single() {
        let id = Uuid::new_v4();
        let executor = IdScanBuilder::new().build_single(id);

        assert_eq!(executor.entity_id(), id);
    }

    #[test]
    fn test_id_scan_builder_build_sorted() {
        let ids = make_ids(10);
        let executor = IdScanBuilder::new().build_sorted(ids);

        assert!(executor.supports_seek());
    }

    #[test]
    fn test_accept_all_validator() {
        let validator = AcceptAllValidator;
        let id = Uuid::new_v4();

        assert!(validator.exists(id));

        let ids = make_ids(5);
        let exists = validator.batch_exists(&ids);
        assert!(exists.iter().all(|&e| e));
    }

    #[test]
    fn test_set_validator() {
        let ids = make_ids(5);
        let validator = SetValidator::from_vec(ids[0..3].to_vec());

        assert!(validator.exists(ids[0]));
        assert!(validator.exists(ids[1]));
        assert!(validator.exists(ids[2]));
        assert!(!validator.exists(ids[3]));
        assert!(!validator.exists(ids[4]));
    }

    #[test]
    fn test_id_scan_executor_empty() {
        let mut executor = IdScanExecutor::new(vec![]);
        assert!(executor.next_batch().unwrap().is_none());
        assert_eq!(executor.estimated_cardinality(), Some(0));
    }

    #[test]
    fn test_id_scan_executor_all_missing() {
        let ids = make_ids(5);
        let validator = Arc::new(SetValidator::new(HashSet::new()));
        let mut executor = IdScanExecutor::new(ids).with_validator(validator);

        assert!(executor.next_batch().unwrap().is_none());
        assert_eq!(executor.scan_stats().entities_missing, 5);
    }

    #[test]
    fn test_sorted_id_scan_supports_seek() {
        let ids = make_ids(10);
        let executor = SortedIdScanExecutor::new(ids);
        assert!(executor.supports_seek());
    }

    #[test]
    fn test_single_id_executor_estimated_cardinality() {
        let id = Uuid::new_v4();
        let executor = SingleIdExecutor::new(id);
        assert_eq!(executor.estimated_cardinality(), Some(1));
    }

    #[test]
    fn test_sorted_id_scan_with_validator() {
        let ids = make_ids(10);
        let valid_set: HashSet<Uuid> = ids[0..5].iter().copied().collect();
        let validator = Arc::new(SetValidator::new(valid_set));

        let mut executor = SortedIdScanExecutor::new(ids).with_validator(validator);

        let mut count = 0;
        while let Some(batch) = executor.next_batch().unwrap() {
            count += batch.len();
        }

        assert_eq!(count, 5);
        assert_eq!(executor.scan_stats().entities_found, 5);
        assert_eq!(executor.scan_stats().entities_missing, 5);
    }
}
