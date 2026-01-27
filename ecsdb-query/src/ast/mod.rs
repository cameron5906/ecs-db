//! Abstract Syntax Tree (AST) types for Nebula.Queries.
//!
//! This module defines the complete AST representation of queries,
//! including all query operators, property predicates, and aggregate types.
//!
//! # Module Structure
//!
//! - [`query`]: Core QueryAst enum and related types
//! - [`predicate`]: Property predicates for filtering
//! - [`aggregate`]: Aggregation operations and specifications
//! - [`temporal`]: SQL-like temporal clause types
//!
//! # Examples
//!
//! ```rust
//! use ecsdb_query::ast::{QueryAst, ComponentPredicate, PropertyPath, PropertyPredicate};
//!
//! // Simple component query
//! let query = QueryAst::component("Position");
//!
//! // Complex query with predicates
//! let predicate = ComponentPredicate::simple("x", PropertyPredicate::GreaterThan(serde_json::json!(0)));
//! let query = QueryAst::component_with_predicates("Position", vec![predicate]);
//!
//! // Logical combinations
//! let combined = QueryAst::and(vec![
//!     QueryAst::component("Position"),
//!     QueryAst::negate(QueryAst::component("Dead")),
//! ]);
//! ```

mod aggregate;
mod predicate;
mod query;
pub mod serialize;
pub mod temporal;

pub use aggregate::{
    AggregateOp, AggregateSpec, CompareOp, GroupByExpr, HavingClause, HavingCondition, OrderByExpr,
    Selection, SortDirection,
};
pub use predicate::{PropertyPredicate, ValueType};
pub use query::{ComponentPredicate, PropertyPath, QueryAst};
pub use temporal::{
    OffsetDirection, TemporalClause, TemporalError, TimeInterval, TimeOffset, TimeUnit, Timestamp,
};

/// Visitor trait for traversing QueryAst trees.
///
/// Implement this trait to perform operations on the AST, such as
/// query optimization, validation, or execution planning.
///
/// # Example
///
/// ```rust,ignore
/// use ecsdb_query::ast::{AstVisitor, QueryAst, ComponentPredicate};
///
/// struct NodeCounter {
///     count: usize,
/// }
///
/// impl AstVisitor for NodeCounter {
///     type Output = usize;
///     type Error = std::convert::Infallible;
///
///     fn visit(&mut self, _node: &QueryAst) -> Result<Self::Output, Self::Error> {
///         self.count += 1;
///         Ok(self.count)
///     }
///
///     // ... implement other methods
/// }
/// ```
pub trait AstVisitor {
    /// The output type produced by visiting a node.
    type Output;
    /// The error type that can occur during visitation.
    type Error;

    /// Visit a generic QueryAst node.
    fn visit(&mut self, node: &QueryAst) -> Result<Self::Output, Self::Error>;

    /// Visit an AND node.
    fn visit_and(&mut self, children: &[QueryAst]) -> Result<Self::Output, Self::Error>;

    /// Visit an OR node.
    fn visit_or(&mut self, children: &[QueryAst]) -> Result<Self::Output, Self::Error>;

    /// Visit a NOT node.
    fn visit_not(&mut self, inner: &QueryAst) -> Result<Self::Output, Self::Error>;

    /// Visit a Component node.
    fn visit_component(
        &mut self,
        name: &str,
        predicates: &[ComponentPredicate],
    ) -> Result<Self::Output, Self::Error>;
}

/// Walk an AST tree with a visitor.
///
/// This function dispatches to the appropriate visitor method based on
/// the AST node type.
pub fn walk_ast<V: AstVisitor>(visitor: &mut V, ast: &QueryAst) -> Result<V::Output, V::Error> {
    match ast {
        QueryAst::And(children) => visitor.visit_and(children),
        QueryAst::Or(children) => visitor.visit_or(children),
        QueryAst::Not(inner) => visitor.visit_not(inner),
        QueryAst::Component { name, predicates } => visitor.visit_component(name, predicates),
        _ => visitor.visit(ast),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_reexports() {
        // Verify all types are accessible
        let _query = QueryAst::all();
        let _pred = PropertyPredicate::eq(json!(1));
        let _path = PropertyPath::single("x");
        let _comp_pred = ComponentPredicate::simple("x", PropertyPredicate::gt(json!(0)));
        let _agg_op = AggregateOp::Sum;
        let _sel = Selection::count("Player");
        let _group = GroupByExpr::new("Player", "team");
        let _spec = AggregateSpec::default();
        let _cmp = CompareOp::Eq;
        let _ord = OrderByExpr::asc("col");
        let _sort = SortDirection::Desc;
        let _vt = ValueType::String;
    }
}
