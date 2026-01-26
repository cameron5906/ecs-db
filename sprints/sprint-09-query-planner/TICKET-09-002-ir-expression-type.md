# TICKET-09-002: IrExpression Type

## Priority: P0 (Critical)
## Story Points: 5
## Component: Query Planner
## Dependencies: TICKET-09-001

## Description

Define the `IrExpression` enum representing expressions in the intermediate representation. This type captures all expression forms needed for query evaluation including literals, property access, comparisons, logical operations, and function calls. The design aligns with Nebula.Queries IR patterns.

## Technical Details

### Core Expression Types

```rust
// ecsdb-query/src/plan/expression.rs

use std::sync::Arc;

/// Intermediate representation for expressions in query plans.
/// Provides a normalized form independent of surface syntax.
#[derive(Debug, Clone, PartialEq)]
pub enum IrExpression {
    /// Literal constant value
    Literal(IrLiteral),

    /// Property access on a component
    Property(PropertyAccess),

    /// Entity ID reference
    EntityId,

    /// Binary comparison operation
    Comparison {
        left: Box<IrExpression>,
        op: ComparisonOp,
        right: Box<IrExpression>,
    },

    /// Logical operation (AND, OR, NOT)
    Logical {
        op: LogicalOp,
        operands: Vec<IrExpression>,
    },

    /// Arithmetic operation
    Arithmetic {
        left: Box<IrExpression>,
        op: ArithmeticOp,
        right: Box<IrExpression>,
    },

    /// Function call
    Function {
        name: String,
        args: Vec<IrExpression>,
    },

    /// Aggregate function
    Aggregate {
        func: AggregateFunc,
        arg: Option<Box<IrExpression>>,
        distinct: bool,
    },

    /// CASE expression
    Case {
        operand: Option<Box<IrExpression>>,
        branches: Vec<CaseBranch>,
        else_result: Option<Box<IrExpression>>,
    },

    /// NULL check
    IsNull {
        expr: Box<IrExpression>,
        negated: bool,
    },

    /// IN list check
    InList {
        expr: Box<IrExpression>,
        list: Vec<IrExpression>,
        negated: bool,
    },

    /// BETWEEN range check
    Between {
        expr: Box<IrExpression>,
        low: Box<IrExpression>,
        high: Box<IrExpression>,
        negated: bool,
    },

    /// LIKE pattern match
    Like {
        expr: Box<IrExpression>,
        pattern: String,
        escape: Option<char>,
        negated: bool,
    },

    /// Subquery expression (exists, scalar)
    Subquery {
        kind: SubqueryKind,
        plan: Box<super::PlanSet>,
    },

    /// Type cast
    Cast {
        expr: Box<IrExpression>,
        target_type: IrType,
    },

    /// Parameter placeholder
    Parameter {
        index: usize,
        name: Option<String>,
    },
}

/// Literal values in expressions
#[derive(Debug, Clone, PartialEq)]
pub enum IrLiteral {
    Null,
    Boolean(bool),
    Integer(i64),
    Float(f64),
    String(String),
    Bytes(Vec<u8>),
    Uuid(uuid::Uuid),
    Timestamp(i64),
    Array(Vec<IrLiteral>),
    Map(Vec<(String, IrLiteral)>),
}

/// Property access on a component
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PropertyAccess {
    /// Component name or alias
    pub component: String,
    /// Property path (supports nested access)
    pub path: Vec<String>,
}

/// Comparison operators
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComparisonOp {
    Equal,
    NotEqual,
    LessThan,
    LessThanOrEqual,
    GreaterThan,
    GreaterThanOrEqual,
}

/// Logical operators
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogicalOp {
    And,
    Or,
    Not,
}

/// Arithmetic operators
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArithmeticOp {
    Add,
    Subtract,
    Multiply,
    Divide,
    Modulo,
}

/// Aggregate functions
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AggregateFunc {
    Count,
    Sum,
    Avg,
    Min,
    Max,
    First,
    Last,
    ArrayAgg,
}

/// CASE branch
#[derive(Debug, Clone, PartialEq)]
pub struct CaseBranch {
    pub condition: IrExpression,
    pub result: IrExpression,
}

/// Subquery kinds
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubqueryKind {
    Exists,
    Scalar,
    Any,
    All,
}

/// Type references for casts
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IrType {
    Boolean,
    Integer,
    Float,
    String,
    Bytes,
    Uuid,
    Timestamp,
    Array(Box<IrType>),
    Map(Box<IrType>, Box<IrType>),
}

impl IrExpression {
    /// Create a literal expression
    pub fn literal(value: impl Into<IrLiteral>) -> Self {
        IrExpression::Literal(value.into())
    }

    /// Create a property access expression
    pub fn property(component: impl Into<String>, path: Vec<String>) -> Self {
        IrExpression::Property(PropertyAccess {
            component: component.into(),
            path,
        })
    }

    /// Create a simple property access (single field)
    pub fn field(component: impl Into<String>, field: impl Into<String>) -> Self {
        IrExpression::Property(PropertyAccess {
            component: component.into(),
            path: vec![field.into()],
        })
    }

    /// Create a comparison expression
    pub fn compare(left: IrExpression, op: ComparisonOp, right: IrExpression) -> Self {
        IrExpression::Comparison {
            left: Box::new(left),
            op,
            right: Box::new(right),
        }
    }

    /// Create an equality comparison
    pub fn eq(left: IrExpression, right: IrExpression) -> Self {
        Self::compare(left, ComparisonOp::Equal, right)
    }

    /// Create a logical AND
    pub fn and(operands: Vec<IrExpression>) -> Self {
        IrExpression::Logical {
            op: LogicalOp::And,
            operands,
        }
    }

    /// Create a logical OR
    pub fn or(operands: Vec<IrExpression>) -> Self {
        IrExpression::Logical {
            op: LogicalOp::Or,
            operands,
        }
    }

    /// Create a logical NOT
    pub fn not(expr: IrExpression) -> Self {
        IrExpression::Logical {
            op: LogicalOp::Not,
            operands: vec![expr],
        }
    }

    /// Create a function call
    pub fn function(name: impl Into<String>, args: Vec<IrExpression>) -> Self {
        IrExpression::Function {
            name: name.into(),
            args,
        }
    }

    /// Create an aggregate expression
    pub fn aggregate(func: AggregateFunc, arg: Option<IrExpression>) -> Self {
        IrExpression::Aggregate {
            func,
            arg: arg.map(Box::new),
            distinct: false,
        }
    }

    /// Check if expression is a constant
    pub fn is_constant(&self) -> bool {
        match self {
            IrExpression::Literal(_) => true,
            IrExpression::Arithmetic { left, right, .. } => {
                left.is_constant() && right.is_constant()
            }
            IrExpression::Function { args, .. } => args.iter().all(|a| a.is_constant()),
            _ => false,
        }
    }

    /// Check if expression contains an aggregate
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
            IrExpression::Case { branches, else_result, .. } => {
                branches.iter().any(|b| {
                    b.condition.contains_aggregate() || b.result.contains_aggregate()
                }) || else_result.as_ref().map_or(false, |e| e.contains_aggregate())
            }
            _ => false,
        }
    }

    /// Get all property references in this expression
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
            IrExpression::Aggregate { arg, .. } => {
                if let Some(arg) = arg {
                    arg.collect_property_refs(refs);
                }
            }
            IrExpression::Case { operand, branches, else_result } => {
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
            IrExpression::IsNull { expr, .. }
            | IrExpression::Cast { expr, .. } => {
                expr.collect_property_refs(refs);
            }
            IrExpression::InList { expr, list, .. } => {
                expr.collect_property_refs(refs);
                for item in list {
                    item.collect_property_refs(refs);
                }
            }
            IrExpression::Between { expr, low, high, .. } => {
                expr.collect_property_refs(refs);
                low.collect_property_refs(refs);
                high.collect_property_refs(refs);
            }
            _ => {}
        }
    }
}

impl PropertyAccess {
    /// Create a new property access
    pub fn new(component: impl Into<String>, path: Vec<String>) -> Self {
        Self {
            component: component.into(),
            path,
        }
    }

    /// Get the full path as a string
    pub fn full_path(&self) -> String {
        if self.path.is_empty() {
            self.component.clone()
        } else {
            format!("{}.{}", self.component, self.path.join("."))
        }
    }
}

impl ComparisonOp {
    /// Get the inverse operator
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

    /// Get the flipped operator (swap operands)
    pub fn flip(self) -> Self {
        match self {
            ComparisonOp::LessThan => ComparisonOp::GreaterThan,
            ComparisonOp::LessThanOrEqual => ComparisonOp::GreaterThanOrEqual,
            ComparisonOp::GreaterThan => ComparisonOp::LessThan,
            ComparisonOp::GreaterThanOrEqual => ComparisonOp::LessThanOrEqual,
            other => other,
        }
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

impl From<uuid::Uuid> for IrLiteral {
    fn from(v: uuid::Uuid) -> Self {
        IrLiteral::Uuid(v)
    }
}
```

### Expression Visitor

```rust
// ecsdb-query/src/plan/expression.rs (continued)

/// Visitor for traversing expressions
pub trait ExpressionVisitor {
    type Output;
    type Error;

    fn visit(&mut self, expr: &IrExpression) -> Result<Self::Output, Self::Error>;
}

/// Walk an expression tree
pub fn walk_expression<V: ExpressionVisitor>(
    visitor: &mut V,
    expr: &IrExpression,
) -> Result<V::Output, V::Error> {
    visitor.visit(expr)
}

/// Fold an expression tree, transforming bottom-up
pub fn fold_expression<F, E>(expr: IrExpression, f: &mut F) -> Result<IrExpression, E>
where
    F: FnMut(IrExpression) -> Result<IrExpression, E>,
{
    let folded = match expr {
        IrExpression::Comparison { left, op, right } => {
            IrExpression::Comparison {
                left: Box::new(fold_expression(*left, f)?),
                op,
                right: Box::new(fold_expression(*right, f)?),
            }
        }
        IrExpression::Logical { op, operands } => {
            let folded_operands: Result<Vec<_>, _> = operands
                .into_iter()
                .map(|o| fold_expression(o, f))
                .collect();
            IrExpression::Logical {
                op,
                operands: folded_operands?,
            }
        }
        IrExpression::Arithmetic { left, op, right } => {
            IrExpression::Arithmetic {
                left: Box::new(fold_expression(*left, f)?),
                op,
                right: Box::new(fold_expression(*right, f)?),
            }
        }
        IrExpression::Function { name, args } => {
            let folded_args: Result<Vec<_>, _> = args
                .into_iter()
                .map(|a| fold_expression(a, f))
                .collect();
            IrExpression::Function {
                name,
                args: folded_args?,
            }
        }
        IrExpression::Aggregate { func, arg, distinct } => {
            IrExpression::Aggregate {
                func,
                arg: match arg {
                    Some(a) => Some(Box::new(fold_expression(*a, f)?)),
                    None => None,
                },
                distinct,
            }
        }
        IrExpression::Cast { expr, target_type } => {
            IrExpression::Cast {
                expr: Box::new(fold_expression(*expr, f)?),
                target_type,
            }
        }
        other => other,
    };
    f(folded)
}
```

## Files to Create/Modify

| File | Action | Description |
|------|--------|-------------|
| `ecsdb-query/src/plan/expression.rs` | Create | IrExpression enum and related types |
| `ecsdb-query/src/plan/mod.rs` | Modify | Add expression module export |

## Acceptance Criteria

1. IrExpression covers all expression forms:
   - Literals (null, bool, int, float, string, bytes, uuid, timestamp, array, map)
   - Property access with nested paths
   - Comparison operators (=, !=, <, <=, >, >=)
   - Logical operators (AND, OR, NOT)
   - Arithmetic operators (+, -, *, /, %)
   - Function calls
   - Aggregate functions
   - CASE expressions
   - NULL/IN/BETWEEN/LIKE checks

2. Helper methods implemented:
   - Constructors for common expressions
   - Constant detection
   - Aggregate detection
   - Property reference collection

3. Expression visitor and fold utilities
4. Comprehensive From implementations for literals
5. Unit tests covering expression construction and analysis

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_literal_construction() {
        let expr = IrExpression::literal(42i64);
        assert!(expr.is_constant());

        let expr = IrExpression::literal("hello");
        assert!(expr.is_constant());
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
    fn test_comparison_construction() {
        let expr = IrExpression::eq(
            IrExpression::field("Health", "current"),
            IrExpression::literal(100i64),
        );

        let refs = expr.property_refs();
        assert_eq!(refs.len(), 1);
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
    }

    #[test]
    fn test_aggregate_detection() {
        let expr = IrExpression::aggregate(AggregateFunc::Count, None);
        assert!(expr.contains_aggregate());

        let expr = IrExpression::field("Position", "x");
        assert!(!expr.contains_aggregate());
    }

    #[test]
    fn test_comparison_op_inverse() {
        assert_eq!(ComparisonOp::Equal.inverse(), ComparisonOp::NotEqual);
        assert_eq!(ComparisonOp::LessThan.inverse(), ComparisonOp::GreaterThanOrEqual);
    }

    #[test]
    fn test_property_full_path() {
        let prop = PropertyAccess::new("Position", vec!["nested".into(), "x".into()]);
        assert_eq!(prop.full_path(), "Position.nested.x");
    }
}
```

## Performance Considerations

- Box is used for recursive types to keep IrExpression size manageable
- Property references are collected lazily via iterator
- Consider string interning for component/property names in high-volume scenarios

## Notes

- IrExpression is used in Predicate within PlanSet (TICKET-09-001)
- Translation from AST (TICKET-09-003) will create IrExpression instances
- Optimizer passes will transform expressions (constant folding, simplification)
