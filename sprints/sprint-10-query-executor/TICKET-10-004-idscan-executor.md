# TICKET-10-004: IdScan Executor

## Overview

Implement the `IdScanExecutor` that performs direct entity lookup by a list of known entity IDs. This is the most efficient access path when entity IDs are already known, bypassing index lookups entirely.

## Goals

- Implement direct entity ID lookup from storage
- Support batch retrieval for efficiency
- Handle missing/deleted entities gracefully
- Validate entity existence before returning
- Optimize for both small and large ID lists

## Technical Design

### IdScanExecutor Structure

```rust
use std::sync::Arc;
use std::collections::VecDeque;

/// Executor that scans entities by direct ID lookup
pub struct IdScanExecutor {
    /// Entity IDs to scan
    entity_ids: VecDeque<EntityId>,

    /// Storage engine reference
    storage: Arc<dyn StorageEngine>,

    /// Snapshot version for reads
    snapshot_version: u64,

    /// Batch size for retrieval
    batch_size: usize,

    /// Whether to skip missing entities
    skip_missing: bool,

    /// Execution statistics
    stats: IdScanStats,

    /// Component types to preload
    preload_components: Vec<ComponentTypeId>,
}

#[derive(Debug, Default)]
struct IdScanStats {
    entities_requested: usize,
    entities_found: usize,
    entities_missing: usize,
    batches_produced: usize,
    storage_reads: usize,
}

impl IdScanExecutor {
    pub fn new(
        entity_ids: Vec<EntityId>,
        storage: Arc<dyn StorageEngine>,
    ) -> Self {
        let len = entity_ids.len();
        Self {
            entity_ids: entity_ids.into(),
            storage,
            snapshot_version: 0, // Latest
            batch_size: DEFAULT_BATCH_SIZE,
            skip_missing: true,
            stats: IdScanStats {
                entities_requested: len,
                ..Default::default()
            },
            preload_components: Vec::new(),
        }
    }

    pub fn with_snapshot(mut self, version: u64) -> Self {
        self.snapshot_version = version;
        self
    }

    pub fn with_batch_size(mut self, batch_size: usize) -> Self {
        self.batch_size = batch_size;
        self
    }

    pub fn with_preload(mut self, components: Vec<ComponentTypeId>) -> Self {
        self.preload_components = components;
        self
    }

    pub fn skip_missing(mut self, skip: bool) -> Self {
        self.skip_missing = skip;
        self
    }

    /// Validate that an entity exists at the current snapshot
    fn entity_exists(&self, entity_id: EntityId) -> Result<bool, QueryError> {
        self.storage.entity_exists(entity_id, self.snapshot_version)
            .map_err(QueryError::from)
    }

    /// Batch check entity existence
    fn batch_exists(&self, entity_ids: &[EntityId]) -> Result<Vec<bool>, QueryError> {
        self.storage.batch_entity_exists(entity_ids, self.snapshot_version)
            .map_err(QueryError::from)
    }

    /// Load components for a batch of entities
    fn load_components(
        &self,
        entity_ids: &[EntityId],
    ) -> Result<HashMap<EntityId, HashMap<ComponentTypeId, Arc<dyn Component>>>, QueryError> {
        if self.preload_components.is_empty() {
            return Ok(HashMap::new());
        }

        let mut result = HashMap::new();

        for &entity_id in entity_ids {
            let mut components = HashMap::new();

            for &type_id in &self.preload_components {
                if let Some(component) = self.storage.get_component(
                    entity_id,
                    type_id,
                    self.snapshot_version,
                )? {
                    components.insert(type_id, component);
                }
            }

            result.insert(entity_id, components);
        }

        Ok(result)
    }
}

impl PlanExecutor for IdScanExecutor {
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        if self.entity_ids.is_empty() {
            return Ok(None);
        }

        let batch_count = self.batch_size.min(self.entity_ids.len());
        let batch_ids: Vec<EntityId> = self.entity_ids.drain(..batch_count).collect();

        self.stats.storage_reads += 1;

        // Batch check existence
        let exists = self.batch_exists(&batch_ids)?;

        let mut valid_ids = Vec::with_capacity(batch_count);

        for (id, exists) in batch_ids.iter().zip(exists.iter()) {
            if *exists {
                valid_ids.push(*id);
                self.stats.entities_found += 1;
            } else {
                self.stats.entities_missing += 1;

                if !self.skip_missing {
                    return Err(QueryError::EntityNotFound(*id));
                }
            }
        }

        if valid_ids.is_empty() {
            // Try next batch if all were missing
            return self.next_batch();
        }

        self.stats.batches_produced += 1;

        // Optionally preload components
        let components = if !self.preload_components.is_empty() {
            Some(self.load_batch_components(&valid_ids)?)
        } else {
            None
        };

        let batch = EntityBatch {
            entity_ids: valid_ids,
            components,
            sequence: self.stats.batches_produced as u64,
        };

        Ok(Some(batch))
    }

    fn reset(&mut self) -> ExecutorResult<()> {
        Err(QueryError::Internal(
            "IdScanExecutor does not support reset without original IDs".into()
        ))
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "IdScan".to_string(),
            execution_time: Duration::default(),
            rows_processed: self.stats.entities_requested,
            rows_output: self.stats.entities_found,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        Some(self.stats.entities_requested)
    }

    fn supports_seek(&self) -> bool {
        false
    }
}
```

### Optimized Batch Lookup

```rust
/// Optimized ID scanner with sorted ID access
pub struct SortedIdScanExecutor {
    /// Sorted entity IDs for sequential access
    sorted_ids: Vec<EntityId>,

    /// Current position in the ID list
    position: usize,

    /// Storage engine
    storage: Arc<dyn StorageEngine>,

    /// Snapshot version
    snapshot_version: u64,

    /// Batch size
    batch_size: usize,

    /// Statistics
    stats: IdScanStats,
}

impl SortedIdScanExecutor {
    pub fn new(
        mut entity_ids: Vec<EntityId>,
        storage: Arc<dyn StorageEngine>,
    ) -> Self {
        // Sort for sequential storage access
        entity_ids.sort_unstable();
        entity_ids.dedup();

        let len = entity_ids.len();

        Self {
            sorted_ids: entity_ids,
            position: 0,
            storage,
            snapshot_version: 0,
            batch_size: DEFAULT_BATCH_SIZE,
            stats: IdScanStats {
                entities_requested: len,
                ..Default::default()
            },
        }
    }

    pub fn with_snapshot(mut self, version: u64) -> Self {
        self.snapshot_version = version;
        self
    }
}

impl PlanExecutor for SortedIdScanExecutor {
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        if self.position >= self.sorted_ids.len() {
            return Ok(None);
        }

        let end = (self.position + self.batch_size).min(self.sorted_ids.len());
        let batch_ids = &self.sorted_ids[self.position..end];

        // Use range scan for sorted IDs (more efficient)
        let valid_ids = self.storage.batch_entity_lookup(
            batch_ids,
            self.snapshot_version,
        )?;

        self.position = end;
        self.stats.entities_found += valid_ids.len();
        self.stats.entities_missing += batch_ids.len() - valid_ids.len();
        self.stats.batches_produced += 1;

        if valid_ids.is_empty() {
            return self.next_batch();
        }

        Ok(Some(EntityBatch::new(valid_ids)))
    }

    fn reset(&mut self) -> ExecutorResult<()> {
        self.position = 0;
        self.stats = IdScanStats {
            entities_requested: self.sorted_ids.len(),
            ..Default::default()
        };
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "SortedIdScan".to_string(),
            execution_time: Duration::default(),
            rows_processed: self.stats.entities_requested,
            rows_output: self.stats.entities_found,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        Some(self.sorted_ids.len() - self.position)
    }

    fn supports_seek(&self) -> bool {
        true
    }

    fn seek(&mut self, entity_id: EntityId) -> ExecutorResult<()> {
        // Binary search for the entity ID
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
```

### Single Entity Lookup

```rust
/// Executor for single entity lookup (optimized path)
pub struct SingleEntityExecutor {
    entity_id: Option<EntityId>,
    storage: Arc<dyn StorageEngine>,
    snapshot_version: u64,
    preload_components: Vec<ComponentTypeId>,
    executed: bool,
}

impl SingleEntityExecutor {
    pub fn new(entity_id: EntityId, storage: Arc<dyn StorageEngine>) -> Self {
        Self {
            entity_id: Some(entity_id),
            storage,
            snapshot_version: 0,
            preload_components: Vec::new(),
            executed: false,
        }
    }

    pub fn with_preload(mut self, components: Vec<ComponentTypeId>) -> Self {
        self.preload_components = components;
        self
    }
}

impl PlanExecutor for SingleEntityExecutor {
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        if self.executed {
            return Ok(None);
        }

        self.executed = true;

        let entity_id = match self.entity_id.take() {
            Some(id) => id,
            None => return Ok(None),
        };

        // Check existence
        if !self.storage.entity_exists(entity_id, self.snapshot_version)? {
            return Ok(None);
        }

        let components = if !self.preload_components.is_empty() {
            let mut map = HashMap::new();
            for &type_id in &self.preload_components {
                if let Some(comp) = self.storage.get_component(
                    entity_id,
                    type_id,
                    self.snapshot_version,
                )? {
                    map.insert(type_id, comp);
                }
            }
            Some(BatchComponents { columns: map })
        } else {
            None
        };

        Ok(Some(EntityBatch {
            entity_ids: vec![entity_id],
            components,
            sequence: 0,
        }))
    }

    fn reset(&mut self) -> ExecutorResult<()> {
        self.executed = false;
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "SingleEntity".to_string(),
            execution_time: Duration::default(),
            rows_processed: 1,
            rows_output: if self.executed { 1 } else { 0 },
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        Some(1)
    }
}
```

### Range ID Scanner

```rust
/// Scans a range of entity IDs
pub struct RangeIdScanExecutor {
    /// Start of range (inclusive)
    start_id: EntityId,

    /// End of range (exclusive)
    end_id: EntityId,

    /// Current position
    current_id: EntityId,

    /// Storage engine
    storage: Arc<dyn StorageEngine>,

    /// Snapshot version
    snapshot_version: u64,

    /// Batch size
    batch_size: usize,

    /// Statistics
    stats: IdScanStats,
}

impl RangeIdScanExecutor {
    pub fn new(
        start_id: EntityId,
        end_id: EntityId,
        storage: Arc<dyn StorageEngine>,
    ) -> Self {
        Self {
            start_id,
            end_id,
            current_id: start_id,
            storage,
            snapshot_version: 0,
            batch_size: DEFAULT_BATCH_SIZE,
            stats: IdScanStats::default(),
        }
    }
}

impl PlanExecutor for RangeIdScanExecutor {
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        if self.current_id >= self.end_id {
            return Ok(None);
        }

        // Generate batch of IDs to check
        let batch_end = EntityId(
            (self.current_id.0 + self.batch_size as u64).min(self.end_id.0)
        );

        let ids: Vec<EntityId> = (self.current_id.0..batch_end.0)
            .map(EntityId)
            .collect();

        self.current_id = batch_end;

        // Check which entities exist
        let exists = self.storage.batch_entity_exists(&ids, self.snapshot_version)?;

        let valid_ids: Vec<EntityId> = ids
            .into_iter()
            .zip(exists)
            .filter_map(|(id, exists)| if exists { Some(id) } else { None })
            .collect();

        self.stats.entities_found += valid_ids.len();
        self.stats.batches_produced += 1;

        if valid_ids.is_empty() {
            return self.next_batch();
        }

        Ok(Some(EntityBatch::new(valid_ids)))
    }

    fn reset(&mut self) -> ExecutorResult<()> {
        self.current_id = self.start_id;
        self.stats = IdScanStats::default();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "RangeIdScan".to_string(),
            execution_time: Duration::default(),
            rows_processed: (self.current_id.0 - self.start_id.0) as usize,
            rows_output: self.stats.entities_found,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        Some((self.end_id.0 - self.start_id.0) as usize)
    }

    fn supports_seek(&self) -> bool {
        true
    }

    fn seek(&mut self, entity_id: EntityId) -> ExecutorResult<()> {
        if entity_id >= self.start_id && entity_id < self.end_id {
            self.current_id = entity_id;
            Ok(())
        } else {
            Err(QueryError::Internal("Seek target outside range".into()))
        }
    }
}
```

### Builder Pattern

```rust
/// Builder for creating ID scan executors
pub struct IdScanBuilder {
    storage: Arc<dyn StorageEngine>,
    snapshot_version: Option<u64>,
    batch_size: usize,
    preload_components: Vec<ComponentTypeId>,
    skip_missing: bool,
}

impl IdScanBuilder {
    pub fn new(storage: Arc<dyn StorageEngine>) -> Self {
        Self {
            storage,
            snapshot_version: None,
            batch_size: DEFAULT_BATCH_SIZE,
            preload_components: Vec::new(),
            skip_missing: true,
        }
    }

    pub fn snapshot(mut self, version: u64) -> Self {
        self.snapshot_version = Some(version);
        self
    }

    pub fn batch_size(mut self, size: usize) -> Self {
        self.batch_size = size;
        self
    }

    pub fn preload(mut self, components: Vec<ComponentTypeId>) -> Self {
        self.preload_components = components;
        self
    }

    pub fn skip_missing(mut self, skip: bool) -> Self {
        self.skip_missing = skip;
        self
    }

    /// Build executor for a list of IDs
    pub fn build_list(self, entity_ids: Vec<EntityId>) -> Box<dyn PlanExecutor> {
        match entity_ids.len() {
            0 => Box::new(EmptyExecutor),
            1 => Box::new(
                SingleEntityExecutor::new(entity_ids[0], self.storage)
                    .with_preload(self.preload_components)
            ),
            _ if entity_ids.len() > 100 => {
                let mut executor = SortedIdScanExecutor::new(entity_ids, self.storage);
                if let Some(v) = self.snapshot_version {
                    executor = executor.with_snapshot(v);
                }
                Box::new(executor)
            }
            _ => Box::new(
                IdScanExecutor::new(entity_ids, self.storage)
                    .with_batch_size(self.batch_size)
                    .with_preload(self.preload_components)
                    .skip_missing(self.skip_missing)
            ),
        }
    }

    /// Build executor for a range of IDs
    pub fn build_range(self, start: EntityId, end: EntityId) -> Box<dyn PlanExecutor> {
        Box::new(RangeIdScanExecutor::new(start, end, self.storage))
    }
}
```

## Implementation Tasks

1. **Core IdScanExecutor** (3 hours)
   - Implement basic ID lookup
   - Add batch existence checking
   - Handle missing entities

2. **SortedIdScanExecutor** (2 hours)
   - Implement sorted ID optimization
   - Add seek support
   - Optimize sequential access

3. **SingleEntityExecutor** (1 hour)
   - Implement single entity fast path
   - Add component preloading

4. **RangeIdScanExecutor** (2 hours)
   - Implement range scanning
   - Add seek support
   - Handle sparse ranges

5. **Builder Pattern** (1 hour)
   - Implement `IdScanBuilder`
   - Add automatic executor selection
   - Configure options

6. **Testing** (2 hours)
   - Unit tests for all executor types
   - Integration tests with mock storage
   - Performance benchmarks

## Acceptance Criteria

- [ ] IdScanExecutor correctly looks up entities by ID
- [ ] Missing entities are handled gracefully
- [ ] Sorted ID optimization provides faster access
- [ ] Single entity path is optimized
- [ ] Range scanning works correctly
- [ ] Builder selects appropriate executor
- [ ] All tests pass

## Dependencies

- TICKET-10-002: Iterator-Based Execution Model

## Estimated Effort

**Total: 11 hours**

## Labels

`sprint-10` `query-executor` `id-scan` `storage-access`
