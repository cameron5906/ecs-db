//! Aggregate types for query aggregations.
//!
//! This module defines types for specifying aggregation operations
//! such as SUM, AVG, COUNT, MIN, MAX, and grouping.

use serde::{Deserialize, Serialize};

use super::query::PropertyPath;

/// Aggregate operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum AggregateOp {
    /// Sum of values.
    Sum,
    /// Average of values.
    Avg,
    /// Count of entities/values.
    Count,
    /// Minimum value.
    Min,
    /// Maximum value.
    Max,
    /// First value in group.
    First,
    /// Last value in group.
    Last,
}

impl std::fmt::Display for AggregateOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AggregateOp::Sum => write!(f, "SUM"),
            AggregateOp::Avg => write!(f, "AVG"),
            AggregateOp::Count => write!(f, "COUNT"),
            AggregateOp::Min => write!(f, "MIN"),
            AggregateOp::Max => write!(f, "MAX"),
            AggregateOp::First => write!(f, "FIRST"),
            AggregateOp::Last => write!(f, "LAST"),
        }
    }
}

/// A selection expression for aggregation queries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Selection {
    /// The aggregate operation to apply.
    pub op: AggregateOp,
    /// Component and property to aggregate.
    pub component: String,
    /// Property path within the component.
    pub property: PropertyPath,
    /// Optional alias for the result column.
    pub alias: Option<String>,
}

impl Selection {
    /// Create a new selection.
    pub fn new(
        op: AggregateOp,
        component: impl Into<String>,
        property: impl Into<PropertyPath>,
    ) -> Self {
        Self {
            op,
            component: component.into(),
            property: property.into(),
            alias: None,
        }
    }

    /// Create a selection with an alias.
    pub fn with_alias(
        op: AggregateOp,
        component: impl Into<String>,
        property: impl Into<PropertyPath>,
        alias: impl Into<String>,
    ) -> Self {
        Self {
            op,
            component: component.into(),
            property: property.into(),
            alias: Some(alias.into()),
        }
    }

    /// Create a COUNT selection (doesn't require property).
    pub fn count(component: impl Into<String>) -> Self {
        Self {
            op: AggregateOp::Count,
            component: component.into(),
            property: PropertyPath::new(vec![]),
            alias: None,
        }
    }

    /// Create a SUM selection.
    pub fn sum(component: impl Into<String>, property: impl Into<PropertyPath>) -> Self {
        Self::new(AggregateOp::Sum, component, property)
    }

    /// Create an AVG selection.
    pub fn avg(component: impl Into<String>, property: impl Into<PropertyPath>) -> Self {
        Self::new(AggregateOp::Avg, component, property)
    }

    /// Create a MIN selection.
    pub fn min(component: impl Into<String>, property: impl Into<PropertyPath>) -> Self {
        Self::new(AggregateOp::Min, component, property)
    }

    /// Create a MAX selection.
    pub fn max(component: impl Into<String>, property: impl Into<PropertyPath>) -> Self {
        Self::new(AggregateOp::Max, component, property)
    }

    /// Get the result column name.
    pub fn result_name(&self) -> String {
        if let Some(alias) = &self.alias {
            alias.clone()
        } else if self.property.is_empty() {
            format!("{}_{}", self.op, self.component).to_lowercase()
        } else {
            format!("{}_{}_{}", self.op, self.component, self.property).to_lowercase()
        }
    }
}

/// A group-by expression.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupByExpr {
    /// Component name.
    pub component: String,
    /// Property path to group by.
    pub property: PropertyPath,
}

impl GroupByExpr {
    /// Create a new group-by expression.
    pub fn new(component: impl Into<String>, property: impl Into<PropertyPath>) -> Self {
        Self {
            component: component.into(),
            property: property.into(),
        }
    }
}

/// Specification for an aggregation query.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AggregateSpec {
    /// Selections (aggregate expressions).
    pub select: Vec<Selection>,
    /// Group-by expressions.
    pub group_by: Vec<GroupByExpr>,
    /// Optional having clause (filter after aggregation).
    pub having: Option<HavingClause>,
    /// Optional ordering of results.
    pub order_by: Vec<OrderByExpr>,
    /// Optional limit on results.
    pub limit: Option<usize>,
}

impl AggregateSpec {
    /// Create a new aggregate specification.
    pub fn new(select: Vec<Selection>) -> Self {
        Self {
            select,
            group_by: Vec::new(),
            having: None,
            order_by: Vec::new(),
            limit: None,
        }
    }

    /// Create with group-by expressions.
    pub fn with_group_by(select: Vec<Selection>, group_by: Vec<GroupByExpr>) -> Self {
        Self {
            select,
            group_by,
            having: None,
            order_by: Vec::new(),
            limit: None,
        }
    }

    /// Add a having clause.
    pub fn having(mut self, having: HavingClause) -> Self {
        self.having = Some(having);
        self
    }

    /// Add ordering.
    pub fn order_by(mut self, order_by: Vec<OrderByExpr>) -> Self {
        self.order_by = order_by;
        self
    }

    /// Set a limit.
    pub fn limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }
}


/// Having clause for filtering aggregated results.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HavingClause {
    /// The condition to apply.
    pub condition: HavingCondition,
}

/// A condition in a HAVING clause.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum HavingCondition {
    /// Compare aggregate result to a value.
    Compare {
        /// The alias of the aggregate selection.
        alias: String,
        /// Comparison operator.
        op: CompareOp,
        /// Value to compare against.
        value: serde_json::Value,
    },
    /// Logical AND of conditions.
    And(Vec<HavingCondition>),
    /// Logical OR of conditions.
    Or(Vec<HavingCondition>),
}

/// Comparison operators for HAVING clauses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompareOp {
    /// Equal.
    Eq,
    /// Not equal.
    Ne,
    /// Greater than.
    Gt,
    /// Greater than or equal.
    Gte,
    /// Less than.
    Lt,
    /// Less than or equal.
    Lte,
}

impl std::fmt::Display for CompareOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CompareOp::Eq => write!(f, "="),
            CompareOp::Ne => write!(f, "!="),
            CompareOp::Gt => write!(f, ">"),
            CompareOp::Gte => write!(f, ">="),
            CompareOp::Lt => write!(f, "<"),
            CompareOp::Lte => write!(f, "<="),
        }
    }
}

/// Order-by expression for sorting aggregate results.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrderByExpr {
    /// The alias of the column to order by.
    pub alias: String,
    /// Sort direction.
    pub direction: SortDirection,
}

impl OrderByExpr {
    /// Create an ascending order-by.
    pub fn asc(alias: impl Into<String>) -> Self {
        Self {
            alias: alias.into(),
            direction: SortDirection::Asc,
        }
    }

    /// Create a descending order-by.
    pub fn desc(alias: impl Into<String>) -> Self {
        Self {
            alias: alias.into(),
            direction: SortDirection::Desc,
        }
    }
}

/// Sort direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SortDirection {
    /// Ascending order.
    #[default]
    Asc,
    /// Descending order.
    Desc,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_aggregate_op_display() {
        assert_eq!(format!("{}", AggregateOp::Sum), "SUM");
        assert_eq!(format!("{}", AggregateOp::Avg), "AVG");
        assert_eq!(format!("{}", AggregateOp::Count), "COUNT");
        assert_eq!(format!("{}", AggregateOp::Min), "MIN");
        assert_eq!(format!("{}", AggregateOp::Max), "MAX");
    }

    #[test]
    fn test_selection_new() {
        let sel = Selection::new(AggregateOp::Sum, "Health", "current");
        assert_eq!(sel.op, AggregateOp::Sum);
        assert_eq!(sel.component, "Health");
        assert_eq!(sel.property.to_dotted(), "current");
        assert!(sel.alias.is_none());
    }

    #[test]
    fn test_selection_with_alias() {
        let sel = Selection::with_alias(AggregateOp::Sum, "Health", "current", "total_health");
        assert_eq!(sel.alias, Some("total_health".to_string()));
        assert_eq!(sel.result_name(), "total_health");
    }

    #[test]
    fn test_selection_count() {
        let sel = Selection::count("Player");
        assert_eq!(sel.op, AggregateOp::Count);
        assert!(sel.property.is_empty());
    }

    #[test]
    fn test_selection_helpers() {
        let sum = Selection::sum("Health", "current");
        assert_eq!(sum.op, AggregateOp::Sum);

        let avg = Selection::avg("Score", "points");
        assert_eq!(avg.op, AggregateOp::Avg);

        let min = Selection::min("Position", "x");
        assert_eq!(min.op, AggregateOp::Min);

        let max = Selection::max("Position", "x");
        assert_eq!(max.op, AggregateOp::Max);
    }

    #[test]
    fn test_selection_result_name() {
        let sel = Selection::new(AggregateOp::Sum, "Health", "current");
        assert_eq!(sel.result_name(), "sum_health_current");

        let count = Selection::count("Player");
        assert_eq!(count.result_name(), "count_player");

        let with_alias = Selection::with_alias(AggregateOp::Sum, "Health", "current", "hp");
        assert_eq!(with_alias.result_name(), "hp");
    }

    #[test]
    fn test_group_by_expr() {
        let expr = GroupByExpr::new("Player", "team");
        assert_eq!(expr.component, "Player");
        assert_eq!(expr.property.to_dotted(), "team");
    }

    #[test]
    fn test_aggregate_spec_new() {
        let spec = AggregateSpec::new(vec![Selection::count("Player")]);
        assert_eq!(spec.select.len(), 1);
        assert!(spec.group_by.is_empty());
        assert!(spec.having.is_none());
        assert!(spec.limit.is_none());
    }

    #[test]
    fn test_aggregate_spec_with_group_by() {
        let spec = AggregateSpec::with_group_by(
            vec![Selection::count("Player")],
            vec![GroupByExpr::new("Player", "team")],
        );
        assert_eq!(spec.select.len(), 1);
        assert_eq!(spec.group_by.len(), 1);
    }

    #[test]
    fn test_aggregate_spec_builder() {
        let spec = AggregateSpec::new(vec![Selection::sum("Score", "points")])
            .order_by(vec![OrderByExpr::desc("sum_score_points")])
            .limit(10);

        assert_eq!(spec.order_by.len(), 1);
        assert_eq!(spec.limit, Some(10));
    }

    #[test]
    fn test_compare_op_display() {
        assert_eq!(format!("{}", CompareOp::Eq), "=");
        assert_eq!(format!("{}", CompareOp::Ne), "!=");
        assert_eq!(format!("{}", CompareOp::Gt), ">");
        assert_eq!(format!("{}", CompareOp::Gte), ">=");
        assert_eq!(format!("{}", CompareOp::Lt), "<");
        assert_eq!(format!("{}", CompareOp::Lte), "<=");
    }

    #[test]
    fn test_order_by_expr() {
        let asc = OrderByExpr::asc("total");
        assert_eq!(asc.alias, "total");
        assert_eq!(asc.direction, SortDirection::Asc);

        let desc = OrderByExpr::desc("count");
        assert_eq!(desc.alias, "count");
        assert_eq!(desc.direction, SortDirection::Desc);
    }

    #[test]
    fn test_serialization_round_trip() {
        let spec = AggregateSpec::with_group_by(
            vec![
                Selection::count("Player"),
                Selection::sum("Score", "points"),
            ],
            vec![GroupByExpr::new("Player", "team")],
        )
        .order_by(vec![OrderByExpr::desc("sum_score_points")])
        .limit(10);

        let json = serde_json::to_string(&spec).unwrap();
        let restored: AggregateSpec = serde_json::from_str(&json).unwrap();
        assert_eq!(spec, restored);
    }
}
