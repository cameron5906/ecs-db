# TICKET-18-019: Backup and Restore

## Metadata
- **Sprint:** 18
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-18-001, TICKET-18-004, TICKET-18-006
- **Blocks:** None

## Description
Implement comprehensive backup and restore functionality for disaster recovery. This includes full backups, incremental backups, point-in-time recovery (PITR), and backup verification. Essential for production deployments.

## Acceptance Criteria
- [ ] Full database backup to file/cloud storage
- [ ] Incremental backups since last full/incremental
- [ ] Point-in-time recovery using WAL
- [ ] Backup verification and integrity checks
- [ ] Backup compression
- [ ] Backup encryption (optional)
- [ ] Restore to new location
- [ ] Restore progress tracking
- [ ] Backup scheduling
- [ ] Backup retention policies

## Technical Details

### Backup Manager

```rust
pub struct BackupManager {
    storage: Arc<Storage>,
    wal_reader: Arc<dyn WalReader>,
    checkpoint_manager: Arc<CheckpointManager>,
    config: BackupConfig,
}

#[derive(Clone)]
pub struct BackupConfig {
    pub backup_dir: PathBuf,
    pub compression: CompressionType,
    pub encryption: Option<EncryptionConfig>,
    pub verify_after_backup: bool,
    pub retention_days: u32,
    pub max_backups: usize,
}

#[derive(Clone, Copy)]
pub enum CompressionType {
    None,
    Gzip,
    Lz4,
    Zstd,
}

#[derive(Clone)]
pub struct EncryptionConfig {
    pub algorithm: EncryptionAlgorithm,
    pub key_path: PathBuf,
}

impl BackupManager {
    pub async fn create_full_backup(&self) -> Result<BackupMetadata, BackupError> {
        let backup_id = Uuid::new_v4();
        let backup_path = self.config.backup_dir.join(format!("full_{}.backup", backup_id));

        tracing::info!("Starting full backup to {:?}", backup_path);

        // Create consistent checkpoint
        let checkpoint = self.checkpoint_manager.create_backup_checkpoint().await?;

        // Create backup file
        let mut backup = BackupWriter::new(
            &backup_path,
            self.config.compression,
            self.config.encryption.as_ref(),
        ).await?;

        // Write metadata
        let metadata = BackupMetadata {
            id: backup_id,
            backup_type: BackupType::Full,
            created_at: chrono::Utc::now(),
            checkpoint_lsn: checkpoint.lsn,
            entity_count: 0,
            compressed_size: 0,
            uncompressed_size: 0,
        };
        backup.write_metadata(&metadata).await?;

        // Backup all data files
        let mut entity_count = 0u64;
        for partition in self.storage.all_partitions() {
            let partition_data = self.storage.export_partition(partition).await?;
            entity_count += partition_data.entity_count;
            backup.write_partition(partition, &partition_data).await?;
        }

        // Backup WAL up to checkpoint
        backup.write_wal(self.wal_reader.as_ref(), checkpoint.lsn).await?;

        // Finalize
        let final_metadata = backup.finalize(entity_count).await?;

        // Verify if configured
        if self.config.verify_after_backup {
            self.verify_backup(&backup_path).await?;
        }

        // Clean up old backups
        self.apply_retention_policy().await?;

        tracing::info!("Full backup completed: {} entities, {} bytes",
            final_metadata.entity_count,
            final_metadata.compressed_size
        );

        Ok(final_metadata)
    }

    pub async fn create_incremental_backup(
        &self,
        base_backup: &BackupMetadata,
    ) -> Result<BackupMetadata, BackupError> {
        let backup_id = Uuid::new_v4();
        let backup_path = self.config.backup_dir.join(
            format!("incr_{}_{}.backup", base_backup.id, backup_id)
        );

        tracing::info!("Starting incremental backup since LSN {}", base_backup.checkpoint_lsn);

        // Get current checkpoint
        let checkpoint = self.checkpoint_manager.create_backup_checkpoint().await?;

        // Create backup file
        let mut backup = BackupWriter::new(
            &backup_path,
            self.config.compression,
            self.config.encryption.as_ref(),
        ).await?;

        // Write metadata
        let metadata = BackupMetadata {
            id: backup_id,
            backup_type: BackupType::Incremental {
                base_id: base_backup.id,
                base_lsn: base_backup.checkpoint_lsn,
            },
            created_at: chrono::Utc::now(),
            checkpoint_lsn: checkpoint.lsn,
            entity_count: 0,
            compressed_size: 0,
            uncompressed_size: 0,
        };
        backup.write_metadata(&metadata).await?;

        // Backup only WAL since base backup
        let wal_records = self.wal_reader.read_range(
            base_backup.checkpoint_lsn,
            checkpoint.lsn,
        ).await?;

        let entity_count = backup.write_wal_records(&wal_records).await?;

        let final_metadata = backup.finalize(entity_count).await?;

        tracing::info!("Incremental backup completed: {} WAL records", wal_records.len());

        Ok(final_metadata)
    }
}
```

### Backup Writer

```rust
pub struct BackupWriter {
    file: tokio::fs::File,
    compressor: Option<Box<dyn AsyncWrite + Unpin + Send>>,
    encryptor: Option<Box<dyn AsyncWrite + Unpin + Send>>,
    bytes_written: u64,
    uncompressed_bytes: u64,
}

impl BackupWriter {
    pub async fn new(
        path: &Path,
        compression: CompressionType,
        encryption: Option<&EncryptionConfig>,
    ) -> Result<Self, BackupError> {
        let file = tokio::fs::File::create(path).await?;

        // Set up encryption layer
        let writer: Box<dyn AsyncWrite + Unpin + Send> = if let Some(enc) = encryption {
            Box::new(create_encryptor(file, enc)?)
        } else {
            Box::new(file)
        };

        // Set up compression layer
        let writer = match compression {
            CompressionType::None => writer,
            CompressionType::Gzip => Box::new(async_compression::tokio::write::GzipEncoder::new(writer)),
            CompressionType::Lz4 => Box::new(async_compression::tokio::write::Lz4Encoder::new(writer)),
            CompressionType::Zstd => Box::new(async_compression::tokio::write::ZstdEncoder::new(writer)),
        };

        Ok(Self {
            file,
            compressor: Some(writer),
            encryptor: None,
            bytes_written: 0,
            uncompressed_bytes: 0,
        })
    }

    pub async fn write_partition(
        &mut self,
        partition_id: PartitionId,
        data: &PartitionExport,
    ) -> Result<(), BackupError> {
        let header = PartitionHeader {
            partition_id,
            entity_count: data.entities.len() as u64,
        };

        self.write_record(&BackupRecord::PartitionStart(header)).await?;

        for entity in &data.entities {
            self.write_record(&BackupRecord::Entity(entity.clone())).await?;
        }

        self.write_record(&BackupRecord::PartitionEnd(partition_id)).await?;

        Ok(())
    }

    async fn write_record(&mut self, record: &BackupRecord) -> Result<(), BackupError> {
        let bytes = bincode::serialize(record)?;
        let len = bytes.len() as u32;

        let writer = self.compressor.as_mut().unwrap();
        writer.write_all(&len.to_le_bytes()).await?;
        writer.write_all(&bytes).await?;

        self.uncompressed_bytes += 4 + bytes.len() as u64;

        Ok(())
    }
}
```

### Restore Manager

```rust
pub struct RestoreManager {
    config: RestoreConfig,
}

#[derive(Clone)]
pub struct RestoreConfig {
    pub target_dir: PathBuf,
    pub verify_before_restore: bool,
    pub point_in_time: Option<DateTime<Utc>>,
}

impl RestoreManager {
    pub async fn restore(
        &self,
        backup_path: &Path,
    ) -> Result<RestoreResult, RestoreError> {
        tracing::info!("Starting restore from {:?}", backup_path);

        // Verify backup integrity
        if self.config.verify_before_restore {
            self.verify_backup(backup_path).await?;
        }

        // Open backup
        let mut reader = BackupReader::open(backup_path).await?;
        let metadata = reader.read_metadata().await?;

        // Create target storage
        std::fs::create_dir_all(&self.config.target_dir)?;

        let storage = Storage::create(&self.config.target_dir).await?;

        // Restore based on backup type
        let result = match metadata.backup_type {
            BackupType::Full => {
                self.restore_full(&mut reader, &storage).await?
            }
            BackupType::Incremental { base_id, .. } => {
                return Err(RestoreError::IncrementalRequiresBase(base_id));
            }
        };

        // Apply point-in-time recovery if specified
        if let Some(target_time) = self.config.point_in_time {
            self.apply_pitr(&storage, &metadata, target_time).await?;
        }

        // Verify restored data
        let verify_result = self.verify_restored_data(&storage, &metadata).await?;

        tracing::info!("Restore completed: {} entities", result.entity_count);

        Ok(RestoreResult {
            entity_count: result.entity_count,
            verification: verify_result,
        })
    }

    pub async fn restore_chain(
        &self,
        backups: &[PathBuf],
    ) -> Result<RestoreResult, RestoreError> {
        // Validate backup chain
        let mut chain = Vec::new();
        for path in backups {
            let reader = BackupReader::open(path).await?;
            let metadata = reader.read_metadata().await?;
            chain.push((path.clone(), metadata));
        }

        // Verify chain integrity
        self.verify_chain(&chain)?;

        // Restore full backup first
        let (full_path, _) = &chain[0];
        let mut reader = BackupReader::open(full_path).await?;

        let storage = Storage::create(&self.config.target_dir).await?;
        let mut result = self.restore_full(&mut reader, &storage).await?;

        // Apply incrementals in order
        for (incr_path, _) in chain.iter().skip(1) {
            let mut reader = BackupReader::open(incr_path).await?;
            let incr_result = self.apply_incremental(&mut reader, &storage).await?;
            result.entity_count = incr_result.entity_count;
        }

        Ok(result)
    }

    async fn restore_full(
        &self,
        reader: &mut BackupReader,
        storage: &Storage,
    ) -> Result<InternalRestoreResult, RestoreError> {
        let mut entity_count = 0u64;

        while let Some(record) = reader.read_record().await? {
            match record {
                BackupRecord::Entity(entity) => {
                    storage.restore_entity(entity).await?;
                    entity_count += 1;
                }
                BackupRecord::WalRecord(wal) => {
                    storage.apply_wal_record(wal).await?;
                }
                _ => {}
            }
        }

        Ok(InternalRestoreResult { entity_count })
    }

    async fn apply_pitr(
        &self,
        storage: &Storage,
        metadata: &BackupMetadata,
        target_time: DateTime<Utc>,
    ) -> Result<(), RestoreError> {
        tracing::info!("Applying point-in-time recovery to {}", target_time);

        // Read WAL records and apply up to target time
        let wal_path = self.config.target_dir.join("wal");
        let wal_reader = WalReader::open(&wal_path).await?;

        let mut applied = 0u64;
        for record in wal_reader.iter_from(metadata.checkpoint_lsn) {
            if record.timestamp > target_time {
                break;
            }

            storage.apply_wal_record(record).await?;
            applied += 1;
        }

        tracing::info!("Applied {} WAL records for PITR", applied);

        Ok(())
    }
}
```

### Backup Scheduling

```rust
pub struct BackupScheduler {
    manager: Arc<BackupManager>,
    schedule: BackupSchedule,
    running: AtomicBool,
}

#[derive(Clone)]
pub struct BackupSchedule {
    pub full_backup_cron: String,
    pub incremental_backup_cron: String,
    pub retention_days: u32,
}

impl BackupScheduler {
    pub fn start(&self) {
        let manager = self.manager.clone();
        let schedule = self.schedule.clone();

        tokio::spawn(async move {
            let full_schedule = cron::Schedule::from_str(&schedule.full_backup_cron).unwrap();
            let incr_schedule = cron::Schedule::from_str(&schedule.incremental_backup_cron).unwrap();

            loop {
                let now = chrono::Utc::now();

                // Check for full backup
                if let Some(next_full) = full_schedule.upcoming(chrono::Utc).next() {
                    if next_full <= now {
                        if let Err(e) = manager.create_full_backup().await {
                            tracing::error!("Scheduled full backup failed: {}", e);
                        }
                    }
                }

                // Check for incremental backup
                if let Some(next_incr) = incr_schedule.upcoming(chrono::Utc).next() {
                    if next_incr <= now {
                        if let Some(last_backup) = manager.get_last_backup().await {
                            if let Err(e) = manager.create_incremental_backup(&last_backup).await {
                                tracing::error!("Scheduled incremental backup failed: {}", e);
                            }
                        }
                    }
                }

                tokio::time::sleep(Duration::from_secs(60)).await;
            }
        });
    }
}
```

### Implementation Notes
- Full backups capture complete database state
- Incremental backups only capture WAL changes
- PITR allows recovery to any point in WAL
- Compression reduces storage requirements
- Encryption protects sensitive data
- Verification ensures backup integrity
- Retention policies prevent disk exhaustion
- Scheduled backups run automatically

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-core/src/backup/mod.rs` | Create | Backup module |
| `ecsdb-core/src/backup/manager.rs` | Create | Backup manager |
| `ecsdb-core/src/backup/writer.rs` | Create | Backup writer |
| `ecsdb-core/src/backup/reader.rs` | Create | Backup reader |
| `ecsdb-core/src/backup/restore.rs` | Create | Restore manager |
| `ecsdb-core/src/backup/scheduler.rs` | Create | Backup scheduling |

## Testing Requirements
- [ ] Unit tests for backup writing
- [ ] Unit tests for backup reading
- [ ] Tests for incremental backups
- [ ] Tests for backup chain restore
- [ ] Tests for PITR
- [ ] Tests for compression
- [ ] Tests for verification
- [ ] Integration tests with real data
- [ ] Performance benchmarks

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Backups are consistent and complete
- [ ] Restore produces exact copy
- [ ] PITR works correctly
- [ ] Documentation added
- [ ] Code reviewed
