//! Transaction recovery from Write-Ahead Log (WAL).
//!
//! This module implements crash recovery for the transaction system using an
//! ARIES-style three-phase protocol:
//!
//! 1. **Analysis**: Scan the WAL to identify which transactions committed and
//!    which were still active at crash time.
//!
//! 2. **Redo**: Replay all operations from committed transactions to restore
//!    the database to its committed state.
//!
//! 3. **Undo**: Roll back operations from incomplete (uncommitted) transactions
//!    to ensure atomicity.
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_txn::recovery::{RecoveryManager, RecoveryConfig, NoOpRecoveryTarget};
//! use std::sync::Arc;
//!
//! let target = Arc::new(NoOpRecoveryTarget);
//! let config = RecoveryConfig::default();
//! let manager = RecoveryManager::new(config, target);
//!
//! let stats = manager.recover("/path/to/wal")?;
//! println!("Recovered {} transactions", stats.transactions_recovered);
//! ```
//!
//! # Recovery Target
//!
//! The [`RecoveryTarget`] trait defines the interface for applying recovered
//! operations. Implementations are provided by the storage layer and transaction
//! manager.
//!
//! # Point-in-Time Recovery
//!
//! Use [`RecoveryConfig::recover_to`] to recover to a specific LSN, enabling
//! point-in-time recovery:
//!
//! ```rust,ignore
//! let config = RecoveryConfig::default()
//!     .recover_to(WalSequenceNumber::new(1000));
//! ```

pub mod analysis;
pub mod config;
pub mod error;
pub mod manager;
pub mod progress;
pub mod stats;

pub use analysis::{AnalysisResult, CheckpointInfo};
pub use config::RecoveryConfig;
pub use error::{RecoveryError, RecoveryResult};
pub use manager::{NoOpRecoveryTarget, RecoveryManager, RecoveryTarget};
pub use progress::{
    LoggingProgressCallback, NoOpProgressCallback, RecoveryPhase, RecoveryProgress,
    RecoveryProgressCallback,
};
pub use stats::{RecoveryStats, RecoveryStatsSnapshot};
