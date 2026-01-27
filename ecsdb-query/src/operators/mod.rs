//! Query operators for entity filtering and relationship matching.
//!
//! This module provides operators that can be used to filter entities
//! based on their relationships and other criteria.

pub mod relationship;

pub use relationship::{
    AndOperator, ComparisonOp, HasRelationship, HasRelationshipTo, NotOperator, OrOperator,
    PathExists, ReachableFrom, RelationshipCount, RelationshipOperator, RelationshipQueryBuilder,
};
