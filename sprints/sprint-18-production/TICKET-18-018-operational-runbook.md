# TICKET-18-018: Operational Runbook

## Summary
Create comprehensive operational documentation covering startup/shutdown procedures, backup/restore processes, and monitoring setup. This enables safe production operation.

## Priority
High

## Estimated Effort
3 story points

## Technical Details

### Runbook Structure

```markdown
# ECS-DB Operational Runbook

## Table of Contents
1. System Overview
2. Startup Procedures
3. Shutdown Procedures
4. Backup and Restore
5. Monitoring and Alerting
6. Common Operations
7. Troubleshooting
8. Emergency Procedures
```

### Startup Procedures

```rust
/// Startup configuration and procedures
pub mod startup {
    use super::*;

    /// Pre-flight checks before starting database
    pub struct PreflightChecks {
        checks: Vec<PreflightCheck>,
    }

    pub struct PreflightCheck {
        pub name: String,
        pub check: Box<dyn Fn() -> PreflightResult>,
        pub required: bool,
    }

    pub enum PreflightResult {
        Ok,
        Warning(String),
        Failed(String),
    }

    impl PreflightChecks {
        pub fn default_checks() -> Self {
            Self {
                checks: vec![
                    PreflightCheck {
                        name: "Data directory writable".into(),
                        check: Box::new(|| check_data_dir_writable()),
                        required: true,
                    },
                    PreflightCheck {
                        name: "Sufficient disk space".into(),
                        check: Box::new(|| check_disk_space()),
                        required: true,
                    },
                    PreflightCheck {
                        name: "WAL integrity".into(),
                        check: Box::new(|| check_wal_integrity()),
                        required: true,
                    },
                    PreflightCheck {
                        name: "Configuration valid".into(),
                        check: Box::new(|| check_config()),
                        required: true,
                    },
                    PreflightCheck {
                        name: "Previous shutdown clean".into(),
                        check: Box::new(|| check_clean_shutdown()),
                        required: false,
                    },
                ],
            }
        }

        pub fn run_all(&self) -> Vec<(String, PreflightResult)> {
            self.checks.iter().map(|c| {
                let result = (c.check)();
                (c.name.clone(), result)
            }).collect()
        }
    }

    fn check_data_dir_writable() -> PreflightResult {
        // Implementation
        PreflightResult::Ok
    }

    fn check_disk_space() -> PreflightResult {
        // Check at least 1GB free
        PreflightResult::Ok
    }

    fn check_wal_integrity() -> PreflightResult {
        // Verify WAL checksums
        PreflightResult::Ok
    }

    fn check_config() -> PreflightResult {
        // Validate configuration
        PreflightResult::Ok
    }

    fn check_clean_shutdown() -> PreflightResult {
        // Check for clean shutdown marker
        PreflightResult::Ok
    }
}
```

### Startup Documentation

```markdown
## 2. Startup Procedures

### 2.1 Pre-Startup Checklist
Before starting the database:

1. **Verify System Resources**
   - [ ] At least 1GB free disk space
   - [ ] Sufficient memory (recommended: 4GB minimum)
   - [ ] Network ports available (default: 7000)

2. **Configuration Review**
   - [ ] Data directory path is correct
   - [ ] WAL directory path is correct (if separate)
   - [ ] Cluster configuration matches deployment

3. **Previous Instance**
   - [ ] No other instance using same data directory
   - [ ] Previous instance shut down cleanly

### 2.2 Startup Command

```bash
# Standard startup
ecsdb-server --config /etc/ecsdb/config.toml

# With environment overrides
ECSDB_DATA_DIR=/data/ecsdb ecsdb-server

# Debug mode
ecsdb-server --config /etc/ecsdb/config.toml --log-level debug
```

### 2.3 Startup Verification

After startup, verify the database is healthy:

```bash
# Health check
curl http://localhost:7000/health

# Expected response:
# {"status": "healthy", "version": "1.0.0", "uptime_seconds": 5}

# Check metrics
curl http://localhost:9090/metrics | grep ecsdb_ready
# ecsdb_ready 1
```

### 2.4 Recovery Startup

If the previous shutdown was not clean:

1. The database will automatically run crash recovery
2. Monitor logs for recovery progress
3. Recovery may take several minutes for large datasets
4. Do not interrupt recovery process

```bash
# Monitor recovery progress
tail -f /var/log/ecsdb/ecsdb.log | grep -i recovery
```
```

### Shutdown Procedures

```markdown
## 3. Shutdown Procedures

### 3.1 Graceful Shutdown

Always use graceful shutdown when possible:

```bash
# Send SIGTERM
kill -TERM $(pidof ecsdb-server)

# Or use systemctl
systemctl stop ecsdb

# Or use admin API
curl -X POST http://localhost:7000/admin/shutdown
```

### 3.2 Shutdown Verification

Monitor logs for clean shutdown:

```
[INFO] Received shutdown signal
[INFO] Stopping accepting new connections
[INFO] Waiting for active transactions (timeout: 30s)
[INFO] Flushing all dirty pages
[INFO] Creating clean shutdown checkpoint
[INFO] Shutdown complete
```

### 3.3 Emergency Shutdown

Only use if graceful shutdown fails:

```bash
# Force kill (may require recovery on restart)
kill -9 $(pidof ecsdb-server)
```

**Warning**: Emergency shutdown will require crash recovery on restart and may cause data loss for uncommitted transactions.
```

### Backup and Restore Procedures

```rust
/// Backup and restore operations
pub mod backup {
    use super::*;
    use std::path::Path;

    /// Create a consistent backup
    pub struct BackupManager {
        database: Arc<Database>,
        backup_dir: PathBuf,
    }

    impl BackupManager {
        /// Create full backup
        pub async fn create_full_backup(&self, name: &str) -> Result<BackupInfo, BackupError> {
            let backup_path = self.backup_dir.join(name);
            std::fs::create_dir_all(&backup_path)?;

            // 1. Create checkpoint to ensure consistency
            self.database.checkpoint().await?;

            // 2. Copy data files
            self.copy_data_files(&backup_path).await?;

            // 3. Copy WAL files
            self.copy_wal_files(&backup_path).await?;

            // 4. Write manifest
            let manifest = BackupManifest {
                created_at: chrono::Utc::now(),
                backup_type: BackupType::Full,
                lsn: self.database.current_lsn().await?,
                version: env!("CARGO_PKG_VERSION").to_string(),
            };
            manifest.write(&backup_path)?;

            Ok(BackupInfo {
                path: backup_path,
                manifest,
            })
        }

        /// Create incremental backup
        pub async fn create_incremental_backup(
            &self,
            name: &str,
            base_backup: &Path,
        ) -> Result<BackupInfo, BackupError> {
            // Copy only WAL files since last backup
            todo!()
        }

        /// Restore from backup
        pub async fn restore(
            backup_path: &Path,
            target_path: &Path,
        ) -> Result<(), BackupError> {
            // 1. Verify manifest
            let manifest = BackupManifest::read(backup_path)?;
            manifest.verify()?;

            // 2. Copy files to target
            copy_dir_all(backup_path.join("data"), target_path.join("data"))?;
            copy_dir_all(backup_path.join("wal"), target_path.join("wal"))?;

            // 3. Remove clean shutdown marker (force recovery)
            std::fs::remove_file(target_path.join(".clean_shutdown")).ok();

            Ok(())
        }
    }

    #[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
    pub struct BackupManifest {
        pub created_at: chrono::DateTime<chrono::Utc>,
        pub backup_type: BackupType,
        pub lsn: LSN,
        pub version: String,
    }

    #[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
    pub enum BackupType {
        Full,
        Incremental,
    }

    pub struct BackupInfo {
        pub path: PathBuf,
        pub manifest: BackupManifest,
    }

    #[derive(Debug, thiserror::Error)]
    pub enum BackupError {
        #[error("IO error: {0}")]
        Io(#[from] std::io::Error),

        #[error("Manifest error: {0}")]
        Manifest(String),

        #[error("Version mismatch: backup is {backup}, current is {current}")]
        VersionMismatch { backup: String, current: String },
    }
}
```

### Backup Documentation

```markdown
## 4. Backup and Restore

### 4.1 Full Backup

```bash
# Create full backup
ecsdb-admin backup create --type full --name backup-$(date +%Y%m%d)

# Or via API
curl -X POST http://localhost:7000/admin/backup \
  -H "Content-Type: application/json" \
  -d '{"type": "full", "name": "backup-20240101"}'
```

### 4.2 Incremental Backup

```bash
# Create incremental backup based on previous full
ecsdb-admin backup create --type incremental \
  --base /backups/backup-20240101 \
  --name backup-20240102
```

### 4.3 Backup Verification

```bash
# Verify backup integrity
ecsdb-admin backup verify /backups/backup-20240101

# Expected output:
# Backup verification complete
# - Manifest: OK
# - Data files: OK (1234 files, 10.5 GB)
# - WAL files: OK (56 files, 512 MB)
# - Checksums: OK
```

### 4.4 Restore Procedure

**Warning**: Restore will overwrite existing data!

```bash
# Stop the database
systemctl stop ecsdb

# Restore backup
ecsdb-admin restore /backups/backup-20240101 /var/lib/ecsdb

# Start database (will run recovery)
systemctl start ecsdb
```

### 4.5 Point-in-Time Recovery

```bash
# Restore to specific point in time
ecsdb-admin restore /backups/backup-20240101 /var/lib/ecsdb \
  --pit "2024-01-01T12:30:00Z"
```
```

### Monitoring Setup

```markdown
## 5. Monitoring and Alerting

### 5.1 Prometheus Integration

Add to `prometheus.yml`:

```yaml
scrape_configs:
  - job_name: 'ecsdb'
    static_configs:
      - targets: ['localhost:9090']
    metrics_path: '/metrics'
```

### 5.2 Key Metrics

| Metric | Description | Alert Threshold |
|--------|-------------|-----------------|
| `ecsdb_entities_total` | Total entity count | - |
| `ecsdb_transactions_active` | Active transactions | > 1000 |
| `ecsdb_query_duration_seconds` | Query latency | p99 > 1s |
| `ecsdb_cache_hit_ratio` | Cache hit ratio | < 0.8 |
| `ecsdb_disk_usage_bytes` | Disk usage | > 90% capacity |
| `ecsdb_memory_usage_bytes` | Memory usage | > 85% limit |
| `ecsdb_compaction_pending_bytes` | Pending compaction | > 10 GB |
| `ecsdb_wal_size_bytes` | WAL size | > 1 GB |

### 5.3 Grafana Dashboard

Import the provided dashboard from `dashboards/ecsdb.json`.

Key panels:
- Entity count over time
- Query latency distribution
- Transaction throughput
- Cache hit ratio
- Disk and memory usage
- Compaction progress

### 5.4 Alerting Rules

```yaml
groups:
  - name: ecsdb
    rules:
      - alert: EcsDbHighLatency
        expr: histogram_quantile(0.99, ecsdb_query_duration_seconds_bucket) > 1
        for: 5m
        labels:
          severity: warning
        annotations:
          summary: "ECS-DB p99 latency is high"

      - alert: EcsDbLowCacheHitRatio
        expr: ecsdb_cache_hit_ratio < 0.8
        for: 10m
        labels:
          severity: warning
        annotations:
          summary: "ECS-DB cache hit ratio is low"

      - alert: EcsDbDiskSpaceLow
        expr: ecsdb_disk_available_bytes < 1073741824
        for: 5m
        labels:
          severity: critical
        annotations:
          summary: "ECS-DB disk space critically low"
```
```

### Troubleshooting Guide

```markdown
## 7. Troubleshooting

### 7.1 Database Won't Start

**Symptoms**: Server fails to start, exits immediately

**Diagnosis**:
```bash
# Check logs
tail -100 /var/log/ecsdb/ecsdb.log

# Check data directory permissions
ls -la /var/lib/ecsdb

# Check disk space
df -h /var/lib/ecsdb
```

**Common causes**:
1. Insufficient permissions on data directory
2. Another instance running
3. Corrupted configuration file
4. Insufficient disk space

### 7.2 High Query Latency

**Symptoms**: Queries taking longer than expected

**Diagnosis**:
```bash
# Check cache hit ratio
curl http://localhost:9090/metrics | grep cache_hit

# Check compaction status
curl http://localhost:7000/admin/compaction/status

# Check active queries
curl http://localhost:7000/admin/queries/active
```

**Solutions**:
1. Increase cache size if hit ratio low
2. Run manual compaction if too many levels
3. Check for expensive queries
4. Add indexes for common query patterns

### 7.3 Read-Only Mode

**Symptoms**: Writes failing with "read-only mode" error

**Diagnosis**:
```bash
# Check health status
curl http://localhost:7000/health

# Check disk space
df -h /var/lib/ecsdb

# Check resource alerts
curl http://localhost:7000/admin/alerts
```

**Resolution**:
1. Free disk space (delete old backups, logs)
2. Exit read-only mode:
   ```bash
   curl -X POST http://localhost:7000/admin/exit-read-only
   ```

### 7.4 Recovery Taking Too Long

**Symptoms**: Startup recovery running for extended time

**Expected durations**:
- Small dataset (<1GB): < 1 minute
- Medium dataset (1-10GB): 1-5 minutes
- Large dataset (10-100GB): 5-30 minutes

**If recovery is stuck**:
1. Check logs for progress
2. Do NOT interrupt unless absolutely necessary
3. Contact support if no progress for > 1 hour
```

### Emergency Procedures

```markdown
## 8. Emergency Procedures

### 8.1 Data Corruption Detected

1. **Stop the database immediately**
   ```bash
   systemctl stop ecsdb
   ```

2. **Do not attempt recovery**

3. **Preserve current state**
   ```bash
   cp -r /var/lib/ecsdb /var/lib/ecsdb-corrupt-$(date +%Y%m%d)
   ```

4. **Restore from backup**
   ```bash
   ecsdb-admin restore /backups/latest /var/lib/ecsdb
   ```

5. **Contact support with corrupt data copy**

### 8.2 Out of Disk Space

1. **Database will enter read-only mode automatically**

2. **Free space**:
   ```bash
   # Remove old backups
   rm -rf /backups/backup-old-*

   # Truncate logs
   > /var/log/ecsdb/ecsdb.log

   # Remove old WAL files (if safe)
   ecsdb-admin wal cleanup --keep-last 10
   ```

3. **Exit read-only mode**:
   ```bash
   curl -X POST http://localhost:7000/admin/exit-read-only
   ```

### 8.3 Runaway Query

1. **Identify the query**
   ```bash
   curl http://localhost:7000/admin/queries/active
   ```

2. **Cancel the query**
   ```bash
   curl -X POST http://localhost:7000/admin/queries/{query_id}/cancel
   ```

### 8.4 Cluster Node Failure

1. **Check remaining nodes are healthy**
2. **Verify replication status**
3. **Replace failed node following cluster recovery procedure**
```

## Acceptance Criteria
- [ ] Pre-flight checks implemented and documented
- [ ] Startup procedure with verification steps
- [ ] Graceful and emergency shutdown documented
- [ ] Full and incremental backup procedures
- [ ] Restore and point-in-time recovery procedures
- [ ] Prometheus metrics endpoint documented
- [ ] Key metrics and thresholds defined
- [ ] Grafana dashboard JSON provided
- [ ] Alerting rules for critical conditions
- [ ] Troubleshooting guide for common issues
- [ ] Emergency procedures for critical situations
- [ ] All procedures tested and verified

## Dependencies
- TICKET-18-010: Prometheus Metrics
- TICKET-18-017: Graceful Degradation

## Blocked By
- TICKET-18-010

## Notes
- Runbook should be reviewed by operations team
- Test all procedures in staging before production
- Keep runbook updated with system changes
- Include contact information for escalation
