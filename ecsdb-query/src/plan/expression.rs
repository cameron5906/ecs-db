//! Intermediate representation for expressions in query plans.
//!
//! This module defines `IrExpression`, a normalized form for all expression
//! types that can appear in query predicates, selections, and aggregations.
//!
//! # Overview
//!
//! Expressions are used throughout the query plan to represent:
//! - Filter predicates (e.g., `Position.x > 0`)
//! - Selection expressions (e.g., `Health.current + 10`)
//! - Aggregate calculations (e.g., `SUM(Score.points)`)
//!
//! # Examples
//!
//! ```rust
//! use ecsdb_query::plan::expression::{IrExpression, ComparisonOp};
//!
//! // Simple property comparison
//! let expr = IrExpression::compare(
//!     IrExpression::field("Position", "x"),
//!     ComparisonOp::GreaterThan,
//!     IrExpression::literal(0i64),
//! );
//!
//! // Logical combination
//! let expr = IrExpression::and(vec![
//!     IrExpression::compare(
//!         IrExpression::field("Health", "current"),
//!         ComparisonOp::GreaterThan,
//!         IrExpression::literal(0i64),
//!     ),
//!     IrExpression::compare(
//!         IrExpression::field("Health", "current"),
//!         ComparisonOp::LessThanOrEqual,
//!         IrExpression::literal(100i64),
//!     ),
//! ]);
//! ```

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Intermediate representation for expressions in query plans.
///
/// Provides a normalized form independent of surface syntax. Expressions
/// form a tree structure that can be traversed and transformed.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum IrExpression {
    /// Literal constant value.
    Literal(IrLiteral),

    /// Property access on a component.
    Property(PropertyAccess),

    /// Entity ID reference.
    EntityId,

    /// Binary comparison operation.
    Comparison {
        /// Left operand.
        left: Box<IrExpression>,
        /// Comparison operator.
        op: ComparisonOp,
        /// Right operand.
        right: Box<IrExpression>,
    },

    /// Logical operation (AND, OR, NOT).
    Logical {
        /// Logical operator.
        op: LogicalOp,
        /// Operands (1 for NOT, 2+ for AND/OR).
        operands: Vec<IrExpression>,
    },

    /// Arithmetic operation.
    Arithmetic {
        /// Left operand.
        left: Box<IrExpression>,
        /// Arithmetic operator.
        op: ArithmeticOp,
        /// Right operand.
        right: Box<IrExpression>,
    },

    /// Function call.
    Function {
        /// Function name (e.g., "length", "upper", "lower").
        name: String,
        /// Function arguments.
        args: Vec<IrExpression>,
    },

    /// Aggregate function.
    Aggregate {
        /// Aggregate function type.
        func: AggregateFunc,
        /// Argument expression (None for COUNT(*)).
        arg: Option<Box<IrExpression>>,
        /// Whether to use DISTINCT.
        distinct: bool,
    },

    /// CASE expression.
    Case {
        /// Optional simple CASE operand.
        operand: Option<Box<IrExpression>>,
        /// WHEN/THEN branches.
        branches: Vec<CaseBranch>,
        /// ELSE result.
        else_result: Option<Box<IrExpression>>,
    },

    /// NULL check (IS NULL / IS NOT NULL).
    IsNull {
        /// Expression to check.
        expr: Box<IrExpression>,
        /// True for IS NOT NULL.
        negated: bool,
    },

    /// IN list check.
    InList {
        /// Expression to check.
        expr: Box<IrExpression>,
        /// List of values.
        list: Vec<IrExpression>,
        /// True for NOT IN.
        negated: bool,
    },

    /// BETWEEN range check.
    Between {
        /// Expression to check.
        expr: Box<IrExpression>,
        /// Lower bound (inclusive).
        low: Box<IrExpression>,
        /// Upper bound (inclusive).
        high: Box<IrExpression>,
        /// True for NOT BETWEEN.
        negated: bool,
    },

    /// LIKE pattern match.
    Like {
        /// Expression to match.
        expr: Box<IrExpression>,
        /// Pattern string (% and _ wildcards).
        pattern: String,
        /// Escape character.
        escape: Option<char>,
        /// True for NOT LIKE.
        negated: bool,
        /// True for case-insensitive match (ILIKE).
        case_insensitive: bool,
    },

    /// Subquery expression.
    Subquery {
        /// Kind of subquery.
        kind: SubqueryKind,
        /// The subquery plan.
        plan: Box<super::PlanSet>,
    },

    /// Type cast.
    Cast {
        /// Expression to cast.
        expr: Box<IrExpression>,
        /// Target type.
        target_type: IrType,
    },

    /// Parameter placeholder for prepared statements.
    Parameter {
        /// Parameter index (0-based).
        index: usize,
        /// Optional parameter name.
        name: Option<String>,
    },
}

/// Literal values in expressions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum IrLiteral {
    /// Null value.
    Null,
    /// Boolean value.
    Boolean(bool),
    /// 64-bit integer.
    Integer(i64),
    /// 64-bit float.
    Float(f64),
    /// String value.
    String(String),
    /// Binary data.
    Bytes(Vec<u8>),
    /// UUID value.
    Uuid(Uuid),
    /// Timestamp (Unix milliseconds).
    Timestamp(i64),
    /// Array of literals.
    Array(Vec<IrLiteral>),
    /// Map/object of string keys to literals.
    Map(Vec<(String, IrLiteral)>),
}

/// Property access on a component.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PropertyAccess {
    /// Component name or alias.
    pub component: String,
    /// Property path (supports nested access like ["nested", "field"]).
    pub path: Vec<String>,
}

/// Comparison operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ComparisonOp {
    /// Equal (=).
    Equal,
    /// Not equal (!=, <>).
    NotEqual,
    /// Less than (<).
    LessThan,
    /// Less than or equal (<=).
    LessThanOrEqual,
    /// Greater than (>).
    GreaterThan,
    /// Greater than or equal (>=).
    GreaterThanOrEqual,
}

/// Logical operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LogicalOp {
    /// Logical AND.
    And,
    /// Logical OR.
    Or,
    /// Logical NOT.
    Not,
}

/// Arithmetic operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ArithmeticOp {
    /// Addition (+).
    Add,
    /// Subtraction (-).
    Subtract,
    /// Multiplication (*).
    Multiply,
    /// Division (/).
    Divide,
    /// Modulo (%).
    Modulo,
}

/// Aggregate functions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AggregateFunc {
    /// Count rows/values.
    Count,
    /// Sum of values.
    Sum,
    /// Average of values.
    Avg,
    /// Minimum value.
    Min,
    /// Maximum value.
    Max,
    /// First value in group.
    First,
    /// Last value in group.
    Last,
    /// Collect values into array.
    ArrayAgg,
}

/// CASE branch (WHEN condition THEN result).
#[derive(Debug, Clone, PartialEq)]
pub struct CaseBranch {
    /// Condition expression.
    pub condition: IrExpression,
    /// Result expression.
    pub result: IrExpression,
}

/// Subquery kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SubqueryKind {
    /// EXISTS subquery.
    Exists,
    /// Scalar subquery (returns single value).
    Scalar,
    /// ANY/SOME subquery.
    Any,
    /// ALL subquery.
    All,
}

/// Type references for casts.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum IrType {
    /// Boolean type.
    Boolean,
    /// Integer type.
    Integer,
    /// Float type.
    Float,
    /// String type.
    String,
    /// Binary type.
    Bytes,
    /// UUID type.
    Uuid,
    /// Timestamp type.
    Timestamp,
    /// Array type.
    Array(Box<IrType>),
    /// Map type.
    Map(Box<IrType>, Box<IrType>),
}

impl IrExpression {
    /// Create a literal expression.
    pub fn literal(value: impl Into<IrLiteral>) -> Self {
        IrExpression::Literal(value.into())
    }

    /// Create a null literal.
    pub fn null() -> Self {
        IrExpression::Literal(IrLiteral::Null)
    }

    /// Create a property access expression.
    pub fn property(component: impl Into<String>, path: Vec<String>) -> Self {
        IrExpression::Property(PropertyAccess {
            component: component.into(),
            path,
        })
    }

    /// Create a simple property access (single field).
    pub fn field(component: impl Into<String>, field: impl Into<String>) -> Self {
        IrExpression::Property(PropertyAccess {
            component: component.into(),
            path: vec![field.into()],
        })
    }

    /// Create a comparison expression.
    pub fn compare(left: IrExpression, op: ComparisonOp, right: IrExpression) -> Self {
        IrExpression::Comparison {
            left: Box::new(left),
            op,
            right: Box::new(right),
        }
    }

    /// Create an equality comparison.
    pub fn eq(left: IrExpression, right: IrExpression) -> Self {
        Self::compare(left, ComparisonOp::Equal, right)
    }

    /// Create a not-equal comparison.
    pub fn neq(left: IrExpression, right: IrExpression) -> Self {
        Self::compare(left, ComparisonOp::NotEqual, right)
    }

    /// Create a less-than comparison.
    pub fn lt(left: IrExpression, right: IrExpression) -> Self {
        Self::compare(left, ComparisonOp::LessThan, right)
    }

    /// Create a less-than-or-equal comparison.
    pub fn lte(left: IrExpression, right: IrExpression) -> Self {
        Self::compare(left, ComparisonOp::LessThanOrEqual, right)
    }

    /// Create a greater-than comparison.
    pub fn gt(left: IrExpression, right: IrExpression) -> Self {
        Self::compare(left, ComparisonOp::GreaterThan, right)
    }

    /// Create a greater-than-or-equal comparison.
    pub fn gte(left: IrExpression, right: IrExpression) -> Self {
        Self::compare(left, ComparisonOp::GreaterThanOrEqual, right)
    }

    /// Create a logical AND.
    pub fn and(operands: Vec<IrExpression>) -> Self {
        IrExpression::Logical {
            op: LogicalOp::And,
            operands,
        }
    }

    /// Create a logical OR.
    pub fn or(operands: Vec<IrExpression>) -> Self {
        IrExpression::Logical {
            op: LogicalOp::Or,
            operands,
        }
    }

    /// Create a logical NOT.
    pub fn logical_not(expr: IrExpression) -> Self {
        IrExpression::Logical {
            op: LogicalOp::Not,
            operands: vec![expr],
        }
    }

    /// Create an arithmetic expression.
    pub fn arithmetic(left: IrExpression, op: ArithmeticOp, right: IrExpression) -> Self {
        IrExpression::Arithmetic {
            left: Box::new(left),
            op,
            right: Box::new(right),
        }
    }

    /// Create an addition expression.
    pub fn add_expr(left: IrExpression, right: IrExpression) -> Self {
        Self::arithmetic(left, ArithmeticOp::Add, right)
    }

    /// Create a subtraction expression.
    pub fn sub_expr(left: IrExpression, right: IrExpression) -> Self {
        Self::arithmetic(left, ArithmeticOp::Subtract, right)
    }

    /// Create a multiplication expression.
    pub fn mul_expr(left: IrExpression, right: IrExpression) -> Self {
        Self::arithmetic(left, ArithmeticOp::Multiply, right)
    }

    /// Create a division expression.
    pub fn div_expr(left: IrExpression, right: IrExpression) -> Self {
        Self::arithmetic(left, ArithmeticOp::Divide, right)
    }

    /// Create a function call.
    pub fn function(name: impl Into<String>, args: Vec<IrExpression>) -> Self {
        IrExpression::Function {
            name: name.into(),
            args,
        }
    }

    /// Create an aggregate expression.
    pub fn aggregate(func: AggregateFunc, arg: Option<IrExpression>) -> Self {
        IrExpression::Aggregate {
            func,
            arg: arg.map(Box::new),
            distinct: false,
        }
    }

    /// Create a distinct aggregate expression.
    pub fn aggregate_distinct(func: AggregateFunc, arg: Option<IrExpression>) -> Self {
        IrExpression::Aggregate {
            func,
            arg: arg.map(Box::new),
            distinct: true,
        }
    }

    /// Create a COUNT(*) expression.
    pub fn count_all() -> Self {
        Self::aggregate(AggregateFunc::Count, None)
    }

    /// Create a COUNT(expr) expression.
    pub fn count(expr: IrExpression) -> Self {
        Self::aggregate(AggregateFunc::Count, Some(expr))
    }

    /// Create a SUM(expr) expression.
    pub fn sum(expr: IrExpression) -> Self {
        Self::aggregate(AggregateFunc::Sum, Some(expr))
    }

    /// Create an AVG(expr) expression.
    pub fn avg(expr: IrExpression) -> Self {
        Self::aggregate(AggregateFunc::Avg, Some(expr))
    }

    /// Create a MIN(expr) expression.
    pub fn min(expr: IrExpression) -> Self {
        Self::aggregate(AggregateFunc::Min, Some(expr))
    }

    /// Create a MAX(expr) expression.
    pub fn max(expr: IrExpression) -> Self {
        Self::aggregate(AggregateFunc::Max, Some(expr))
    }

    /// Create an IS NULL expression.
    pub fn is_null(expr: IrExpression) -> Self {
        IrExpression::IsNull {
            expr: Box::new(expr),
            negated: false,
        }
    }

    /// Create an IS NOT NULL expression.
    pub fn is_not_null(expr: IrExpression) -> Self {
        IrExpression::IsNull {
            expr: Box::new(expr),
            negated: true,
        }
    }

    /// Create an IN list expression.
    pub fn in_list(expr: IrExpression, list: Vec<IrExpression>) -> Self {
        IrExpression::InList {
            expr: Box::new(expr),
            list,
            negated: false,
        }
    }

    /// Create a NOT IN list expression.
    pub fn not_in_list(expr: IrExpression, list: Vec<IrExpression>) -> Self {
        IrExpression::InList {
            expr: Box::new(expr),
            list,
            negated: true,
        }
    }

    /// Create a BETWEEN expression.
    pub fn between(expr: IrExpression, low: IrExpression, high: IrExpression) -> Self {
        IrExpression::Between {
            expr: Box::new(expr),
            low: Box::new(low),
            high: Box::new(high),
            negated: false,
        }
    }

    /// Create a NOT BETWEEN expression.
    pub fn not_between(expr: IrExpression, low: IrExpression, high: IrExpression) -> Self {
        IrExpression::Between {
            expr: Box::new(expr),
            low: Box::new(low),
            high: Box::new(high),
            negated: true,
        }
    }

    /// Create a LIKE expression.
    pub fn like(expr: IrExpression, pattern: impl Into<String>) -> Self {
        IrExpression::Like {
            expr: Box::new(expr),
            pattern: pattern.into(),
            escape: None,
            negated: false,
            case_insensitive: false,
        }
    }

    /// Create an ILIKE expression (case-insensitive).
    pub fn ilike(expr: IrExpression, pattern: impl Into<String>) -> Self {
        IrExpression::Like {
            expr: Box::new(expr),
            pattern: pattern.into(),
            escape: None,
            negated: false,
            case_insensitive: true,
        }
    }

    /// Create a type cast expression.
    pub fn cast(expr: IrExpression, target_type: IrType) -> Self {
        IrExpression::Cast {
            expr: Box::new(expr),
            target_type,
        }
    }

    /// Create a parameter placeholder.
    pub fn parameter(index: usize) -> Self {
        IrExpression::Parameter { index, name: None }
    }

    /// Create a named parameter placeholder.
    pub fn named_parameter(index: usize, name: impl Into<String>) -> Self {
        IrExpression::Parameter {
            index,
            name: Some(name.into()),
        }
    }

    /// Check if expression is a constant (evaluates to same value always).
    pub fn is_constant(&self) -> bool {
        match self {
            IrExpression::Literal(_) => true,
            IrExpression::Arithmetic { left, right, .. } => {
                left.is_constant() && right.is_constant()
            }
            IrExpression::Function { args, .. } => args.iter().all(|a| a.is_constant()),
            IrExpression::Case {
                operand,
                branches,
                else_result,
            } => {
                operand.as_ref().map_or(true, |o| o.is_constant())
                    && branches
                        .iter()
                        .all(|b| b.condition.is_constant() && b.result.is_constant())
                    && else_result.as_ref().map_or(true, |e| e.is_constant())
            }
            IrExpression::Cast { expr, .. } => expr.is_constant(),
            _ => false,
        }
    }

    /// Check if expression contains an aggregate function.
    pub fn contains_aggregate(&self) -> bool {
        match self {
            IrExpression::Aggregate { .. } => true,
            IrExpression::Comparison { left, right, .. } => {
                left.contains_aggregate() || right.contains_aggregate()
            }
            IrExpression::Logical { operands, .. } => {
                operands.iter().any(|o| o.contains_aggregate())
            }
            IrExpression::Arithmetic { left, right, .. } => {
                left.contains_aggregate() || right.contains_aggregate()
            }
            IrExpression::Function { args, .. } => args.iter().any(|a| a.contains_aggregate()),
            IrExpression::Case {
                operand,
                branches,
                else_result,
            } => {
                operand.as_ref().is_some_and(|o| o.contains_aggregate())
                    || branches.iter().any(|b| {
                        b.condition.contains_aggregate() || b.result.contains_aggregate()
                    })
                    || else_result
                        .as_ref()
                        .is_some_and(|e| e.contains_aggregate())
            }
            IrExpression::IsNull { expr, .. } | IrExpression::Cast { expr, .. } => {
                expr.contains_aggregate()
            }
            IrExpression::InList { expr, list, .. } => {
                expr.contains_aggregate() || list.iter().any(|i| i.contains_aggregate())
            }
            IrExpression::Between {
                expr, low, high, ..
            } => expr.contains_aggregate() || low.contains_aggregate() || high.contains_aggregate(),
            IrExpression::Like { expr, .. } => expr.contains_aggregate(),
            IrExpression::Subquery { .. } => false,
            _ => false,
        }
    }

    /// Get all property references in this expression.
    pub fn property_refs(&self) -> Vec<&PropertyAccess> {
        let mut refs = Vec::new();
        self.collect_property_refs(&mut refs);
        refs
    }

    fn collect_property_refs<'a>(&'a self, refs: &mut Vec<&'a PropertyAccess>) {
        match self {
            IrExpression::Property(prop) => refs.push(prop),
            IrExpression::Comparison { left, right, .. } => {
                left.collect_property_refs(refs);
                right.collect_property_refs(refs);
            }
            IrExpression::Logical { operands, .. } => {
                for op in operands {
                    op.collect_property_refs(refs);
                }
            }
            IrExpression::Arithmetic { left, right, .. } => {
                left.collect_property_refs(refs);
                right.collect_property_refs(refs);
            }
            IrExpression::Function { args, .. } => {
                for arg in args {
                    arg.collect_property_refs(refs);
                }
            }
            IrExpression::Aggregate { arg: Some(arg), .. } => {
                arg.collect_property_refs(refs);
            }
            IrExpression::Aggregate { arg: None, .. } => {}
            IrExpression::Case {
                operand,
                branches,
                else_result,
            } => {
                if let Some(op) = operand {
                    op.collect_property_refs(refs);
                }
                for branch in branches {
                    branch.condition.collect_property_refs(refs);
                    branch.result.collect_property_refs(refs);
                }
                if let Some(e) = else_result {
                    e.collect_property_refs(refs);
                }
            }
            IrExpression::IsNull { expr, .. } | IrExpression::Cast { expr, .. } => {
                expr.collect_property_refs(refs);
            }
            IrExpression::InList { expr, list, .. } => {
                expr.collect_property_refs(refs);
                for item in list {
                    item.collect_property_refs(refs);
                }
            }
            IrExpression::Between {
                expr, low, high, ..
            } => {
                expr.collect_property_refs(refs);
                low.collect_property_refs(refs);
                high.collect_property_refs(refs);
            }
            IrExpression::Like { expr, .. } => {
                expr.collect_property_refs(refs);
            }
            _ => {}
        }
    }

    /// Get all component names referenced in this expression.
    pub fn referenced_components(&self) -> Vec<&str> {
        self.property_refs()
            .into_iter()
            .map(|p| p.component.as_str())
            .collect()
    }

    /// Check if expression references a specific component.
    pub fn references_component(&self, component: &str) -> bool {
        self.property_refs()
            .iter()
            .any(|p| p.component == component)
    }
}

impl PropertyAccess {
    /// Create a new property access.
    pub fn new(component: impl Into<String>, path: Vec<String>) -> Self {
        Self {
            component: component.into(),
            path,
        }
    }

    /// Create a property access for a single field.
    pub fn single(component: impl Into<String>, field: impl Into<String>) -> Self {
        Self {
            component: component.into(),
            path: vec![field.into()],
        }
    }

    /// Get the full path as a string (Component.field.nested).
    pub fn full_path(&self) -> String {
        if self.path.is_empty() {
            self.component.clone()
        } else {
            format!("{}.{}", self.component, self.path.join("."))
        }
    }

    /// Check if this is a simple (non-nested) access.
    pub fn is_simple(&self) -> bool {
        self.path.len() == 1
    }
}

impl ComparisonOp {
    /// Get the inverse operator (e.g., < becomes >=).
    pub fn inverse(self) -> Self {
        match self {
            ComparisonOp::Equal => ComparisonOp::NotEqual,
            ComparisonOp::NotEqual => ComparisonOp::Equal,
            ComparisonOp::LessThan => ComparisonOp::GreaterThanOrEqual,
            ComparisonOp::LessThanOrEqual => ComparisonOp::GreaterThan,
            ComparisonOp::GreaterThan => ComparisonOp::LessThanOrEqual,
            ComparisonOp::GreaterThanOrEqual => ComparisonOp::LessThan,
        }
    }

    /// Get the flipped operator (swap operands, e.g., < becomes >).
    pub fn flip(self) -> Self {
        match self {
            ComparisonOp::LessThan => ComparisonOp::GreaterThan,
            ComparisonOp::LessThanOrEqual => ComparisonOp::GreaterThanOrEqual,
            ComparisonOp::GreaterThan => ComparisonOp::LessThan,
            ComparisonOp::GreaterThanOrEqual => ComparisonOp::LessThanOrEqual,
            other => other,
        }
    }

    /// Check if this is an equality operator.
    pub fn is_equality(&self) -> bool {
        matches!(self, ComparisonOp::Equal | ComparisonOp::NotEqual)
    }

    /// Check if this is a range operator.
    pub fn is_range(&self) -> bool {
        matches!(
            self,
            ComparisonOp::LessThan
                | ComparisonOp::LessThanOrEqual
                | ComparisonOp::GreaterThan
                | ComparisonOp::GreaterThanOrEqual
        )
    }
}

impl std::fmt::Display for ComparisonOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ComparisonOp::Equal => write!(f, "="),
            ComparisonOp::NotEqual => write!(f, "!="),
            ComparisonOp::LessThan => write!(f, "<"),
            ComparisonOp::LessThanOrEqual => write!(f, "<="),
            ComparisonOp::GreaterThan => write!(f, ">"),
            ComparisonOp::GreaterThanOrEqual => write!(f, ">="),
        }
    }
}

impl std::fmt::Display for LogicalOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LogicalOp::And => write!(f, "AND"),
            LogicalOp::Or => write!(f, "OR"),
            LogicalOp::Not => write!(f, "NOT"),
        }
    }
}

impl std::fmt::Display for ArithmeticOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ArithmeticOp::Add => write!(f, "+"),
            ArithmeticOp::Subtract => write!(f, "-"),
            ArithmeticOp::Multiply => write!(f, "*"),
            ArithmeticOp::Divide => write!(f, "/"),
            ArithmeticOp::Modulo => write!(f, "%"),
        }
    }
}

impl std::fmt::Display for AggregateFunc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AggregateFunc::Count => write!(f, "COUNT"),
            AggregateFunc::Sum => write!(f, "SUM"),
            AggregateFunc::Avg => write!(f, "AVG"),
            AggregateFunc::Min => write!(f, "MIN"),
            AggregateFunc::Max => write!(f, "MAX"),
            AggregateFunc::First => write!(f, "FIRST"),
            AggregateFunc::Last => write!(f, "LAST"),
            AggregateFunc::ArrayAgg => write!(f, "ARRAY_AGG"),
        }
    }
}

impl CaseBranch {
    /// Create a new CASE branch.
    pub fn new(condition: IrExpression, result: IrExpression) -> Self {
        Self { condition, result }
    }
}

// Conversion implementations for literals
impl From<bool> for IrLiteral {
    fn from(v: bool) -> Self {
        IrLiteral::Boolean(v)
    }
}

impl From<i64> for IrLiteral {
    fn from(v: i64) -> Self {
        IrLiteral::Integer(v)
    }
}

impl From<i32> for IrLiteral {
    fn from(v: i32) -> Self {
        IrLiteral::Integer(v as i64)
    }
}

impl From<f64> for IrLiteral {
    fn from(v: f64) -> Self {
        IrLiteral::Float(v)
    }
}

impl From<f32> for IrLiteral {
    fn from(v: f32) -> Self {
        IrLiteral::Float(v as f64)
    }
}

impl From<String> for IrLiteral {
    fn from(v: String) -> Self {
        IrLiteral::String(v)
    }
}

impl From<&str> for IrLiteral {
    fn from(v: &str) -> Self {
        IrLiteral::String(v.to_string())
    }
}

impl From<Uuid> for IrLiteral {
    fn from(v: Uuid) -> Self {
        IrLiteral::Uuid(v)
    }
}

impl From<Vec<u8>> for IrLiteral {
    fn from(v: Vec<u8>) -> Self {
        IrLiteral::Bytes(v)
    }
}

/// Visitor trait for traversing expressions.
pub trait ExpressionVisitor {
    /// Output type produced by visiting.
    type Output;
    /// Error type that can occur.
    type Error;

    /// Visit an expression node.
    fn visit(&mut self, expr: &IrExpression) -> Result<Self::Output, Self::Error>;
}

/// Walk an expression tree with a visitor.
pub fn walk_expression<V: ExpressionVisitor>(
    visitor: &mut V,
    expr: &IrExpression,
) -> Result<V::Output, V::Error> {
    visitor.visit(expr)
}

/// Fold an expression tree, transforming bottom-up.
///
/// The function `f` is called on each node after its children have been folded.
pub fn fold_expression<F, E>(expr: IrExpression, f: &mut F) -> Result<IrExpression, E>
where
    F: FnMut(IrExpression) -> Result<IrExpression, E>,
{
    let folded = match expr {
        IrExpression::Comparison { left, op, right } => IrExpression::Comparison {
            left: Box::new(fold_expression(*left, f)?),
            op,
            right: Box::new(fold_expression(*right, f)?),
        },
        IrExpression::Logical { op, operands } => {
            let folded_operands: Result<Vec<_>, _> =
                operands.into_iter().map(|o| fold_expression(o, f)).collect();
            IrExpression::Logical {
                op,
                operands: folded_operands?,
            }
        }
        IrExpression::Arithmetic { left, op, right } => IrExpression::Arithmetic {
            left: Box::new(fold_expression(*left, f)?),
            op,
            right: Box::new(fold_expression(*right, f)?),
        },
        IrExpression::Function { name, args } => {
            let folded_args: Result<Vec<_>, _> =
                args.into_iter().map(|a| fold_expression(a, f)).collect();
            IrExpression::Function {
                name,
                args: folded_args?,
            }
        }
        IrExpression::Aggregate {
            func,
            arg,
            distinct,
        } => IrExpression::Aggregate {
            func,
            arg: match arg {
                Some(a) => Some(Box::new(fold_expression(*a, f)?)),
                None => None,
            },
            distinct,
        },
        IrExpression::Cast { expr, target_type } => IrExpression::Cast {
            expr: Box::new(fold_expression(*expr, f)?),
            target_type,
        },
        IrExpression::IsNull { expr, negated } => IrExpression::IsNull {
            expr: Box::new(fold_expression(*expr, f)?),
            negated,
        },
        IrExpression::InList {
            expr,
            list,
            negated,
        } => {
            let folded_list: Result<Vec<_>, _> =
                list.into_iter().map(|i| fold_expression(i, f)).collect();
            IrExpression::InList {
                expr: Box::new(fold_expression(*expr, f)?),
                list: folded_list?,
                negated,
            }
        }
        IrExpression::Between {
            expr,
            low,
            high,
            negated,
        } => IrExpression::Between {
            expr: Box::new(fold_expression(*expr, f)?),
            low: Box::new(fold_expression(*low, f)?),
            high: Box::new(fold_expression(*high, f)?),
            negated,
        },
        IrExpression::Like {
            expr,
            pattern,
            escape,
            negated,
            case_insensitive,
        } => IrExpression::Like {
            expr: Box::new(fold_expression(*expr, f)?),
            pattern,
            escape,
            negated,
            case_insensitive,
        },
        IrExpression::Case {
            operand,
            branches,
            else_result,
        } => {
            let folded_operand = match operand {
                Some(o) => Some(Box::new(fold_expression(*o, f)?)),
                None => None,
            };
            let folded_branches: Result<Vec<_>, _> = branches
                .into_iter()
                .map(|b| {
                    Ok(CaseBranch {
                        condition: fold_expression(b.condition, f)?,
                        result: fold_expression(b.result, f)?,
                    })
                })
                .collect();
            let folded_else = match else_result {
                Some(e) => Some(Box::new(fold_expression(*e, f)?)),
                None => None,
            };
            IrExpression::Case {
                operand: folded_operand,
                branches: folded_branches?,
                else_result: folded_else,
            }
        }
        other => other,
    };
    f(folded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_literal_construction() {
        let expr = IrExpression::literal(42i64);
        assert!(expr.is_constant());

        let expr = IrExpression::literal("hello");
        assert!(expr.is_constant());

        let expr = IrExpression::literal(true);
        assert!(expr.is_constant());

        let expr = IrExpression::literal(3.14f64);
        assert!(expr.is_constant());
    }

    #[test]
    fn test_null_literal() {
        let expr = IrExpression::null();
        assert!(expr.is_constant());
        assert!(matches!(expr, IrExpression::Literal(IrLiteral::Null)));
    }

    #[test]
    fn test_property_access() {
        let expr = IrExpression::field("Position", "x");
        assert!(!expr.is_constant());

        let refs = expr.property_refs();
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].component, "Position");
        assert_eq!(refs[0].path, vec!["x"]);
    }

    #[test]
    fn test_nested_property_access() {
        let expr = IrExpression::property("Inventory", vec!["items".into(), "0".into(), "name".into()]);

        let refs = expr.property_refs();
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].full_path(), "Inventory.items.0.name");
    }

    #[test]
    fn test_comparison_construction() {
        let expr = IrExpression::eq(
            IrExpression::field("Health", "current"),
            IrExpression::literal(100i64),
        );

        let refs = expr.property_refs();
        assert_eq!(refs.len(), 1);
        assert!(!expr.is_constant());
    }

    #[test]
    fn test_comparison_helpers() {
        let field = IrExpression::field("Score", "points");
        let value = IrExpression::literal(50i64);

        let _ = IrExpression::lt(field.clone(), value.clone());
        let _ = IrExpression::lte(field.clone(), value.clone());
        let _ = IrExpression::gt(field.clone(), value.clone());
        let _ = IrExpression::gte(field.clone(), value.clone());
        let _ = IrExpression::neq(field, value);
    }

    #[test]
    fn test_logical_expressions() {
        let expr = IrExpression::and(vec![
            IrExpression::compare(
                IrExpression::field("Position", "x"),
                ComparisonOp::GreaterThan,
                IrExpression::literal(0i64),
            ),
            IrExpression::compare(
                IrExpression::field("Position", "y"),
                ComparisonOp::LessThan,
                IrExpression::literal(100i64),
            ),
        ]);

        let refs = expr.property_refs();
        assert_eq!(refs.len(), 2);
        assert!(!expr.is_constant());
    }

    #[test]
    fn test_logical_not() {
        let expr = IrExpression::logical_not(IrExpression::field("Dead", "value"));

        match expr {
            IrExpression::Logical { op, operands } => {
                assert_eq!(op, LogicalOp::Not);
                assert_eq!(operands.len(), 1);
            }
            _ => panic!("Expected Logical"),
        }
    }

    #[test]
    fn test_arithmetic_expressions() {
        let expr = IrExpression::add_expr(
            IrExpression::field("Health", "current"),
            IrExpression::literal(10i64),
        );

        let refs = expr.property_refs();
        assert_eq!(refs.len(), 1);
    }

    #[test]
    fn test_constant_arithmetic() {
        let expr = IrExpression::add_expr(
            IrExpression::literal(10i64),
            IrExpression::literal(20i64),
        );

        assert!(expr.is_constant());
    }

    #[test]
    fn test_aggregate_detection() {
        let expr = IrExpression::aggregate(AggregateFunc::Count, None);
        assert!(expr.contains_aggregate());

        let expr = IrExpression::field("Position", "x");
        assert!(!expr.contains_aggregate());

        let expr = IrExpression::sum(IrExpression::field("Score", "points"));
        assert!(expr.contains_aggregate());
    }

    #[test]
    fn test_aggregate_in_comparison() {
        let expr = IrExpression::gt(
            IrExpression::count_all(),
            IrExpression::literal(10i64),
        );

        assert!(expr.contains_aggregate());
    }

    #[test]
    fn test_comparison_op_inverse() {
        assert_eq!(ComparisonOp::Equal.inverse(), ComparisonOp::NotEqual);
        assert_eq!(ComparisonOp::NotEqual.inverse(), ComparisonOp::Equal);
        assert_eq!(ComparisonOp::LessThan.inverse(), ComparisonOp::GreaterThanOrEqual);
        assert_eq!(ComparisonOp::LessThanOrEqual.inverse(), ComparisonOp::GreaterThan);
        assert_eq!(ComparisonOp::GreaterThan.inverse(), ComparisonOp::LessThanOrEqual);
        assert_eq!(ComparisonOp::GreaterThanOrEqual.inverse(), ComparisonOp::LessThan);
    }

    #[test]
    fn test_comparison_op_flip() {
        assert_eq!(ComparisonOp::LessThan.flip(), ComparisonOp::GreaterThan);
        assert_eq!(ComparisonOp::GreaterThan.flip(), ComparisonOp::LessThan);
        assert_eq!(ComparisonOp::Equal.flip(), ComparisonOp::Equal);
    }

    #[test]
    fn test_comparison_op_properties() {
        assert!(ComparisonOp::Equal.is_equality());
        assert!(ComparisonOp::NotEqual.is_equality());
        assert!(!ComparisonOp::LessThan.is_equality());

        assert!(ComparisonOp::LessThan.is_range());
        assert!(!ComparisonOp::Equal.is_range());
    }

    #[test]
    fn test_property_full_path() {
        let prop = PropertyAccess::new("Position", vec!["nested".into(), "x".into()]);
        assert_eq!(prop.full_path(), "Position.nested.x");

        let prop = PropertyAccess::single("Position", "x");
        assert_eq!(prop.full_path(), "Position.x");
        assert!(prop.is_simple());
    }

    #[test]
    fn test_is_null_expression() {
        let expr = IrExpression::is_null(IrExpression::field("Optional", "value"));
        match expr {
            IrExpression::IsNull { negated, .. } => {
                assert!(!negated);
            }
            _ => panic!("Expected IsNull"),
        }

        let expr = IrExpression::is_not_null(IrExpression::field("Optional", "value"));
        match expr {
            IrExpression::IsNull { negated, .. } => {
                assert!(negated);
            }
            _ => panic!("Expected IsNull"),
        }
    }

    #[test]
    fn test_in_list_expression() {
        let expr = IrExpression::in_list(
            IrExpression::field("Status", "state"),
            vec![
                IrExpression::literal("active"),
                IrExpression::literal("pending"),
            ],
        );

        match expr {
            IrExpression::InList { list, negated, .. } => {
                assert_eq!(list.len(), 2);
                assert!(!negated);
            }
            _ => panic!("Expected InList"),
        }
    }

    #[test]
    fn test_between_expression() {
        let expr = IrExpression::between(
            IrExpression::field("Score", "points"),
            IrExpression::literal(0i64),
            IrExpression::literal(100i64),
        );

        match expr {
            IrExpression::Between { negated, .. } => {
                assert!(!negated);
            }
            _ => panic!("Expected Between"),
        }

        let refs = expr.property_refs();
        assert_eq!(refs.len(), 1);
    }

    #[test]
    fn test_like_expression() {
        let expr = IrExpression::like(IrExpression::field("Name", "first"), "John%");

        match expr {
            IrExpression::Like {
                pattern,
                case_insensitive,
                ..
            } => {
                assert_eq!(pattern, "John%");
                assert!(!case_insensitive);
            }
            _ => panic!("Expected Like"),
        }
    }

    #[test]
    fn test_ilike_expression() {
        let expr = IrExpression::ilike(IrExpression::field("Name", "first"), "john%");

        match expr {
            IrExpression::Like {
                case_insensitive, ..
            } => {
                assert!(case_insensitive);
            }
            _ => panic!("Expected Like"),
        }
    }

    #[test]
    fn test_cast_expression() {
        let expr = IrExpression::cast(
            IrExpression::field("Value", "str"),
            IrType::Integer,
        );

        match expr {
            IrExpression::Cast { target_type, .. } => {
                assert_eq!(target_type, IrType::Integer);
            }
            _ => panic!("Expected Cast"),
        }
    }

    #[test]
    fn test_parameter_expression() {
        let expr = IrExpression::parameter(0);
        match expr {
            IrExpression::Parameter { index, name } => {
                assert_eq!(index, 0);
                assert!(name.is_none());
            }
            _ => panic!("Expected Parameter"),
        }

        let expr = IrExpression::named_parameter(1, "user_id");
        match expr {
            IrExpression::Parameter { index, name } => {
                assert_eq!(index, 1);
                assert_eq!(name, Some("user_id".to_string()));
            }
            _ => panic!("Expected Parameter"),
        }
    }

    #[test]
    fn test_function_call() {
        let expr = IrExpression::function(
            "length",
            vec![IrExpression::field("Name", "first")],
        );

        match expr {
            IrExpression::Function { name, args } => {
                assert_eq!(name, "length");
                assert_eq!(args.len(), 1);
            }
            _ => panic!("Expected Function"),
        }
    }

    #[test]
    fn test_aggregate_distinct() {
        let expr = IrExpression::aggregate_distinct(
            AggregateFunc::Count,
            Some(IrExpression::field("Player", "team")),
        );

        match expr {
            IrExpression::Aggregate { distinct, .. } => {
                assert!(distinct);
            }
            _ => panic!("Expected Aggregate"),
        }
    }

    #[test]
    fn test_referenced_components() {
        let expr = IrExpression::and(vec![
            IrExpression::gt(
                IrExpression::field("Position", "x"),
                IrExpression::literal(0i64),
            ),
            IrExpression::lt(
                IrExpression::field("Health", "current"),
                IrExpression::literal(100i64),
            ),
        ]);

        let components = expr.referenced_components();
        assert!(components.contains(&"Position"));
        assert!(components.contains(&"Health"));
    }

    #[test]
    fn test_references_component() {
        let expr = IrExpression::field("Position", "x");

        assert!(expr.references_component("Position"));
        assert!(!expr.references_component("Velocity"));
    }

    #[test]
    fn test_operator_display() {
        assert_eq!(format!("{}", ComparisonOp::Equal), "=");
        assert_eq!(format!("{}", ComparisonOp::NotEqual), "!=");
        assert_eq!(format!("{}", ComparisonOp::LessThan), "<");
        assert_eq!(format!("{}", LogicalOp::And), "AND");
        assert_eq!(format!("{}", ArithmeticOp::Add), "+");
        assert_eq!(format!("{}", AggregateFunc::Count), "COUNT");
    }

    #[test]
    fn test_case_branch() {
        let branch = CaseBranch::new(
            IrExpression::gt(IrExpression::field("Score", "points"), IrExpression::literal(90i64)),
            IrExpression::literal("A"),
        );

        assert!(!branch.condition.is_constant());
        assert!(branch.result.is_constant());
    }

    #[test]
    fn test_fold_expression() {
        let expr = IrExpression::add_expr(
            IrExpression::literal(10i64),
            IrExpression::literal(20i64),
        );

        let folded = fold_expression(expr, &mut |e| -> Result<IrExpression, std::convert::Infallible> {
            Ok(e)
        })
        .unwrap();

        assert!(folded.is_constant());
    }

    #[test]
    fn test_literal_conversions() {
        let _: IrLiteral = true.into();
        let _: IrLiteral = 42i64.into();
        let _: IrLiteral = 42i32.into();
        let _: IrLiteral = 3.14f64.into();
        let _: IrLiteral = 3.14f32.into();
        let _: IrLiteral = "hello".into();
        let _: IrLiteral = String::from("world").into();
        let _: IrLiteral = Uuid::new_v4().into();
        let _: IrLiteral = vec![1u8, 2, 3].into();
    }
}
