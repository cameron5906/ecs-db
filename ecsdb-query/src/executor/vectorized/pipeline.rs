//! Batch processing pipeline for vectorized execution.

use std::time::{Duration, Instant};

use super::batch::ColumnBatch;
use super::predicate::{ColumnPredicate, VectorizedPredicateEvaluator};
use super::DEFAULT_BATCH_SIZE;
use crate::executor::QueryError;

/// Result type for batch stage processing.
pub type StageResult = Result<ColumnBatch, QueryError>;

/// Trait for batch processing stages.
///
/// Each stage transforms a column batch, potentially filtering or projecting data.
pub trait BatchStage: Send + Sync {
    /// Process a batch through this stage.
    fn process(&self, batch: ColumnBatch) -> StageResult;

    /// Get the stage name for debugging/profiling.
    fn name(&self) -> &str;

    /// Get the columns required by this stage.
    fn required_columns(&self) -> Vec<String> {
        Vec::new()
    }

    /// Get the columns produced by this stage.
    fn produced_columns(&self) -> Vec<String> {
        Vec::new()
    }
}

/// Pipeline of batch processing stages.
///
/// Composes multiple stages together, executing them in sequence.
pub struct BatchPipeline {
    stages: Vec<Box<dyn BatchStage>>,
    batch_size: usize,
    stats: PipelineStats,
}

/// Statistics for pipeline execution.
#[derive(Debug, Clone, Default)]
pub struct PipelineStats {
    /// Total batches processed.
    pub batches_processed: usize,
    /// Total rows input.
    pub rows_input: usize,
    /// Total rows output.
    pub rows_output: usize,
    /// Per-stage statistics.
    pub stage_stats: Vec<StageStats>,
    /// Total execution time.
    pub total_time: Duration,
}

/// Statistics for a single stage.
#[derive(Debug, Clone, Default)]
pub struct StageStats {
    /// Stage name.
    pub name: String,
    /// Rows input to this stage.
    pub rows_input: usize,
    /// Rows output from this stage.
    pub rows_output: usize,
    /// Time spent in this stage.
    pub time: Duration,
}

impl BatchPipeline {
    /// Create a new pipeline with the given batch size.
    pub fn new(batch_size: usize) -> Self {
        Self {
            stages: Vec::new(),
            batch_size,
            stats: PipelineStats::default(),
        }
    }

    /// Create with default batch size.
    pub fn with_default_batch_size() -> Self {
        Self::new(DEFAULT_BATCH_SIZE)
    }

    /// Get the batch size.
    pub fn batch_size(&self) -> usize {
        self.batch_size
    }

    /// Get the number of stages.
    pub fn stage_count(&self) -> usize {
        self.stages.len()
    }

    /// Check if the pipeline is empty.
    pub fn is_empty(&self) -> bool {
        self.stages.is_empty()
    }

    /// Add a stage to the pipeline.
    pub fn add_stage<S: BatchStage + 'static>(&mut self, stage: S) {
        self.stages.push(Box::new(stage));
    }

    /// Add a stage using builder pattern.
    pub fn with_stage<S: BatchStage + 'static>(mut self, stage: S) -> Self {
        self.add_stage(stage);
        self
    }

    /// Process a batch through all stages.
    pub fn process(&mut self, batch: ColumnBatch) -> StageResult {
        let start = Instant::now();
        let input_rows = batch.len();

        let mut current = batch;

        for stage in &self.stages {
            let stage_start = Instant::now();
            let stage_input = current.len();

            current = stage.process(current)?;

            if self.stats.stage_stats.len() < self.stages.len() {
                self.stats.stage_stats.push(StageStats {
                    name: stage.name().to_string(),
                    rows_input: stage_input,
                    rows_output: current.len(),
                    time: stage_start.elapsed(),
                });
            }

            if current.is_empty() {
                break;
            }
        }

        self.stats.batches_processed += 1;
        self.stats.rows_input += input_rows;
        self.stats.rows_output += current.len();
        self.stats.total_time += start.elapsed();

        Ok(current)
    }

    /// Get all columns required by all stages.
    pub fn required_columns(&self) -> Vec<String> {
        let mut columns = Vec::new();
        for stage in &self.stages {
            columns.extend(stage.required_columns());
        }
        columns.sort();
        columns.dedup();
        columns
    }

    /// Get pipeline statistics.
    pub fn stats(&self) -> &PipelineStats {
        &self.stats
    }

    /// Reset statistics.
    pub fn reset_stats(&mut self) {
        self.stats = PipelineStats::default();
    }

    /// Get stage names.
    pub fn stage_names(&self) -> Vec<&str> {
        self.stages.iter().map(|s| s.name()).collect()
    }
}

impl Default for BatchPipeline {
    fn default() -> Self {
        Self::with_default_batch_size()
    }
}

/// Stage that filters rows based on a predicate.
pub struct FilterStage {
    predicate: ColumnPredicate,
    evaluator: VectorizedPredicateEvaluator,
    compact: bool,
}

impl FilterStage {
    /// Create a new filter stage.
    pub fn new(predicate: ColumnPredicate) -> Self {
        Self {
            predicate,
            evaluator: VectorizedPredicateEvaluator::default_size(),
            compact: true,
        }
    }

    /// Create with custom batch size.
    pub fn with_batch_size(predicate: ColumnPredicate, batch_size: usize) -> Self {
        Self {
            predicate,
            evaluator: VectorizedPredicateEvaluator::new(batch_size),
            compact: true,
        }
    }

    /// Set whether to compact the batch after filtering.
    pub fn with_compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    /// Get the predicate.
    pub fn predicate(&self) -> &ColumnPredicate {
        &self.predicate
    }
}

impl BatchStage for FilterStage {
    fn process(&self, mut batch: ColumnBatch) -> StageResult {
        let selection = self.evaluator.evaluate(&batch, &self.predicate)?;
        batch.apply_selection(selection);

        if self.compact {
            Ok(batch.compact())
        } else {
            Ok(batch)
        }
    }

    fn name(&self) -> &str {
        "Filter"
    }

    fn required_columns(&self) -> Vec<String> {
        self.predicate
            .referenced_columns()
            .into_iter()
            .map(|s| s.to_string())
            .collect()
    }
}

/// Stage that projects specific columns.
pub struct ProjectStage {
    columns: Vec<String>,
}

impl ProjectStage {
    /// Create a new project stage.
    pub fn new(columns: Vec<String>) -> Self {
        Self { columns }
    }

    /// Create from string slices.
    pub fn from_strs(columns: &[&str]) -> Self {
        Self {
            columns: columns.iter().map(|s| s.to_string()).collect(),
        }
    }

    /// Get the projected columns.
    pub fn columns(&self) -> &[String] {
        &self.columns
    }
}

impl BatchStage for ProjectStage {
    fn process(&self, batch: ColumnBatch) -> StageResult {
        let column_refs: Vec<&str> = self.columns.iter().map(|s| s.as_str()).collect();
        Ok(batch.project(&column_refs))
    }

    fn name(&self) -> &str {
        "Project"
    }

    fn produced_columns(&self) -> Vec<String> {
        self.columns.clone()
    }
}

/// Stage that limits the number of rows.
pub struct LimitStage {
    limit: usize,
}

impl LimitStage {
    /// Create a new limit stage.
    pub fn new(limit: usize) -> Self {
        Self { limit }
    }

    /// Get the limit.
    pub fn limit(&self) -> usize {
        self.limit
    }
}

impl BatchStage for LimitStage {
    fn process(&self, mut batch: ColumnBatch) -> StageResult {
        if batch.len() > self.limit {
            batch.truncate(self.limit);
        }
        Ok(batch)
    }

    fn name(&self) -> &str {
        "Limit"
    }
}

/// Stage that skips rows.
pub struct OffsetStage {
    offset: usize,
    skipped: std::sync::atomic::AtomicUsize,
}

impl OffsetStage {
    /// Create a new offset stage.
    pub fn new(offset: usize) -> Self {
        Self {
            offset,
            skipped: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// Get the offset.
    pub fn offset(&self) -> usize {
        self.offset
    }

    /// Reset the skip counter.
    pub fn reset(&self) {
        self.skipped.store(0, std::sync::atomic::Ordering::SeqCst);
    }
}

impl BatchStage for OffsetStage {
    fn process(&self, batch: ColumnBatch) -> StageResult {
        use std::sync::atomic::Ordering;

        let already_skipped = self.skipped.load(Ordering::SeqCst);
        if already_skipped >= self.offset {
            return Ok(batch);
        }

        let to_skip = (self.offset - already_skipped).min(batch.len());
        self.skipped.fetch_add(to_skip, Ordering::SeqCst);

        if to_skip >= batch.len() {
            return Ok(ColumnBatch::new(0));
        }

        let (_, right) = batch.split_at(to_skip);
        Ok(right)
    }

    fn name(&self) -> &str {
        "Offset"
    }
}

/// Composite stage that applies multiple stages in sequence.
pub struct CompositeStage {
    stages: Vec<Box<dyn BatchStage>>,
    name: String,
}

impl CompositeStage {
    /// Create a new composite stage.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            stages: Vec::new(),
            name: name.into(),
        }
    }

    /// Add a stage.
    pub fn add<S: BatchStage + 'static>(&mut self, stage: S) {
        self.stages.push(Box::new(stage));
    }

    /// Add a stage using builder pattern.
    pub fn with<S: BatchStage + 'static>(mut self, stage: S) -> Self {
        self.add(stage);
        self
    }
}

impl BatchStage for CompositeStage {
    fn process(&self, batch: ColumnBatch) -> StageResult {
        let mut current = batch;
        for stage in &self.stages {
            current = stage.process(current)?;
            if current.is_empty() {
                break;
            }
        }
        Ok(current)
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn required_columns(&self) -> Vec<String> {
        let mut columns = Vec::new();
        for stage in &self.stages {
            columns.extend(stage.required_columns());
        }
        columns.sort();
        columns.dedup();
        columns
    }

    fn produced_columns(&self) -> Vec<String> {
        if let Some(last) = self.stages.last() {
            last.produced_columns()
        } else {
            Vec::new()
        }
    }
}

/// Identity stage (no-op).
pub struct IdentityStage;

impl BatchStage for IdentityStage {
    fn process(&self, batch: ColumnBatch) -> StageResult {
        Ok(batch)
    }

    fn name(&self) -> &str {
        "Identity"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::vectorized::column::{Int64Column, StringColumn, TypedColumn};
    use crate::executor::vectorized::predicate::PredicateValue;
    use uuid::Uuid;

    fn make_test_batch() -> ColumnBatch {
        let ids: Vec<Uuid> = (0..10).map(|_| Uuid::new_v4()).collect();
        let mut batch = ColumnBatch::from_entity_ids(ids);

        batch.add_column(
            "age",
            TypedColumn::Int64(Int64Column::from_vec(vec![20, 25, 30, 35, 40, 45, 50, 55, 60, 65])),
        );
        batch.add_column(
            "name",
            TypedColumn::String(StringColumn::from_vec(vec![
                "Alice".to_string(),
                "Bob".to_string(),
                "Charlie".to_string(),
                "David".to_string(),
                "Eve".to_string(),
                "Frank".to_string(),
                "Grace".to_string(),
                "Henry".to_string(),
                "Ivy".to_string(),
                "Jack".to_string(),
            ])),
        );

        batch
    }

    #[test]
    fn test_filter_stage() {
        let batch = make_test_batch();

        let predicate = ColumnPredicate::ge("age", PredicateValue::Int64(40));
        let stage = FilterStage::new(predicate);

        let result = stage.process(batch).unwrap();
        assert_eq!(result.len(), 6);

        let ages = result.get_column("age").unwrap().as_int64().unwrap();
        assert_eq!(ages.as_slice(), &[40, 45, 50, 55, 60, 65]);
    }

    #[test]
    fn test_project_stage() {
        let batch = make_test_batch();

        let stage = ProjectStage::from_strs(&["age"]);
        let result = stage.process(batch).unwrap();

        assert!(result.has_column("age"));
        assert!(!result.has_column("name"));
        assert_eq!(result.column_count(), 1);
    }

    #[test]
    fn test_limit_stage() {
        let batch = make_test_batch();
        assert_eq!(batch.len(), 10);

        let stage = LimitStage::new(5);
        let result = stage.process(batch).unwrap();

        assert_eq!(result.len(), 5);
    }

    #[test]
    fn test_offset_stage() {
        let batch = make_test_batch();

        let stage = OffsetStage::new(3);
        let result = stage.process(batch).unwrap();

        assert_eq!(result.len(), 7);
    }

    #[test]
    fn test_identity_stage() {
        let batch = make_test_batch();
        let original_len = batch.len();

        let stage = IdentityStage;
        let result = stage.process(batch).unwrap();

        assert_eq!(result.len(), original_len);
    }

    #[test]
    fn test_batch_pipeline() {
        let batch = make_test_batch();

        let mut pipeline = BatchPipeline::with_default_batch_size()
            .with_stage(FilterStage::new(ColumnPredicate::ge("age", PredicateValue::Int64(30))))
            .with_stage(LimitStage::new(5));

        let result = pipeline.process(batch).unwrap();
        assert_eq!(result.len(), 5);

        let stats = pipeline.stats();
        assert_eq!(stats.batches_processed, 1);
        assert_eq!(stats.rows_input, 10);
        assert_eq!(stats.rows_output, 5);
    }

    #[test]
    fn test_batch_pipeline_empty_result() {
        let batch = make_test_batch();

        let mut pipeline = BatchPipeline::with_default_batch_size()
            .with_stage(FilterStage::new(ColumnPredicate::gt("age", PredicateValue::Int64(100))));

        let result = pipeline.process(batch).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn test_composite_stage() {
        let batch = make_test_batch();

        let stage = CompositeStage::new("FilterAndProject")
            .with(FilterStage::new(ColumnPredicate::ge("age", PredicateValue::Int64(40))))
            .with(ProjectStage::from_strs(&["age"]));

        let result = stage.process(batch).unwrap();

        assert_eq!(result.len(), 6);
        assert!(result.has_column("age"));
        assert!(!result.has_column("name"));
    }

    #[test]
    fn test_pipeline_required_columns() {
        let pipeline = BatchPipeline::with_default_batch_size()
            .with_stage(FilterStage::new(ColumnPredicate::ge("age", PredicateValue::Int64(30))))
            .with_stage(FilterStage::new(ColumnPredicate::eq("name", PredicateValue::String("Alice".into()))));

        let required = pipeline.required_columns();
        assert!(required.contains(&"age".to_string()));
        assert!(required.contains(&"name".to_string()));
    }

    #[test]
    fn test_pipeline_stage_names() {
        let pipeline = BatchPipeline::with_default_batch_size()
            .with_stage(FilterStage::new(ColumnPredicate::True))
            .with_stage(ProjectStage::from_strs(&["age"]))
            .with_stage(LimitStage::new(10));

        let names = pipeline.stage_names();
        assert_eq!(names, vec!["Filter", "Project", "Limit"]);
    }

    #[test]
    fn test_pipeline_reset_stats() {
        let batch = make_test_batch();

        let mut pipeline = BatchPipeline::with_default_batch_size()
            .with_stage(FilterStage::new(ColumnPredicate::True));

        pipeline.process(batch.clone()).unwrap();
        assert_eq!(pipeline.stats().batches_processed, 1);

        pipeline.reset_stats();
        assert_eq!(pipeline.stats().batches_processed, 0);

        pipeline.process(batch).unwrap();
        assert_eq!(pipeline.stats().batches_processed, 1);
    }

    #[test]
    fn test_filter_stage_required_columns() {
        let predicate = ColumnPredicate::and(
            ColumnPredicate::ge("age", PredicateValue::Int64(30)),
            ColumnPredicate::eq("name", PredicateValue::String("Alice".into())),
        );
        let stage = FilterStage::new(predicate);

        let required = stage.required_columns();
        assert!(required.contains(&"age".to_string()));
        assert!(required.contains(&"name".to_string()));
    }

    #[test]
    fn test_project_stage_produced_columns() {
        let stage = ProjectStage::from_strs(&["age", "name"]);
        let produced = stage.produced_columns();

        assert_eq!(produced, vec!["age".to_string(), "name".to_string()]);
    }
}
