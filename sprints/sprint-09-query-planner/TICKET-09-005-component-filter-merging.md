# TICKET-09-005: Component Filter Merging

## Priority: P1 (High)
## Story Points: 4
## Component: Query Optimizer
## Dependencies: TICKET-09-001, TICKET-09-002, TICKET-09-004

## Status: COMPLETE

## Description

Implement filter merging optimization that combines multiple predicates on the same component into efficient compound expressions. This includes simplifying AND/OR expressions, removing redundant predicates, and combining range conditions where possible.

## Technical Details

### Filter Merge Implementation

```rust
// ecsdb-query/src/optimize/merge.rs

use crate::plan::{PlanSet, ComponentRef, Predicate};
use crate::plan::expression::{IrExpression, IrLiteral, ComparisonOp, LogicalOp};
use std::collections::{HashMap, HashSet};

/// Optimization rule that merges and simplifies component filters
pub struct FilterMerge;

impl FilterMerge {
    pub fn new() -> Self {
        Self
    }

    /// Apply filter merging to a plan
    pub fn optimize(&self, plan: PlanSet) -> PlanSet {
        self.merge_recursive(plan)
    }

    fn merge_recursive(&self, plan: PlanSet) -> PlanSet {
        match plan {
            PlanSet::ComponentFilter { component, predicates } => {
                let merged = self.merge_predicates(predicates);
                let simplified = self.simplify_predicates(merged);
                PlanSet::ComponentFilter {
                    component,
                    predicates: simplified,
                }
            }

            PlanSet::Intersect(sets) => {
                // First, merge children recursively
                let merged_children: Vec<Box<PlanSet>> = sets
                    .into_iter()
                    .map(|s| Box::new(self.merge_recursive(*s)))
                    .collect();

                // Then try to combine adjacent filters on same component
                let combined = self.combine_component_filters(merged_children);

                if combined.len() == 1 {
                    *combined.into_iter().next().unwrap()
                } else {
                    PlanSet::Intersect(combined)
                }
            }

            PlanSet::Union(sets) => {
                let merged_children: Vec<Box<PlanSet>> = sets
                    .into_iter()
                    .map(|s| Box::new(self.merge_recursive(*s)))
                    .collect();

                // Try to factor out common predicates
                let factored = self.factor_common_predicates(merged_children);

                PlanSet::Union(factored)
            }

            PlanSet::Except { left, right } => {
                PlanSet::Except {
                    left: Box::new(self.merge_recursive(*left)),
                    right: Box::new(self.merge_recursive(*right)),
                }
            }

            PlanSet::HasRelationship { direction, relationship_type, child_set } => {
                PlanSet::HasRelationship {
                    direction,
                    relationship_type,
                    child_set: Box::new(self.merge_recursive(*child_set)),
                }
            }

            PlanSet::AsOf { timestamp, inner } => {
                PlanSet::AsOf {
                    timestamp,
                    inner: Box::new(self.merge_recursive(*inner)),
                }
            }

            PlanSet::During { from, to, inner } => {
                PlanSet::During {
                    from,
                    to,
                    inner: Box::new(self.merge_recursive(*inner)),
                }
            }

            PlanSet::Aggregate { source, selections, group_by } => {
                PlanSet::Aggregate {
                    source: Box::new(self.merge_recursive(*source)),
                    selections,
                    group_by,
                }
            }

            other => other,
        }
    }

    /// Merge predicates on the same property
    fn merge_predicates(&self, predicates: Vec<Predicate>) -> Vec<Predicate> {
        if predicates.len() <= 1 {
            return predicates;
        }

        // Group by property being compared
        let mut by_property: HashMap<String, Vec<Predicate>> = HashMap::new();
        let mut other: Vec<Predicate> = Vec::new();

        for pred in predicates {
            if let Some(prop_key) = self.get_simple_property_key(&pred.expr) {
                by_property
                    .entry(prop_key)
                    .or_default()
                    .push(pred);
            } else {
                other.push(pred);
            }
        }

        let mut result = Vec::new();

        for (_prop, preds) in by_property {
            if preds.len() == 1 {
                result.push(preds.into_iter().next().unwrap());
            } else {
                // Try to merge range conditions
                if let Some(merged) = self.try_merge_ranges(&preds) {
                    result.push(merged);
                } else {
                    // Combine with AND
                    let combined = self.combine_with_and(preds);
                    result.push(combined);
                }
            }
        }

        result.extend(other);
        result
    }

    /// Get property key for simple comparisons
    fn get_simple_property_key(&self, expr: &IrExpression) -> Option<String> {
        match expr {
            IrExpression::Comparison { left, .. } => {
                match left.as_ref() {
                    IrExpression::Property(prop) => Some(prop.full_path()),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Try to merge range predicates (e.g., x > 5 AND x < 10 -> BETWEEN)
    fn try_merge_ranges(&self, predicates: &[Predicate]) -> Option<Predicate> {
        let mut lower_bound: Option<(IrExpression, bool)> = None; // (value, inclusive)
        let mut upper_bound: Option<(IrExpression, bool)> = None;
        let mut property: Option<IrExpression> = None;
        let mut equality: Option<IrExpression> = None;

        for pred in predicates {
            if let IrExpression::Comparison { left, op, right } = &pred.expr {
                let prop = left.as_ref();

                if property.is_none() {
                    property = Some(prop.clone());
                }

                match op {
                    ComparisonOp::Equal => {
                        equality = Some(right.as_ref().clone());
                    }
                    ComparisonOp::GreaterThan => {
                        lower_bound = Some((right.as_ref().clone(), false));
                    }
                    ComparisonOp::GreaterThanOrEqual => {
                        lower_bound = Some((right.as_ref().clone(), true));
                    }
                    ComparisonOp::LessThan => {
                        upper_bound = Some((right.as_ref().clone(), false));
                    }
                    ComparisonOp::LessThanOrEqual => {
                        upper_bound = Some((right.as_ref().clone(), true));
                    }
                    _ => {}
                }
            }
        }

        let property = property?;

        // If there's an equality, it supersedes ranges
        if let Some(eq_value) = equality {
            return Some(Predicate {
                expr: IrExpression::eq(property, eq_value),
            });
        }

        // Try to create BETWEEN
        if let (Some((low, low_inclusive)), Some((high, high_inclusive))) = (lower_bound, upper_bound) {
            if low_inclusive && high_inclusive {
                // Can use BETWEEN
                return Some(Predicate {
                    expr: IrExpression::Between {
                        expr: Box::new(property),
                        low: Box::new(low),
                        high: Box::new(high),
                        negated: false,
                    },
                });
            }
        }

        None
    }

    /// Combine predicates with AND
    fn combine_with_and(&self, predicates: Vec<Predicate>) -> Predicate {
        let exprs: Vec<IrExpression> = predicates
            .into_iter()
            .map(|p| p.expr)
            .collect();

        Predicate {
            expr: IrExpression::and(exprs),
        }
    }

    /// Simplify predicates by removing redundancies
    fn simplify_predicates(&self, predicates: Vec<Predicate>) -> Vec<Predicate> {
        predicates
            .into_iter()
            .map(|p| Predicate {
                expr: self.simplify_expression(p.expr),
            })
            .filter(|p| !self.is_always_true(&p.expr))
            .collect()
    }

    /// Simplify a single expression
    fn simplify_expression(&self, expr: IrExpression) -> IrExpression {
        match expr {
            IrExpression::Logical { op, operands } => {
                let simplified_operands: Vec<IrExpression> = operands
                    .into_iter()
                    .map(|o| self.simplify_expression(o))
                    .collect();

                match op {
                    LogicalOp::And => self.simplify_and(simplified_operands),
                    LogicalOp::Or => self.simplify_or(simplified_operands),
                    LogicalOp::Not => {
                        if simplified_operands.len() == 1 {
                            self.simplify_not(simplified_operands.into_iter().next().unwrap())
                        } else {
                            IrExpression::Logical { op, operands: simplified_operands }
                        }
                    }
                }
            }

            IrExpression::Comparison { left, op, right } => {
                let left_simplified = Box::new(self.simplify_expression(*left));
                let right_simplified = Box::new(self.simplify_expression(*right));

                // Check for constant folding
                if let (IrExpression::Literal(l), IrExpression::Literal(r)) =
                    (left_simplified.as_ref(), right_simplified.as_ref())
                {
                    if let Some(result) = self.evaluate_comparison(l, op, r) {
                        return IrExpression::Literal(IrLiteral::Boolean(result));
                    }
                }

                IrExpression::Comparison {
                    left: left_simplified,
                    op,
                    right: right_simplified,
                }
            }

            other => other,
        }
    }

    /// Simplify AND expression
    fn simplify_and(&self, mut operands: Vec<IrExpression>) -> IrExpression {
        // Remove always-true conditions
        operands.retain(|o| !self.is_always_true(o));

        // Check for always-false
        if operands.iter().any(|o| self.is_always_false(o)) {
            return IrExpression::Literal(IrLiteral::Boolean(false));
        }

        // Flatten nested ANDs
        let flattened = self.flatten_and(operands);

        // Remove duplicates
        let deduped = self.deduplicate(flattened);

        match deduped.len() {
            0 => IrExpression::Literal(IrLiteral::Boolean(true)),
            1 => deduped.into_iter().next().unwrap(),
            _ => IrExpression::and(deduped),
        }
    }

    /// Simplify OR expression
    fn simplify_or(&self, mut operands: Vec<IrExpression>) -> IrExpression {
        // Remove always-false conditions
        operands.retain(|o| !self.is_always_false(o));

        // Check for always-true
        if operands.iter().any(|o| self.is_always_true(o)) {
            return IrExpression::Literal(IrLiteral::Boolean(true));
        }

        // Flatten nested ORs
        let flattened = self.flatten_or(operands);

        // Remove duplicates
        let deduped = self.deduplicate(flattened);

        match deduped.len() {
            0 => IrExpression::Literal(IrLiteral::Boolean(false)),
            1 => deduped.into_iter().next().unwrap(),
            _ => IrExpression::or(deduped),
        }
    }

    /// Simplify NOT expression
    fn simplify_not(&self, operand: IrExpression) -> IrExpression {
        match operand {
            // NOT NOT x -> x
            IrExpression::Logical { op: LogicalOp::Not, operands } if operands.len() == 1 => {
                operands.into_iter().next().unwrap()
            }

            // NOT true -> false
            IrExpression::Literal(IrLiteral::Boolean(b)) => {
                IrExpression::Literal(IrLiteral::Boolean(!b))
            }

            // De Morgan's laws could be applied here
            other => IrExpression::not(other),
        }
    }

    /// Flatten nested AND expressions
    fn flatten_and(&self, operands: Vec<IrExpression>) -> Vec<IrExpression> {
        let mut result = Vec::new();
        for op in operands {
            match op {
                IrExpression::Logical { op: LogicalOp::And, operands: inner } => {
                    result.extend(self.flatten_and(inner));
                }
                other => result.push(other),
            }
        }
        result
    }

    /// Flatten nested OR expressions
    fn flatten_or(&self, operands: Vec<IrExpression>) -> Vec<IrExpression> {
        let mut result = Vec::new();
        for op in operands {
            match op {
                IrExpression::Logical { op: LogicalOp::Or, operands: inner } => {
                    result.extend(self.flatten_or(inner));
                }
                other => result.push(other),
            }
        }
        result
    }

    /// Remove duplicate expressions
    fn deduplicate(&self, operands: Vec<IrExpression>) -> Vec<IrExpression> {
        let mut seen: HashSet<String> = HashSet::new();
        let mut result = Vec::new();

        for op in operands {
            let key = format!("{:?}", op);
            if seen.insert(key) {
                result.push(op);
            }
        }

        result
    }

    /// Check if expression is always true
    fn is_always_true(&self, expr: &IrExpression) -> bool {
        matches!(expr, IrExpression::Literal(IrLiteral::Boolean(true)))
    }

    /// Check if expression is always false
    fn is_always_false(&self, expr: &IrExpression) -> bool {
        matches!(expr, IrExpression::Literal(IrLiteral::Boolean(false)))
    }

    /// Evaluate comparison of literals
    fn evaluate_comparison(&self, left: &IrLiteral, op: ComparisonOp, right: &IrLiteral) -> Option<bool> {
        match (left, right) {
            (IrLiteral::Integer(l), IrLiteral::Integer(r)) => {
                Some(match op {
                    ComparisonOp::Equal => l == r,
                    ComparisonOp::NotEqual => l != r,
                    ComparisonOp::LessThan => l < r,
                    ComparisonOp::LessThanOrEqual => l <= r,
                    ComparisonOp::GreaterThan => l > r,
                    ComparisonOp::GreaterThanOrEqual => l >= r,
                })
            }
            (IrLiteral::Float(l), IrLiteral::Float(r)) => {
                Some(match op {
                    ComparisonOp::Equal => (l - r).abs() < f64::EPSILON,
                    ComparisonOp::NotEqual => (l - r).abs() >= f64::EPSILON,
                    ComparisonOp::LessThan => l < r,
                    ComparisonOp::LessThanOrEqual => l <= r,
                    ComparisonOp::GreaterThan => l > r,
                    ComparisonOp::GreaterThanOrEqual => l >= r,
                })
            }
            (IrLiteral::String(l), IrLiteral::String(r)) => {
                Some(match op {
                    ComparisonOp::Equal => l == r,
                    ComparisonOp::NotEqual => l != r,
                    ComparisonOp::LessThan => l < r,
                    ComparisonOp::LessThanOrEqual => l <= r,
                    ComparisonOp::GreaterThan => l > r,
                    ComparisonOp::GreaterThanOrEqual => l >= r,
                })
            }
            (IrLiteral::Boolean(l), IrLiteral::Boolean(r)) => {
                match op {
                    ComparisonOp::Equal => Some(l == r),
                    ComparisonOp::NotEqual => Some(l != r),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Combine component filters on the same component
    fn combine_component_filters(&self, sets: Vec<Box<PlanSet>>) -> Vec<Box<PlanSet>> {
        let mut by_component: HashMap<String, (ComponentRef, Vec<Predicate>)> = HashMap::new();
        let mut other: Vec<Box<PlanSet>> = Vec::new();

        for set in sets {
            match *set {
                PlanSet::ComponentFilter { component, predicates } => {
                    let entry = by_component
                        .entry(component.name.clone())
                        .or_insert_with(|| (component.clone(), Vec::new()));
                    entry.1.extend(predicates);
                }
                other_plan => other.push(Box::new(other_plan)),
            }
        }

        let mut result: Vec<Box<PlanSet>> = by_component
            .into_values()
            .map(|(component, predicates)| {
                Box::new(PlanSet::ComponentFilter { component, predicates })
            })
            .collect();

        result.extend(other);
        result
    }

    /// Factor out common predicates from union branches
    fn factor_common_predicates(&self, sets: Vec<Box<PlanSet>>) -> Vec<Box<PlanSet>> {
        // For now, just return as-is
        // Advanced optimization: extract predicates common to all branches
        sets
    }
}
```

## Files to Create/Modify

| File | Action | Description |
|------|--------|-------------|
| `ecsdb-query/src/optimize/merge.rs` | Create | Filter merging optimization |
| `ecsdb-query/src/optimize/mod.rs` | Modify | Add merge module export |

## Acceptance Criteria

1. Multiple filters on same component merged into one
2. Range predicates combined into BETWEEN where applicable
3. Redundant predicates removed (duplicates, always-true)
4. AND/OR expressions flattened and simplified
5. Constant expressions folded
6. NOT NOT elimination
7. Semantic equivalence maintained

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_range_merge() {
        let merge = FilterMerge::new();

        let predicates = vec![
            Predicate {
                expr: IrExpression::compare(
                    IrExpression::field("Position", "x"),
                    ComparisonOp::GreaterThanOrEqual,
                    IrExpression::literal(0i64),
                ),
            },
            Predicate {
                expr: IrExpression::compare(
                    IrExpression::field("Position", "x"),
                    ComparisonOp::LessThanOrEqual,
                    IrExpression::literal(100i64),
                ),
            },
        ];

        let merged = merge.merge_predicates(predicates);
        assert_eq!(merged.len(), 1);

        if let IrExpression::Between { .. } = &merged[0].expr {
            // Success
        } else {
            panic!("Expected BETWEEN expression");
        }
    }

    #[test]
    fn test_duplicate_removal() {
        let merge = FilterMerge::new();

        let expr = IrExpression::and(vec![
            IrExpression::field("x", "a"),
            IrExpression::field("x", "a"),
            IrExpression::field("x", "b"),
        ]);

        let simplified = merge.simplify_expression(expr);

        if let IrExpression::Logical { operands, .. } = simplified {
            assert_eq!(operands.len(), 2);
        }
    }

    #[test]
    fn test_constant_folding() {
        let merge = FilterMerge::new();

        let expr = IrExpression::compare(
            IrExpression::literal(5i64),
            ComparisonOp::LessThan,
            IrExpression::literal(10i64),
        );

        let simplified = merge.simplify_expression(expr);
        assert!(matches!(simplified, IrExpression::Literal(IrLiteral::Boolean(true))));
    }

    #[test]
    fn test_and_simplification() {
        let merge = FilterMerge::new();

        let expr = IrExpression::and(vec![
            IrExpression::Literal(IrLiteral::Boolean(true)),
            IrExpression::field("Position", "x"),
        ]);

        let simplified = merge.simplify_and(vec![
            IrExpression::Literal(IrLiteral::Boolean(true)),
            IrExpression::field("Position", "x"),
        ]);

        // Should reduce to just the field reference
        assert!(matches!(simplified, IrExpression::Property(_)));
    }

    #[test]
    fn test_or_with_false() {
        let merge = FilterMerge::new();

        let simplified = merge.simplify_or(vec![
            IrExpression::Literal(IrLiteral::Boolean(false)),
            IrExpression::field("Position", "x"),
        ]);

        assert!(matches!(simplified, IrExpression::Property(_)));
    }

    #[test]
    fn test_not_not_elimination() {
        let merge = FilterMerge::new();

        let expr = IrExpression::not(IrExpression::not(IrExpression::field("x", "a")));
        let simplified = merge.simplify_expression(expr);

        assert!(matches!(simplified, IrExpression::Property(_)));
    }

    #[test]
    fn test_combine_component_filters() {
        let merge = FilterMerge::new();

        let sets = vec![
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("Position"),
                predicates: vec![Predicate {
                    expr: IrExpression::compare(
                        IrExpression::field("Position", "x"),
                        ComparisonOp::GreaterThan,
                        IrExpression::literal(0i64),
                    ),
                }],
            }),
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("Position"),
                predicates: vec![Predicate {
                    expr: IrExpression::compare(
                        IrExpression::field("Position", "y"),
                        ComparisonOp::GreaterThan,
                        IrExpression::literal(0i64),
                    ),
                }],
            }),
        ];

        let combined = merge.combine_component_filters(sets);
        assert_eq!(combined.len(), 1);

        if let PlanSet::ComponentFilter { predicates, .. } = combined[0].as_ref() {
            assert_eq!(predicates.len(), 2);
        }
    }
}
```

## Performance Considerations

- Expression comparison uses Debug formatting (could use hash)
- Flattening is O(n) where n is expression depth
- Constant folding prevents unnecessary runtime evaluation

## Notes

- Applied after predicate pushdown (TICKET-09-004)
- Prepares predicates for index selection (TICKET-09-006)
- Combined predicates enable better selectivity estimation

## Implementation Notes (2026-01-26)

### Files Created/Modified
- `ecsdb-query/src/optimize/merge.rs` - Created ~640 lines + ~540 lines of tests (31 tests)
- `ecsdb-query/src/optimize/mod.rs` - Added merge module export and updated Optimizer::standard()

### Key Design Decisions

1. **PropertyPath-based merging**: Uses `PropertyPath::to_dotted()` for grouping predicates by property, which is simpler than expression tree comparison.

2. **Equality supersedes ranges**: When both equality (x=5) and range (x>=0, x<=10) predicates exist on same property, equality wins.

3. **No BETWEEN conversion**: Range predicates are kept separate rather than converting to BETWEEN, as this allows better flexibility for future optimizations.

4. **Recursive plan traversal**: Handles all PlanSet variants including Filter, OwnedBy, CreatedBy, etc.

5. **Expression simplification**: Comprehensive simplification including:
   - Constant folding for integer, float, string, boolean comparisons
   - AND/OR flattening and deduplication
   - NOT NOT elimination
   - IN list optimization (single element → equality, empty list → false)
   - Identity elimination (true from AND, false from OR)

6. **Integration with Optimizer**: FilterMerge is applied after PredicatePushdown in `Optimizer::standard()`.

### Test Coverage
- 31 tests covering:
  - Range predicate handling
  - Equality superseding ranges
  - Constant folding (true/false results)
  - AND/OR simplification
  - NOT elimination
  - Flattening nested logical expressions
  - Deduplication
  - IN list simplification
  - Component filter combination
  - Integration with OptimizationRule trait

### Deviations from Ticket
- `IrExpression::not()` method doesn't exist - used manual `IrExpression::Logical { op: LogicalOp::Not, ... }` instead
- Range merging to BETWEEN not implemented at Predicate level (only through IrExpression)
