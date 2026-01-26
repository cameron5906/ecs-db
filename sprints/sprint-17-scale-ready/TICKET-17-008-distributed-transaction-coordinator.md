# TICKET-17-008: DistributedTransactionCoordinator Skeleton

## Summary
Implement the skeleton for `DistributedTransactionCoordinator` with 2PC (Two-Phase Commit) prepare and commit phases. This provides the foundation for distributed transactions across partitions.

## Priority
Medium

## Estimated Effort
8 story points

## Technical Details

### Two-Phase Commit Protocol

```
Phase 1 (Prepare):
  Coordinator -> All Participants: PREPARE
  Participants -> Coordinator: VOTE (YES/NO)

Phase 2 (Commit/Abort):
  If all YES: Coordinator -> All Participants: COMMIT
  If any NO:  Coordinator -> All Participants: ABORT
  Participants -> Coordinator: ACK
```

### Implementation

```rust
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use parking_lot::RwLock;
use tokio::sync::mpsc;

/// Distributed transaction coordinator implementing 2PC
pub struct DistributedTransactionCoordinator {
    /// Local node ID
    local_node: NodeId,

    /// Partition map for routing
    partition_map: SharedPartitionMap,

    /// Transaction states
    transactions: RwLock<HashMap<TransactionId, DistributedTransactionState>>,

    /// Participant connections (stub for now)
    participants: Arc<ParticipantManager>,

    /// Transaction log for recovery
    txn_log: Arc<TransactionLog>,

    /// Configuration
    config: DistributedCoordinatorConfig,

    /// Statistics
    stats: DistributedCoordinatorStats,
}

/// State for a distributed transaction
#[derive(Debug, Clone)]
pub struct DistributedTransactionState {
    pub info: TransactionInfo,
    pub coordinator_node: NodeId,
    pub participant_votes: HashMap<PartitionId, ParticipantVote>,
    pub phase: TwoPhaseCommitPhase,
    pub prepare_deadline: Option<Instant>,
    pub commit_deadline: Option<Instant>,
}

/// Vote from a participant
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParticipantVote {
    Pending,
    Yes,
    No { reason: VoteNoReason },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoteNoReason {
    WriteConflict,
    LockTimeout,
    ValidationFailed,
    PartitionUnavailable,
}

/// Current phase of 2PC
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TwoPhaseCommitPhase {
    /// Transaction active, not yet preparing
    Active,
    /// Phase 1: Collecting votes
    Preparing,
    /// All voted yes, ready to commit
    Prepared,
    /// Phase 2: Sending commit
    Committing,
    /// Phase 2: Sending abort
    Aborting,
    /// Completed successfully
    Committed,
    /// Completed with abort
    Aborted,
}

#[derive(Debug, Clone)]
pub struct DistributedCoordinatorConfig {
    pub prepare_timeout: Duration,
    pub commit_timeout: Duration,
    pub max_retries: u32,
    pub enable_presumed_abort: bool,
}

impl Default for DistributedCoordinatorConfig {
    fn default() -> Self {
        Self {
            prepare_timeout: Duration::from_secs(10),
            commit_timeout: Duration::from_secs(30),
            max_retries: 3,
            enable_presumed_abort: true,
        }
    }
}

struct DistributedCoordinatorStats {
    transactions_started: AtomicU64,
    transactions_committed: AtomicU64,
    transactions_aborted: AtomicU64,
    prepare_failures: AtomicU64,
    commit_failures: AtomicU64,
    participants_contacted: AtomicU64,
}

impl DistributedTransactionCoordinator {
    pub fn new(
        local_node: NodeId,
        partition_map: SharedPartitionMap,
        participants: Arc<ParticipantManager>,
        txn_log: Arc<TransactionLog>,
        config: DistributedCoordinatorConfig,
    ) -> Self {
        Self {
            local_node,
            partition_map,
            transactions: RwLock::new(HashMap::new()),
            participants,
            txn_log,
            config,
            stats: DistributedCoordinatorStats {
                transactions_started: AtomicU64::new(0),
                transactions_committed: AtomicU64::new(0),
                transactions_aborted: AtomicU64::new(0),
                prepare_failures: AtomicU64::new(0),
                commit_failures: AtomicU64::new(0),
                participants_contacted: AtomicU64::new(0),
            },
        }
    }

    /// Send prepare to all participants
    async fn send_prepare_to_participants(
        &self,
        txn_id: TransactionId,
        partitions: &[PartitionId],
    ) -> Result<HashMap<PartitionId, ParticipantVote>, TransactionError> {
        let mut votes = HashMap::new();
        let deadline = Instant::now() + self.config.prepare_timeout;

        // Send prepare to each participant in parallel
        let mut futures = Vec::new();

        for partition in partitions {
            let partition_id = *partition;
            let participants = self.participants.clone();
            let txn_id = txn_id;

            futures.push(async move {
                let result = participants.send_prepare(txn_id, partition_id).await;
                (partition_id, result)
            });
        }

        // Collect votes with timeout
        let results = tokio::time::timeout(
            self.config.prepare_timeout,
            futures::future::join_all(futures),
        ).await;

        match results {
            Ok(vote_results) => {
                for (partition_id, result) in vote_results {
                    match result {
                        Ok(vote) => {
                            votes.insert(partition_id, vote);
                        }
                        Err(_) => {
                            votes.insert(partition_id, ParticipantVote::No {
                                reason: VoteNoReason::PartitionUnavailable,
                            });
                        }
                    }
                }
            }
            Err(_) => {
                // Timeout - mark pending votes as unavailable
                for partition in partitions {
                    votes.entry(*partition).or_insert(ParticipantVote::No {
                        reason: VoteNoReason::PartitionUnavailable,
                    });
                }
            }
        }

        Ok(votes)
    }

    /// Send commit to all participants
    async fn send_commit_to_participants(
        &self,
        txn_id: TransactionId,
        partitions: &[PartitionId],
    ) -> Result<(), TransactionError> {
        let mut futures = Vec::new();

        for partition in partitions {
            let partition_id = *partition;
            let participants = self.participants.clone();
            let txn_id = txn_id;

            futures.push(async move {
                participants.send_commit(txn_id, partition_id).await
            });
        }

        // Commit must eventually succeed - retry failures
        let results = futures::future::join_all(futures).await;

        for result in results {
            if let Err(e) = result {
                self.stats.commit_failures.fetch_add(1, Ordering::Relaxed);
                // Log error but continue - commit is durable once logged
                tracing::error!("Commit failed for participant: {}", e);
            }
        }

        Ok(())
    }

    /// Send abort to all participants
    async fn send_abort_to_participants(
        &self,
        txn_id: TransactionId,
        partitions: &[PartitionId],
    ) -> Result<(), TransactionError> {
        let futures: Vec<_> = partitions.iter().map(|partition| {
            let partition_id = *partition;
            let participants = self.participants.clone();
            let txn_id = txn_id;

            async move {
                participants.send_abort(txn_id, partition_id).await
            }
        }).collect();

        // Best effort abort - don't wait for all
        let _ = futures::future::join_all(futures).await;

        Ok(())
    }
}

#[async_trait]
impl TransactionCoordinator for DistributedTransactionCoordinator {
    async fn begin(&self, options: TransactionOptions) -> Result<TransactionHandle, TransactionError> {
        let txn_id = TransactionId::new();

        let info = TransactionInfo {
            id: txn_id,
            state: TransactionState::Active,
            isolation_level: options.isolation_level,
            start_time: Instant::now(),
            timeout: options.timeout,
            read_only: options.read_only,
            participant_partitions: Vec::new(),
        };

        let state = DistributedTransactionState {
            info: info.clone(),
            coordinator_node: self.local_node.clone(),
            participant_votes: HashMap::new(),
            phase: TwoPhaseCommitPhase::Active,
            prepare_deadline: None,
            commit_deadline: None,
        };

        // Log transaction start for recovery
        self.txn_log.log_begin(txn_id, &self.local_node).await?;

        self.transactions.write().insert(txn_id, state);
        self.stats.transactions_started.fetch_add(1, Ordering::Relaxed);

        Ok(TransactionHandle { id: txn_id, info })
    }

    async fn commit(&self, txn_id: TransactionId) -> Result<CommitResult, TransactionError> {
        // First prepare
        let prepare_result = self.prepare(txn_id).await?;

        match prepare_result {
            PrepareResult::Prepared => {
                // All participants ready - commit
                self.commit_prepared(txn_id).await
            }
            PrepareResult::Aborted { reason, .. } => {
                Ok(CommitResult::Conflict { reason })
            }
            PrepareResult::Timeout { .. } => {
                // Abort due to timeout
                self.abort(txn_id).await?;
                Ok(CommitResult::Timeout)
            }
        }
    }

    async fn abort(&self, txn_id: TransactionId) -> Result<AbortResult, TransactionError> {
        let partitions = {
            let mut txns = self.transactions.write();
            let state = txns.get_mut(&txn_id)
                .ok_or(TransactionError::NotFound(txn_id))?;

            match state.phase {
                TwoPhaseCommitPhase::Committed => {
                    return Ok(AbortResult::AlreadyCommitted);
                }
                TwoPhaseCommitPhase::Aborted => {
                    return Ok(AbortResult::AlreadyAborted);
                }
                _ => {}
            }

            state.phase = TwoPhaseCommitPhase::Aborting;
            state.info.participant_partitions.clone()
        };

        // Log abort decision
        self.txn_log.log_abort(txn_id).await?;

        // Send abort to all participants
        self.send_abort_to_participants(txn_id, &partitions).await?;

        // Update state
        {
            let mut txns = self.transactions.write();
            if let Some(state) = txns.get_mut(&txn_id) {
                state.phase = TwoPhaseCommitPhase::Aborted;
                state.info.state = TransactionState::Aborted;
            }
        }

        self.stats.transactions_aborted.fetch_add(1, Ordering::Relaxed);

        Ok(AbortResult::Aborted)
    }

    fn get_transaction(&self, txn_id: TransactionId) -> Option<TransactionInfo> {
        self.transactions.read()
            .get(&txn_id)
            .map(|s| s.info.clone())
    }

    fn is_active(&self, txn_id: TransactionId) -> bool {
        self.transactions.read()
            .get(&txn_id)
            .map(|s| matches!(s.phase, TwoPhaseCommitPhase::Active | TwoPhaseCommitPhase::Preparing))
            .unwrap_or(false)
    }

    fn add_participant(&self, txn_id: TransactionId, partition: PartitionId) -> Result<(), TransactionError> {
        let mut txns = self.transactions.write();
        let state = txns.get_mut(&txn_id)
            .ok_or(TransactionError::NotFound(txn_id))?;

        if !state.info.participant_partitions.contains(&partition) {
            state.info.participant_partitions.push(partition);
            state.participant_votes.insert(partition, ParticipantVote::Pending);
            self.stats.participants_contacted.fetch_add(1, Ordering::Relaxed);
        }

        Ok(())
    }

    fn active_transactions(&self) -> Vec<TransactionInfo> {
        self.transactions.read()
            .values()
            .filter(|s| matches!(s.phase, TwoPhaseCommitPhase::Active | TwoPhaseCommitPhase::Preparing))
            .map(|s| s.info.clone())
            .collect()
    }

    fn stats(&self) -> CoordinatorStats {
        CoordinatorStats {
            transactions_started: self.stats.transactions_started.load(Ordering::Relaxed),
            transactions_committed: self.stats.transactions_committed.load(Ordering::Relaxed),
            transactions_aborted: self.stats.transactions_aborted.load(Ordering::Relaxed),
            transactions_expired: 0,
            active_transactions: self.transactions.read().len() as u64,
            avg_transaction_duration_ms: 0.0, // TODO: Track
            commit_conflicts: self.stats.prepare_failures.load(Ordering::Relaxed),
        }
    }

    async fn cleanup_expired(&self) -> usize {
        // TODO: Implement timeout handling
        0
    }
}

#[async_trait]
impl DistributedTransactionCoordinator for DistributedTransactionCoordinator {
    async fn prepare(&self, txn_id: TransactionId) -> Result<PrepareResult, TransactionError> {
        let partitions = {
            let mut txns = self.transactions.write();
            let state = txns.get_mut(&txn_id)
                .ok_or(TransactionError::NotFound(txn_id))?;

            if state.phase != TwoPhaseCommitPhase::Active {
                return Err(TransactionError::InvalidState(txn_id, state.info.state));
            }

            state.phase = TwoPhaseCommitPhase::Preparing;
            state.prepare_deadline = Some(Instant::now() + self.config.prepare_timeout);
            state.info.participant_partitions.clone()
        };

        if partitions.is_empty() {
            // No participants - nothing to prepare
            let mut txns = self.transactions.write();
            if let Some(state) = txns.get_mut(&txn_id) {
                state.phase = TwoPhaseCommitPhase::Prepared;
            }
            return Ok(PrepareResult::Prepared);
        }

        // Log prepare start
        self.txn_log.log_prepare(txn_id, &partitions).await?;

        // Collect votes from all participants
        let votes = self.send_prepare_to_participants(txn_id, &partitions).await?;

        // Update votes and check result
        {
            let mut txns = self.transactions.write();
            let state = txns.get_mut(&txn_id)
                .ok_or(TransactionError::NotFound(txn_id))?;

            state.participant_votes = votes.clone();

            // Check if all voted yes
            let all_yes = votes.values().all(|v| matches!(v, ParticipantVote::Yes));
            let any_no = votes.iter()
                .filter_map(|(p, v)| match v {
                    ParticipantVote::No { reason } => Some((*p, *reason)),
                    _ => None,
                })
                .collect::<Vec<_>>();

            if all_yes {
                state.phase = TwoPhaseCommitPhase::Prepared;

                // Log prepared state
                drop(txns);
                self.txn_log.log_prepared(txn_id).await?;

                Ok(PrepareResult::Prepared)
            } else if !any_no.is_empty() {
                state.phase = TwoPhaseCommitPhase::Aborting;
                self.stats.prepare_failures.fetch_add(1, Ordering::Relaxed);

                let failed_partitions: Vec<_> = any_no.iter().map(|(p, _)| *p).collect();
                let reason = format!("Participants voted no: {:?}", any_no);

                Ok(PrepareResult::Aborted {
                    reason,
                    failed_partitions,
                })
            } else {
                // Some pending - timeout
                let pending: Vec<_> = votes.iter()
                    .filter_map(|(p, v)| match v {
                        ParticipantVote::Pending => Some(*p),
                        _ => None,
                    })
                    .collect();

                Ok(PrepareResult::Timeout {
                    pending_partitions: pending,
                })
            }
        }
    }

    async fn commit_prepared(&self, txn_id: TransactionId) -> Result<CommitResult, TransactionError> {
        let partitions = {
            let mut txns = self.transactions.write();
            let state = txns.get_mut(&txn_id)
                .ok_or(TransactionError::NotFound(txn_id))?;

            if state.phase != TwoPhaseCommitPhase::Prepared {
                return Err(TransactionError::InvalidState(txn_id, state.info.state));
            }

            state.phase = TwoPhaseCommitPhase::Committing;
            state.commit_deadline = Some(Instant::now() + self.config.commit_timeout);
            state.info.participant_partitions.clone()
        };

        // Log commit decision BEFORE sending to participants
        // This is the point of no return
        self.txn_log.log_commit(txn_id).await?;

        // Send commit to all participants
        self.send_commit_to_participants(txn_id, &partitions).await?;

        // Update state
        let commit_ts = {
            let mut txns = self.transactions.write();
            if let Some(state) = txns.get_mut(&txn_id) {
                state.phase = TwoPhaseCommitPhase::Committed;
                state.info.state = TransactionState::Committed;
            }
            // Generate commit timestamp
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_micros() as u64
        };

        self.stats.transactions_committed.fetch_add(1, Ordering::Relaxed);

        Ok(CommitResult::Committed { commit_timestamp: commit_ts })
    }

    fn coordinator_node(&self, txn_id: TransactionId) -> Option<NodeId> {
        self.transactions.read()
            .get(&txn_id)
            .map(|s| s.coordinator_node.clone())
    }

    fn is_coordinator(&self, txn_id: TransactionId) -> bool {
        self.transactions.read()
            .get(&txn_id)
            .map(|s| s.coordinator_node == self.local_node)
            .unwrap_or(false)
    }
}
```

### Participant Manager Stub

```rust
/// Manages connections to transaction participants
pub struct ParticipantManager {
    partition_map: SharedPartitionMap,
}

impl ParticipantManager {
    pub fn new(partition_map: SharedPartitionMap) -> Self {
        Self { partition_map }
    }

    pub async fn send_prepare(
        &self,
        txn_id: TransactionId,
        partition: PartitionId,
    ) -> Result<ParticipantVote, TransactionError> {
        // TODO: Implement RPC to participant
        // For now, stub returns Yes
        Ok(ParticipantVote::Yes)
    }

    pub async fn send_commit(
        &self,
        txn_id: TransactionId,
        partition: PartitionId,
    ) -> Result<(), TransactionError> {
        // TODO: Implement RPC to participant
        Ok(())
    }

    pub async fn send_abort(
        &self,
        txn_id: TransactionId,
        partition: PartitionId,
    ) -> Result<(), TransactionError> {
        // TODO: Implement RPC to participant
        Ok(())
    }
}
```

### Transaction Log Stub

```rust
/// Durable log for transaction recovery
pub struct TransactionLog {
    // TODO: Implement with WAL
}

impl TransactionLog {
    pub async fn log_begin(&self, txn_id: TransactionId, coordinator: &NodeId) -> Result<(), TransactionError> {
        Ok(())
    }

    pub async fn log_prepare(&self, txn_id: TransactionId, partitions: &[PartitionId]) -> Result<(), TransactionError> {
        Ok(())
    }

    pub async fn log_prepared(&self, txn_id: TransactionId) -> Result<(), TransactionError> {
        Ok(())
    }

    pub async fn log_commit(&self, txn_id: TransactionId) -> Result<(), TransactionError> {
        Ok(())
    }

    pub async fn log_abort(&self, txn_id: TransactionId) -> Result<(), TransactionError> {
        Ok(())
    }
}
```

## Acceptance Criteria
- [ ] `DistributedTransactionCoordinator` implements both traits
- [ ] 2PC prepare phase collects votes from all participants
- [ ] 2PC commit phase sends commit after all YES votes
- [ ] Abort sent to all participants on any NO vote
- [ ] Transaction log stubs for recovery integration
- [ ] Participant manager stub for RPC integration
- [ ] Timeout handling for prepare phase
- [ ] Statistics track all outcomes
- [ ] Presumed abort optimization flag
- [ ] Unit tests for 2PC state machine

## Dependencies
- TICKET-17-001: PartitionMap Structure
- TICKET-17-006: TransactionCoordinator Trait

## Blocked By
- TICKET-17-006

## Notes
- This is a skeleton implementation with stubs for RPC and persistence
- Full implementation requires network layer (future sprint)
- Presumed abort optimization reduces log writes
- Transaction log integration needed for crash recovery
