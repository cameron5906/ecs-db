# TICKET-18-013: Integration Test Suite

## Summary
Implement comprehensive integration test suite covering query-to-result flows and Nebula.Queries compatibility. This ensures the database works correctly as a complete system.

## Priority
High

## Estimated Effort
5 story points

## Technical Details

### Test Framework

```rust
use std::sync::Arc;
use tokio::test;

/// Integration test harness
pub struct TestHarness {
    database: Arc<Database>,
    temp_dir: tempfile::TempDir,
}

impl TestHarness {
    /// Create a new test harness with temporary storage
    pub async fn new() -> Self {
        let temp_dir = tempfile::tempdir().unwrap();
        let config = DatabaseConfig {
            data_dir: temp_dir.path().to_path_buf(),
            ..Default::default()
        };

        let database = Database::open(config).await.unwrap();

        Self {
            database: Arc::new(database),
            temp_dir,
        }
    }

    /// Create harness with specific configuration
    pub async fn with_config(config: DatabaseConfig) -> Self {
        let temp_dir = tempfile::tempdir().unwrap();
        let config = DatabaseConfig {
            data_dir: temp_dir.path().to_path_buf(),
            ..config
        };

        let database = Database::open(config).await.unwrap();

        Self {
            database: Arc::new(database),
            temp_dir,
        }
    }

    pub fn db(&self) -> &Database {
        &self.database
    }

    /// Seed database with test data
    pub async fn seed(&self, entities: Vec<TestEntity>) {
        for entity in entities {
            let id = self.database.create_entity().await.unwrap();
            for component in entity.components {
                self.database.add_component_dynamic(id, component).await.unwrap();
            }
        }
    }
}

/// Test entity for seeding
pub struct TestEntity {
    pub components: Vec<Box<dyn Component>>,
}
```

### Query Integration Tests

```rust
#[cfg(test)]
mod query_tests {
    use super::*;

    /// Test basic entity creation and retrieval
    #[tokio::test]
    async fn test_entity_lifecycle() {
        let harness = TestHarness::new().await;
        let db = harness.db();

        // Create entity
        let entity_id = db.create_entity().await.unwrap();
        assert!(db.entity_exists(entity_id).await.unwrap());

        // Add component
        db.add_component(entity_id, Position { x: 1.0, y: 2.0, z: 3.0 }).await.unwrap();

        // Retrieve component
        let pos = db.get_component::<Position>(entity_id).await.unwrap();
        assert_eq!(pos.x, 1.0);
        assert_eq!(pos.y, 2.0);
        assert_eq!(pos.z, 3.0);

        // Delete entity
        db.delete_entity(entity_id).await.unwrap();
        assert!(!db.entity_exists(entity_id).await.unwrap());
    }

    /// Test archetype queries
    #[tokio::test]
    async fn test_archetype_query() {
        let harness = TestHarness::new().await;
        let db = harness.db();

        // Create entities with different archetypes
        for i in 0..100 {
            let entity = db.create_entity().await.unwrap();
            db.add_component(entity, Position { x: i as f32, y: 0.0, z: 0.0 }).await.unwrap();

            if i % 2 == 0 {
                db.add_component(entity, Velocity { x: 1.0, y: 0.0, z: 0.0 }).await.unwrap();
            }
        }

        // Query entities with Position
        let with_position: Vec<_> = db.query::<Position>().collect().await;
        assert_eq!(with_position.len(), 100);

        // Query entities with Position and Velocity
        let with_both: Vec<_> = db.query::<(Position, Velocity)>().collect().await;
        assert_eq!(with_both.len(), 50);
    }

    /// Test component filter queries
    #[tokio::test]
    async fn test_filter_query() {
        let harness = TestHarness::new().await;
        let db = harness.db();

        // Create entities with health component
        for i in 0..100 {
            let entity = db.create_entity().await.unwrap();
            db.add_component(entity, Health { current: i as f32, max: 100.0 }).await.unwrap();
        }

        // Query entities with health > 50
        let high_health: Vec<_> = db
            .query::<Health>()
            .filter(|h| h.current > 50.0)
            .collect()
            .await;

        assert_eq!(high_health.len(), 49);
    }

    /// Test query with ordering
    #[tokio::test]
    async fn test_ordered_query() {
        let harness = TestHarness::new().await;
        let db = harness.db();

        for i in 0..100 {
            let entity = db.create_entity().await.unwrap();
            db.add_component(entity, Score { value: (100 - i) as u32 }).await.unwrap();
        }

        let top_10: Vec<_> = db
            .query::<Score>()
            .order_by_desc(|s| s.value)
            .take(10)
            .collect()
            .await;

        assert_eq!(top_10.len(), 10);
        assert_eq!(top_10[0].value, 100);
        assert_eq!(top_10[9].value, 91);
    }

    /// Test aggregate queries
    #[tokio::test]
    async fn test_aggregate_query() {
        let harness = TestHarness::new().await;
        let db = harness.db();

        for i in 0..100 {
            let entity = db.create_entity().await.unwrap();
            db.add_component(entity, Score { value: i as u32 }).await.unwrap();
        }

        // Count
        let count = db.query::<Score>().count().await;
        assert_eq!(count, 100);

        // Sum
        let sum = db.query::<Score>().sum(|s| s.value as i64).await;
        assert_eq!(sum, 4950);

        // Average
        let avg = db.query::<Score>().average(|s| s.value as f64).await;
        assert!((avg - 49.5).abs() < 0.01);
    }
}
```

### Transaction Integration Tests

```rust
#[cfg(test)]
mod transaction_tests {
    use super::*;

    /// Test basic transaction commit
    #[tokio::test]
    async fn test_transaction_commit() {
        let harness = TestHarness::new().await;
        let db = harness.db();

        let result = db.transaction(|txn| async move {
            let entity = txn.create_entity().await?;
            txn.add_component(entity, Position { x: 1.0, y: 2.0, z: 3.0 }).await?;
            Ok(entity)
        }).await.unwrap();

        // Entity should exist after commit
        assert!(db.entity_exists(result).await.unwrap());
    }

    /// Test transaction rollback
    #[tokio::test]
    async fn test_transaction_rollback() {
        let harness = TestHarness::new().await;
        let db = harness.db();

        let entity_id = db.create_entity().await.unwrap();

        let result = db.transaction(|txn| async move {
            txn.add_component(entity_id, Position { x: 1.0, y: 2.0, z: 3.0 }).await?;
            // Simulate error
            Err::<(), _>(TransactionError::Internal("test error".into()))
        }).await;

        assert!(result.is_err());

        // Component should not exist after rollback
        let pos = db.get_component::<Position>(entity_id).await;
        assert!(pos.is_err());
    }

    /// Test concurrent transactions
    #[tokio::test]
    async fn test_concurrent_transactions() {
        let harness = TestHarness::new().await;
        let db = Arc::new(harness.db().clone());

        let entity = db.create_entity().await.unwrap();
        db.add_component(entity, Counter { value: 0 }).await.unwrap();

        let handles: Vec<_> = (0..10).map(|_| {
            let db = db.clone();
            tokio::spawn(async move {
                for _ in 0..100 {
                    let _ = db.transaction(|txn| async move {
                        let counter = txn.get_component::<Counter>(entity).await?;
                        txn.update_component(entity, Counter { value: counter.value + 1 }).await?;
                        Ok(())
                    }).await;
                }
            })
        }).collect();

        for handle in handles {
            handle.await.unwrap();
        }

        let counter = db.get_component::<Counter>(entity).await.unwrap();
        assert_eq!(counter.value, 1000);
    }

    /// Test transaction isolation
    #[tokio::test]
    async fn test_transaction_isolation() {
        let harness = TestHarness::new().await;
        let db = harness.db();

        let entity = db.create_entity().await.unwrap();
        db.add_component(entity, Counter { value: 0 }).await.unwrap();

        // Start long-running transaction
        let (tx, rx) = tokio::sync::oneshot::channel();

        let db_clone = db.clone();
        let handle = tokio::spawn(async move {
            db_clone.transaction(|txn| async move {
                txn.update_component(entity, Counter { value: 100 }).await?;

                // Wait for signal
                rx.await.unwrap();

                Ok(())
            }).await
        });

        // Other transaction should see original value
        tokio::time::sleep(Duration::from_millis(10)).await;

        let counter = db.get_component::<Counter>(entity).await.unwrap();
        assert_eq!(counter.value, 0);

        // Complete first transaction
        tx.send(()).unwrap();
        handle.await.unwrap().unwrap();

        // Now should see new value
        let counter = db.get_component::<Counter>(entity).await.unwrap();
        assert_eq!(counter.value, 100);
    }
}
```

### Recovery Integration Tests

```rust
#[cfg(test)]
mod recovery_tests {
    use super::*;

    /// Test recovery after clean shutdown
    #[tokio::test]
    async fn test_clean_shutdown_recovery() {
        let temp_dir = tempfile::tempdir().unwrap();

        // Create and populate database
        {
            let config = DatabaseConfig {
                data_dir: temp_dir.path().to_path_buf(),
                ..Default::default()
            };
            let db = Database::open(config).await.unwrap();

            let entity = db.create_entity().await.unwrap();
            db.add_component(entity, Position { x: 1.0, y: 2.0, z: 3.0 }).await.unwrap();

            db.shutdown().await.unwrap();
        }

        // Reopen and verify
        {
            let config = DatabaseConfig {
                data_dir: temp_dir.path().to_path_buf(),
                ..Default::default()
            };
            let db = Database::open(config).await.unwrap();

            let entities: Vec<_> = db.query::<Position>().collect().await;
            assert_eq!(entities.len(), 1);
            assert_eq!(entities[0].x, 1.0);
        }
    }

    /// Test recovery after simulated crash
    #[tokio::test]
    async fn test_crash_recovery() {
        let temp_dir = tempfile::tempdir().unwrap();
        let entity_id;

        // Create database and crash
        {
            let config = DatabaseConfig {
                data_dir: temp_dir.path().to_path_buf(),
                ..Default::default()
            };
            let db = Database::open(config).await.unwrap();

            entity_id = db.create_entity().await.unwrap();
            db.add_component(entity_id, Position { x: 1.0, y: 2.0, z: 3.0 }).await.unwrap();

            // Simulate crash by not calling shutdown
            // Force WAL flush
            db.force_wal_flush().await.unwrap();
        }

        // Reopen should trigger recovery
        {
            let config = DatabaseConfig {
                data_dir: temp_dir.path().to_path_buf(),
                ..Default::default()
            };
            let db = Database::open(config).await.unwrap();

            // Verify data recovered
            let pos = db.get_component::<Position>(entity_id).await.unwrap();
            assert_eq!(pos.x, 1.0);
        }
    }

    /// Test uncommitted transaction is rolled back
    #[tokio::test]
    async fn test_uncommitted_transaction_recovery() {
        let temp_dir = tempfile::tempdir().unwrap();

        {
            let config = DatabaseConfig {
                data_dir: temp_dir.path().to_path_buf(),
                ..Default::default()
            };
            let db = Database::open(config).await.unwrap();

            let entity = db.create_entity().await.unwrap();

            // Start transaction but don't commit
            let txn = db.begin_transaction().await.unwrap();
            txn.add_component(entity, Position { x: 1.0, y: 2.0, z: 3.0 }).await.unwrap();

            // Force WAL flush without commit
            db.force_wal_flush().await.unwrap();

            // Crash without commit
        }

        // Reopen - transaction should be rolled back
        {
            let config = DatabaseConfig {
                data_dir: temp_dir.path().to_path_buf(),
                ..Default::default()
            };
            let db = Database::open(config).await.unwrap();

            let count = db.query::<Position>().count().await;
            assert_eq!(count, 0);
        }
    }
}
```

### Nebula.Queries Compatibility Tests

```rust
#[cfg(test)]
mod nebula_compatibility_tests {
    use super::*;

    /// Test Nebula.Queries style API
    #[tokio::test]
    async fn test_nebula_query_style() {
        let harness = TestHarness::new().await;
        let db = harness.db();

        // Create test world
        for i in 0..100 {
            let entity = db.create_entity().await.unwrap();
            db.add_component(entity, Transform {
                position: Vec3::new(i as f32, 0.0, 0.0),
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            }).await.unwrap();

            if i % 2 == 0 {
                db.add_component(entity, Renderable { mesh_id: i as u32 }).await.unwrap();
            }

            if i % 3 == 0 {
                db.add_component(entity, Physics { mass: i as f32 }).await.unwrap();
            }
        }

        // Nebula-style query: all entities with Transform and Renderable
        let results: Vec<_> = db
            .nebula_query()
            .require::<Transform>()
            .require::<Renderable>()
            .execute()
            .await;

        assert_eq!(results.len(), 50);

        // With exclusion
        let results: Vec<_> = db
            .nebula_query()
            .require::<Transform>()
            .exclude::<Physics>()
            .execute()
            .await;

        assert_eq!(results.len(), 66); // 100 - 33 with physics

        // With optional component
        let results: Vec<_> = db
            .nebula_query()
            .require::<Transform>()
            .optional::<Renderable>()
            .execute()
            .await;

        for (transform, maybe_renderable) in results {
            // Should have transform
            assert!(transform.position.x >= 0.0);
            // Renderable may or may not be present
        }
    }
}
```

## Acceptance Criteria
- [ ] Test harness with temporary storage
- [ ] Entity lifecycle tests (create, add component, delete)
- [ ] Archetype query tests
- [ ] Filter and ordering query tests
- [ ] Aggregate query tests (count, sum, avg)
- [ ] Transaction commit/rollback tests
- [ ] Concurrent transaction tests
- [ ] Transaction isolation tests
- [ ] Clean shutdown recovery tests
- [ ] Crash recovery tests
- [ ] Uncommitted transaction rollback tests
- [ ] Nebula.Queries compatibility tests
- [ ] All tests pass in CI

## Dependencies
- Database implementation
- Query system
- Transaction system
- Recovery system

## Blocked By
- TICKET-18-004: Crash Recovery Integration

## Notes
- Tests should be hermetic (no shared state)
- Use temporary directories for storage
- Test both happy paths and error cases
- Nebula compatibility ensures C# interop works
