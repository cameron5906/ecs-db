# TICKET-18-017: Graceful Degradation

## Summary
Implement graceful degradation for memory pressure, disk space issues, and other resource constraints. This includes automatic read-only mode to protect data integrity.

## Priority
High

## Estimated Effort
5 story points

## Technical Details

### Resource Monitor

```rust
use std::sync::atomic::{AtomicU64, AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

/// Monitors system resources and triggers degradation
pub struct ResourceMonitor {
    config: ResourceConfig,
    state: Arc<ResourceState>,
    shutdown: watch::Sender<bool>,
}

#[derive(Debug, Clone)]
pub struct ResourceConfig {
    /// Check interval
    pub check_interval: Duration,

    /// Memory warning threshold (0.0-1.0)
    pub memory_warning_threshold: f64,

    /// Memory critical threshold (0.0-1.0)
    pub memory_critical_threshold: f64,

    /// Disk warning threshold (bytes remaining)
    pub disk_warning_bytes: u64,

    /// Disk critical threshold (bytes remaining)
    pub disk_critical_bytes: u64,

    /// Enable automatic read-only mode
    pub auto_read_only: bool,

    /// Enable automatic cache eviction
    pub auto_evict_cache: bool,

    /// Enable automatic compaction pause
    pub auto_pause_compaction: bool,
}

impl Default for ResourceConfig {
    fn default() -> Self {
        Self {
            check_interval: Duration::from_secs(5),
            memory_warning_threshold: 0.80,
            memory_critical_threshold: 0.95,
            disk_warning_bytes: 1024 * 1024 * 1024, // 1 GB
            disk_critical_bytes: 100 * 1024 * 1024, // 100 MB
            auto_read_only: true,
            auto_evict_cache: true,
            auto_pause_compaction: true,
        }
    }
}

/// Current resource state
pub struct ResourceState {
    /// Memory usage (0.0-1.0)
    memory_usage: AtomicU64, // Stored as f64 bits

    /// Available disk space (bytes)
    disk_available: AtomicU64,

    /// Current health level
    health_level: parking_lot::RwLock<HealthLevel>,

    /// Read-only mode active
    read_only: AtomicBool,

    /// Compaction paused
    compaction_paused: AtomicBool,

    /// Active alerts
    alerts: parking_lot::RwLock<Vec<ResourceAlert>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthLevel {
    Healthy,
    Warning,
    Critical,
    Degraded,
}

#[derive(Debug, Clone)]
pub struct ResourceAlert {
    pub alert_type: AlertType,
    pub message: String,
    pub timestamp: std::time::Instant,
    pub auto_action: Option<AutoAction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertType {
    MemoryWarning,
    MemoryCritical,
    DiskWarning,
    DiskCritical,
    ReadOnlyEnabled,
    CompactionPaused,
}

#[derive(Debug, Clone, Copy)]
pub enum AutoAction {
    CacheEviction { bytes_freed: u64 },
    CompactionPaused,
    ReadOnlyEnabled,
}

impl ResourceMonitor {
    pub fn new(config: ResourceConfig) -> Self {
        let (shutdown_tx, _) = watch::channel(false);

        Self {
            config,
            state: Arc::new(ResourceState::new()),
            shutdown: shutdown_tx,
        }
    }

    /// Start monitoring in background
    pub fn start(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let monitor = Arc::clone(self);

        tokio::spawn(async move {
            let mut interval = tokio::time::interval(monitor.config.check_interval);
            let mut shutdown_rx = monitor.shutdown.subscribe();

            loop {
                tokio::select! {
                    _ = interval.tick() => {
                        monitor.check_resources().await;
                    }
                    _ = shutdown_rx.changed() => {
                        tracing::info!("Resource monitor shutting down");
                        break;
                    }
                }
            }
        })
    }

    /// Check resource usage and take action
    async fn check_resources(&self) {
        let memory_usage = self.get_memory_usage();
        let disk_available = self.get_disk_available().await;

        self.state.set_memory_usage(memory_usage);
        self.state.set_disk_available(disk_available);

        let mut new_level = HealthLevel::Healthy;
        let mut actions = Vec::new();

        // Check memory
        if memory_usage >= self.config.memory_critical_threshold {
            new_level = HealthLevel::Critical;
            actions.push(self.handle_memory_critical().await);
        } else if memory_usage >= self.config.memory_warning_threshold {
            if new_level == HealthLevel::Healthy {
                new_level = HealthLevel::Warning;
            }
            actions.push(self.handle_memory_warning().await);
        }

        // Check disk
        if disk_available <= self.config.disk_critical_bytes {
            new_level = HealthLevel::Critical;
            actions.push(self.handle_disk_critical().await);
        } else if disk_available <= self.config.disk_warning_bytes {
            if new_level == HealthLevel::Healthy {
                new_level = HealthLevel::Warning;
            }
            actions.push(self.handle_disk_warning().await);
        }

        self.state.set_health_level(new_level);

        // Log actions taken
        for action in actions.into_iter().flatten() {
            tracing::warn!("Auto action taken: {:?}", action);
        }
    }

    fn get_memory_usage(&self) -> f64 {
        #[cfg(target_os = "linux")]
        {
            if let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") {
                let mut total = 0u64;
                let mut available = 0u64;

                for line in meminfo.lines() {
                    if line.starts_with("MemTotal:") {
                        total = parse_meminfo_value(line);
                    } else if line.starts_with("MemAvailable:") {
                        available = parse_meminfo_value(line);
                    }
                }

                if total > 0 {
                    return 1.0 - (available as f64 / total as f64);
                }
            }
        }

        #[cfg(target_os = "macos")]
        {
            // Use host_statistics64
        }

        #[cfg(target_os = "windows")]
        {
            // Use GlobalMemoryStatusEx
        }

        0.0 // Default if unable to determine
    }

    async fn get_disk_available(&self) -> u64 {
        // Get available space on data directory
        // TODO: Get actual data directory path
        let path = std::path::Path::new(".");

        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if let Ok(stat) = nix::sys::statvfs::statvfs(path) {
                return stat.blocks_available() * stat.fragment_size();
            }
        }

        #[cfg(windows)]
        {
            // Use GetDiskFreeSpaceExW
        }

        u64::MAX // Default if unable to determine
    }

    async fn handle_memory_critical(&self) -> Option<AutoAction> {
        self.state.add_alert(ResourceAlert {
            alert_type: AlertType::MemoryCritical,
            message: "Memory usage critical".into(),
            timestamp: std::time::Instant::now(),
            auto_action: None,
        });

        if self.config.auto_evict_cache {
            // Evict cache aggressively
            // Return bytes freed
            return Some(AutoAction::CacheEviction { bytes_freed: 0 });
        }

        None
    }

    async fn handle_memory_warning(&self) -> Option<AutoAction> {
        self.state.add_alert(ResourceAlert {
            alert_type: AlertType::MemoryWarning,
            message: "Memory usage elevated".into(),
            timestamp: std::time::Instant::now(),
            auto_action: None,
        });

        if self.config.auto_evict_cache {
            // Evict some cache entries
        }

        None
    }

    async fn handle_disk_critical(&self) -> Option<AutoAction> {
        self.state.add_alert(ResourceAlert {
            alert_type: AlertType::DiskCritical,
            message: "Disk space critical".into(),
            timestamp: std::time::Instant::now(),
            auto_action: None,
        });

        // Enable read-only mode to prevent further writes
        if self.config.auto_read_only {
            self.state.set_read_only(true);
            return Some(AutoAction::ReadOnlyEnabled);
        }

        None
    }

    async fn handle_disk_warning(&self) -> Option<AutoAction> {
        self.state.add_alert(ResourceAlert {
            alert_type: AlertType::DiskWarning,
            message: "Disk space low".into(),
            timestamp: std::time::Instant::now(),
            auto_action: None,
        });

        // Pause compaction to reduce disk writes
        if self.config.auto_pause_compaction {
            self.state.set_compaction_paused(true);
            return Some(AutoAction::CompactionPaused);
        }

        None
    }

    pub fn state(&self) -> &ResourceState {
        &self.state
    }

    pub fn shutdown(&self) {
        let _ = self.shutdown.send(true);
    }
}

impl ResourceState {
    pub fn new() -> Self {
        Self {
            memory_usage: AtomicU64::new(0),
            disk_available: AtomicU64::new(u64::MAX),
            health_level: parking_lot::RwLock::new(HealthLevel::Healthy),
            read_only: AtomicBool::new(false),
            compaction_paused: AtomicBool::new(false),
            alerts: parking_lot::RwLock::new(Vec::new()),
        }
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only.load(Ordering::SeqCst)
    }

    pub fn set_read_only(&self, value: bool) {
        self.read_only.store(value, Ordering::SeqCst);
    }

    pub fn is_compaction_paused(&self) -> bool {
        self.compaction_paused.load(Ordering::SeqCst)
    }

    pub fn set_compaction_paused(&self, value: bool) {
        self.compaction_paused.store(value, Ordering::SeqCst);
    }

    pub fn health_level(&self) -> HealthLevel {
        *self.health_level.read()
    }

    fn set_health_level(&self, level: HealthLevel) {
        *self.health_level.write() = level;
    }

    fn set_memory_usage(&self, usage: f64) {
        self.memory_usage.store(usage.to_bits(), Ordering::Relaxed);
    }

    fn set_disk_available(&self, bytes: u64) {
        self.disk_available.store(bytes, Ordering::Relaxed);
    }

    fn add_alert(&self, alert: ResourceAlert) {
        let mut alerts = self.alerts.write();
        alerts.push(alert);

        // Keep only recent alerts
        if alerts.len() > 100 {
            alerts.remove(0);
        }
    }

    pub fn get_alerts(&self) -> Vec<ResourceAlert> {
        self.alerts.read().clone()
    }
}

fn parse_meminfo_value(line: &str) -> u64 {
    line.split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0) * 1024 // Convert from KB to bytes
}
```

### Read-Only Mode Enforcement

```rust
/// Guard that enforces read-only mode
pub struct WriteGuard<'a> {
    resource_state: &'a ResourceState,
}

impl<'a> WriteGuard<'a> {
    pub fn try_acquire(resource_state: &'a ResourceState) -> Result<Self, DegradationError> {
        if resource_state.is_read_only() {
            return Err(DegradationError::ReadOnlyMode);
        }
        Ok(Self { resource_state })
    }
}

/// Trait for operations that check degradation state
pub trait DegradationAware {
    fn check_write_allowed(&self) -> Result<(), DegradationError>;
    fn check_compaction_allowed(&self) -> Result<(), DegradationError>;
}

impl DegradationAware for ResourceState {
    fn check_write_allowed(&self) -> Result<(), DegradationError> {
        if self.is_read_only() {
            return Err(DegradationError::ReadOnlyMode);
        }
        Ok(())
    }

    fn check_compaction_allowed(&self) -> Result<(), DegradationError> {
        if self.is_compaction_paused() {
            return Err(DegradationError::CompactionPaused);
        }
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DegradationError {
    #[error("Database is in read-only mode due to resource constraints")]
    ReadOnlyMode,

    #[error("Compaction is paused due to resource constraints")]
    CompactionPaused,

    #[error("Operation rejected due to memory pressure")]
    MemoryPressure,

    #[error("Operation rejected due to disk space")]
    DiskSpace,
}
```

### Integration with Database Operations

```rust
/// Database with degradation awareness
impl Database {
    pub async fn insert(&self, entity_id: EntityId, data: EntityData) -> Result<(), DatabaseError> {
        // Check if writes are allowed
        self.resource_state.check_write_allowed()
            .map_err(|e| DatabaseError::Degraded(e))?;

        // Proceed with insert
        self.storage.insert(entity_id, data).await
    }

    pub async fn update(&self, entity_id: EntityId, data: EntityData) -> Result<(), DatabaseError> {
        self.resource_state.check_write_allowed()
            .map_err(|e| DatabaseError::Degraded(e))?;

        self.storage.update(entity_id, data).await
    }

    pub async fn delete(&self, entity_id: EntityId) -> Result<(), DatabaseError> {
        self.resource_state.check_write_allowed()
            .map_err(|e| DatabaseError::Degraded(e))?;

        self.storage.delete(entity_id).await
    }

    pub async fn query<T>(&self) -> Result<QueryResult<T>, DatabaseError> {
        // Reads always allowed
        self.storage.query().await
    }
}

/// Compaction scheduler with degradation awareness
impl CompactionScheduler {
    async fn should_run_compaction(&self) -> bool {
        if self.resource_state.is_compaction_paused() {
            return false;
        }

        // Other checks...
        true
    }
}
```

### Recovery from Degraded State

```rust
impl ResourceMonitor {
    /// Attempt to recover from degraded state
    pub async fn attempt_recovery(&self) -> RecoveryResult {
        let mut recovered = Vec::new();

        // Check if memory recovered
        let memory_usage = self.get_memory_usage();
        if memory_usage < self.config.memory_warning_threshold {
            // Memory recovered
        }

        // Check if disk recovered
        let disk_available = self.get_disk_available().await;
        if disk_available > self.config.disk_warning_bytes {
            // Disk recovered, can resume compaction
            if self.state.is_compaction_paused() {
                self.state.set_compaction_paused(false);
                recovered.push(RecoveryAction::CompactionResumed);
            }
        }

        if disk_available > self.config.disk_critical_bytes * 2 {
            // Disk well recovered, can exit read-only
            if self.state.is_read_only() {
                // Require manual intervention to exit read-only
                // for safety
            }
        }

        RecoveryResult { actions: recovered }
    }

    /// Manually exit read-only mode
    pub fn exit_read_only_mode(&self) -> Result<(), DegradationError> {
        let disk = self.state.disk_available.load(Ordering::Relaxed);
        if disk < self.config.disk_critical_bytes {
            return Err(DegradationError::DiskSpace);
        }

        self.state.set_read_only(false);
        tracing::info!("Exited read-only mode manually");
        Ok(())
    }
}

pub struct RecoveryResult {
    pub actions: Vec<RecoveryAction>,
}

pub enum RecoveryAction {
    CompactionResumed,
    CacheRestored,
}
```

## Acceptance Criteria
- [ ] `ResourceMonitor` tracks memory and disk usage
- [ ] Configurable warning and critical thresholds
- [ ] Automatic read-only mode on disk critical
- [ ] Automatic compaction pause on disk warning
- [ ] Automatic cache eviction on memory pressure
- [ ] Alert system for resource issues
- [ ] Write guard prevents writes in read-only mode
- [ ] Recovery detection and action
- [ ] Manual exit from read-only mode
- [ ] Integration with database operations
- [ ] Unit tests for degradation scenarios

## Dependencies
- None

## Blocked By
- None

## Notes
- Read-only mode protects data integrity
- Manual exit from read-only prevents accidental resume
- Compaction pause reduces disk usage temporarily
- Cache eviction frees memory quickly
