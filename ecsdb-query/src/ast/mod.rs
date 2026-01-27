//! Abstract Syntax Tree (AST) types for queries.
//!
//! This module defines the complete AST representation of Nebula.Queries,
//! including all query operators and predicates.

use serde::{Deserialize, Serialize};

/// The top-level query AST node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct QueryAst {
    /// Query operations
    pub root: RootScope,
}

/// Root scope operations ($and, $or, $not, etc.)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum RootScope {
    /// Logical AND of conditions
    And(Vec<RootScope>),
    /// Logical OR of conditions
    Or(Vec<RootScope>),
    /// Logical NOT of condition
    Not(Box<RootScope>),
    /// Component scope query
    Component(String, ComponentScope),
}

/// Component scope operations (property access, $match, $filter, etc.)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ComponentScope {
    /// Property predicate
    Property(PropertyPredicate),
    /// Match operation
    Match(PropertyPredicate),
    /// Filter operation
    Filter(PropertyPredicate),
}

/// Property predicates ($eq, $gt, $in, etc.)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum PropertyPredicate {
    /// Equality operator
    Equal(serde_json::Value),
    /// Not equal operator
    NotEqual(serde_json::Value),
    /// Greater than operator
    GreaterThan(serde_json::Value),
    /// Greater than or equal operator
    GreaterThanOrEqual(serde_json::Value),
    /// Less than operator
    LessThan(serde_json::Value),
    /// Less than or equal operator
    LessThanOrEqual(serde_json::Value),
    /// In operator (value in set)
    In(Vec<serde_json::Value>),
    /// Not in operator
    NotIn(Vec<serde_json::Value>),
    /// Case-insensitive like operator
    ILike(String),
}

/// Aggregate operations
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum AggregateOp {
    /// Sum aggregation
    Sum,
    /// Average aggregation
    Avg,
    /// Count aggregation
    Count,
    /// Minimum aggregation
    Min,
    /// Maximum aggregation
    Max,
}
