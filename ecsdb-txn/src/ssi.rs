//! Serializable Snapshot Isolation (SSI) implementation.
//!
//! This module provides types and tracking for SSI conflict detection,
//! including read-write (rw) and write-read (wr) anti-dependency tracking.

use std::collections::{HashMap, HashSet};

use crate::id::TransactionId;

/// Type of conflict edge in SSI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictType {
    /// Read-write conflict: T1 read X, T2 wrote X.
    ReadWrite,
    /// Write-read conflict: T1 wrote X, T2 read X.
    WriteRead,
}

/// A conflict edge between two transactions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConflictEdge {
    /// The "from" transaction (reader or earlier writer).
    pub from: TransactionId,
    /// The "to" transaction (writer or later reader).
    pub to: TransactionId,
    /// The type of conflict.
    pub conflict_type: ConflictType,
}

impl ConflictEdge {
    /// Create a new conflict edge.
    pub fn new(from: TransactionId, to: TransactionId, conflict_type: ConflictType) -> Self {
        Self {
            from,
            to,
            conflict_type,
        }
    }

    /// Create a read-write conflict edge.
    pub fn read_write(reader: TransactionId, writer: TransactionId) -> Self {
        Self::new(reader, writer, ConflictType::ReadWrite)
    }

    /// Create a write-read conflict edge.
    pub fn write_read(writer: TransactionId, reader: TransactionId) -> Self {
        Self::new(writer, reader, ConflictType::WriteRead)
    }
}

/// SSI conflict graph for tracking dependencies.
#[derive(Debug, Default)]
pub struct ConflictGraph {
    /// Outgoing edges for each transaction.
    out_edges: HashMap<TransactionId, Vec<ConflictEdge>>,
    /// Incoming edges for each transaction.
    in_edges: HashMap<TransactionId, Vec<ConflictEdge>>,
}

impl ConflictGraph {
    /// Create a new empty conflict graph.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a conflict edge to the graph.
    pub fn add_edge(&mut self, edge: ConflictEdge) {
        self.out_edges.entry(edge.from).or_default().push(edge);
        self.in_edges.entry(edge.to).or_default().push(edge);
    }

    /// Add a read-write conflict.
    pub fn add_rw_conflict(&mut self, reader: TransactionId, writer: TransactionId) {
        self.add_edge(ConflictEdge::read_write(reader, writer));
    }

    /// Add a write-read conflict.
    pub fn add_wr_conflict(&mut self, writer: TransactionId, reader: TransactionId) {
        self.add_edge(ConflictEdge::write_read(writer, reader));
    }

    /// Get outgoing edges for a transaction.
    pub fn out_edges(&self, txn_id: TransactionId) -> &[ConflictEdge] {
        self.out_edges.get(&txn_id).map_or(&[], |v| v.as_slice())
    }

    /// Get incoming edges for a transaction.
    pub fn in_edges(&self, txn_id: TransactionId) -> &[ConflictEdge] {
        self.in_edges.get(&txn_id).map_or(&[], |v| v.as_slice())
    }

    /// Check if a transaction has any incoming rw-conflict.
    pub fn has_incoming_rw(&self, txn_id: TransactionId) -> bool {
        self.in_edges(txn_id)
            .iter()
            .any(|e| e.conflict_type == ConflictType::ReadWrite)
    }

    /// Check if a transaction has any outgoing rw-conflict.
    pub fn has_outgoing_rw(&self, txn_id: TransactionId) -> bool {
        self.out_edges(txn_id)
            .iter()
            .any(|e| e.conflict_type == ConflictType::ReadWrite)
    }

    /// Remove all edges involving a transaction.
    pub fn remove_transaction(&mut self, txn_id: TransactionId) {
        // Remove outgoing edges
        if let Some(edges) = self.out_edges.remove(&txn_id) {
            for edge in edges {
                if let Some(in_list) = self.in_edges.get_mut(&edge.to) {
                    in_list.retain(|e| e.from != txn_id);
                }
            }
        }

        // Remove incoming edges
        if let Some(edges) = self.in_edges.remove(&txn_id) {
            for edge in edges {
                if let Some(out_list) = self.out_edges.get_mut(&edge.from) {
                    out_list.retain(|e| e.to != txn_id);
                }
            }
        }
    }
}

/// SSI flags for a transaction.
#[derive(Debug, Clone, Copy, Default)]
pub struct SsiFlags {
    /// Transaction has an incoming rw-conflict from a committed transaction.
    pub in_conflict: bool,
    /// Transaction has an outgoing rw-conflict to a committed transaction.
    pub out_conflict: bool,
}

impl SsiFlags {
    /// Create new SSI flags.
    pub fn new() -> Self {
        Self::default()
    }

    /// Check if the transaction is in a dangerous structure.
    ///
    /// A dangerous structure is when a transaction has both incoming
    /// and outgoing rw-conflicts with committed transactions.
    pub fn is_dangerous(&self) -> bool {
        self.in_conflict && self.out_conflict
    }
}

/// SSI state tracker for a transaction.
#[derive(Debug, Default)]
pub struct SsiTracker {
    /// Read set: resources read by this transaction.
    read_set: HashSet<String>,
    /// Write set: resources written by this transaction.
    write_set: HashSet<String>,
    /// SSI flags.
    flags: SsiFlags,
}

impl SsiTracker {
    /// Create a new SSI tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a read operation.
    pub fn record_read(&mut self, resource: &str) {
        self.read_set.insert(resource.to_string());
    }

    /// Record a write operation.
    pub fn record_write(&mut self, resource: &str) {
        self.write_set.insert(resource.to_string());
    }

    /// Get the read set.
    pub fn read_set(&self) -> &HashSet<String> {
        &self.read_set
    }

    /// Get the write set.
    pub fn write_set(&self) -> &HashSet<String> {
        &self.write_set
    }

    /// Get the SSI flags.
    pub fn flags(&self) -> &SsiFlags {
        &self.flags
    }

    /// Get mutable SSI flags.
    pub fn flags_mut(&mut self) -> &mut SsiFlags {
        &mut self.flags
    }

    /// Check if the transaction should be aborted due to dangerous structure.
    pub fn should_abort(&self) -> bool {
        self.flags.is_dangerous()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_conflict_edge_new() {
        let edge = ConflictEdge::new(
            TransactionId::new(1),
            TransactionId::new(2),
            ConflictType::ReadWrite,
        );
        assert_eq!(edge.from, TransactionId::new(1));
        assert_eq!(edge.to, TransactionId::new(2));
        assert_eq!(edge.conflict_type, ConflictType::ReadWrite);
    }

    #[test]
    fn test_conflict_edge_read_write() {
        let edge = ConflictEdge::read_write(TransactionId::new(1), TransactionId::new(2));
        assert_eq!(edge.conflict_type, ConflictType::ReadWrite);
    }

    #[test]
    fn test_conflict_edge_write_read() {
        let edge = ConflictEdge::write_read(TransactionId::new(1), TransactionId::new(2));
        assert_eq!(edge.conflict_type, ConflictType::WriteRead);
    }

    #[test]
    fn test_conflict_graph_new() {
        let graph = ConflictGraph::new();
        assert!(graph.out_edges(TransactionId::new(1)).is_empty());
        assert!(graph.in_edges(TransactionId::new(1)).is_empty());
    }

    #[test]
    fn test_conflict_graph_add_rw_conflict() {
        let mut graph = ConflictGraph::new();
        graph.add_rw_conflict(TransactionId::new(1), TransactionId::new(2));

        assert_eq!(graph.out_edges(TransactionId::new(1)).len(), 1);
        assert_eq!(graph.in_edges(TransactionId::new(2)).len(), 1);
    }

    #[test]
    fn test_conflict_graph_has_incoming_rw() {
        let mut graph = ConflictGraph::new();
        graph.add_rw_conflict(TransactionId::new(1), TransactionId::new(2));

        assert!(!graph.has_incoming_rw(TransactionId::new(1)));
        assert!(graph.has_incoming_rw(TransactionId::new(2)));
    }

    #[test]
    fn test_conflict_graph_has_outgoing_rw() {
        let mut graph = ConflictGraph::new();
        graph.add_rw_conflict(TransactionId::new(1), TransactionId::new(2));

        assert!(graph.has_outgoing_rw(TransactionId::new(1)));
        assert!(!graph.has_outgoing_rw(TransactionId::new(2)));
    }

    #[test]
    fn test_conflict_graph_remove_transaction() {
        let mut graph = ConflictGraph::new();
        graph.add_rw_conflict(TransactionId::new(1), TransactionId::new(2));
        graph.add_wr_conflict(TransactionId::new(2), TransactionId::new(3));

        graph.remove_transaction(TransactionId::new(2));

        assert!(graph.out_edges(TransactionId::new(1)).is_empty());
        assert!(graph.in_edges(TransactionId::new(3)).is_empty());
    }

    #[test]
    fn test_ssi_flags_new() {
        let flags = SsiFlags::new();
        assert!(!flags.in_conflict);
        assert!(!flags.out_conflict);
        assert!(!flags.is_dangerous());
    }

    #[test]
    fn test_ssi_flags_is_dangerous() {
        let mut flags = SsiFlags::new();
        flags.in_conflict = true;
        assert!(!flags.is_dangerous());

        flags.out_conflict = true;
        assert!(flags.is_dangerous());
    }

    #[test]
    fn test_ssi_tracker_new() {
        let tracker = SsiTracker::new();
        assert!(tracker.read_set().is_empty());
        assert!(tracker.write_set().is_empty());
    }

    #[test]
    fn test_ssi_tracker_record_read() {
        let mut tracker = SsiTracker::new();
        tracker.record_read("resource1");

        assert!(tracker.read_set().contains("resource1"));
        assert!(!tracker.write_set().contains("resource1"));
    }

    #[test]
    fn test_ssi_tracker_record_write() {
        let mut tracker = SsiTracker::new();
        tracker.record_write("resource1");

        assert!(!tracker.read_set().contains("resource1"));
        assert!(tracker.write_set().contains("resource1"));
    }

    #[test]
    fn test_ssi_tracker_should_abort() {
        let mut tracker = SsiTracker::new();
        assert!(!tracker.should_abort());

        tracker.flags_mut().in_conflict = true;
        tracker.flags_mut().out_conflict = true;
        assert!(tracker.should_abort());
    }
}
