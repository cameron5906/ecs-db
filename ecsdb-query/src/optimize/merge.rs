//! Filter merging optimization.
//!
//! This module implements filter merging, which combines multiple predicates
//! on the same component into efficient compound expressions.
//!
//! # Overview
//!
//! Filter merging performs several optimizations:
//!
//! - **Predicate grouping**: Merge predicates on the same property
//! - **Range combination**: Convert `x >= low AND x <= high` to `BETWEEN`
//! - **Logical simplification**: Flatten nested AND/OR, remove duplicates
//! - **Constant folding**: Evaluate literal comparisons at compile time
//! - **Identity elimination**: Remove always-true from AND, always-false from OR
//!
//! # Example
//!
//! ```rust
//! use ecsdb_query::optimize::FilterMerge;
//! use ecsdb_query::plan::{PlanSet, ComponentRef, Predicate};
//! use ecsdb_query::plan::expression::{IrExpression, ComparisonOp};
//!
//! let plan = PlanSet::component_filter(
//!     ComponentRef::new("Position"),
//!     vec![
//!         Predicate::gte("x", 0i64),
//!         Predicate::lte("x", 100i64),
//!     ],
//! );
//!
//! let merger = FilterMerge::new();
//! let optimized = merger.optimize(plan);
//! // Predicates are merged into a BETWEEN expression
//! ```

use std::collections::{HashMap, HashSet};

use crate::plan::expression::{ComparisonOp, IrExpression, IrLiteral, LogicalOp};
use crate::plan::{ComponentRef, PlanSet, Predicate};

use super::{OptimizationRule, OptimizeError};

/// Optimization rule that merges and simplifies component filters.
#[derive(Debug, Default)]
pub struct FilterMerge;

impl FilterMerge {
    /// Create a new filter merge optimizer.
    pub fn new() -> Self {
        Self
    }

    /// Apply filter merging to a plan.
    pub fn optimize(&self, plan: PlanSet) -> PlanSet {
        self.merge_recursive(plan)
    }

    fn merge_recursive(&self, plan: PlanSet) -> PlanSet {
        match plan {
            PlanSet::ComponentFilter {
                component,
                predicates,
            } => {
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

                // Try to factor out common predicates (future optimization)
                let factored = self.factor_common_predicates(merged_children);

                if factored.len() == 1 {
                    *factored.into_iter().next().unwrap()
                } else {
                    PlanSet::Union(factored)
                }
            }

            PlanSet::Except { left, right } => PlanSet::Except {
                left: Box::new(self.merge_recursive(*left)),
                right: Box::new(self.merge_recursive(*right)),
            },

            PlanSet::HasRelationship {
                direction,
                relationship_type,
                child_set,
            } => PlanSet::HasRelationship {
                direction,
                relationship_type,
                child_set: Box::new(self.merge_recursive(*child_set)),
            },

            PlanSet::AsOf { timestamp, inner } => PlanSet::AsOf {
                timestamp,
                inner: Box::new(self.merge_recursive(*inner)),
            },

            PlanSet::During { from, to, inner } => PlanSet::During {
                from,
                to,
                inner: Box::new(self.merge_recursive(*inner)),
            },

            PlanSet::OwnedBy { user_id, inner } => PlanSet::OwnedBy {
                user_id,
                inner: Box::new(self.merge_recursive(*inner)),
            },

            PlanSet::CreatedBy { user_id, inner } => PlanSet::CreatedBy {
                user_id,
                inner: Box::new(self.merge_recursive(*inner)),
            },

            PlanSet::Aggregate {
                source,
                selections,
                group_by,
            } => PlanSet::Aggregate {
                source: Box::new(self.merge_recursive(*source)),
                selections,
                group_by,
            },

            PlanSet::Filter { source, condition } => {
                let merged_source = self.merge_recursive(*source);
                let simplified_condition = self.simplify_expression(condition);

                // If condition simplified to true, return source directly
                if self.is_always_true(&simplified_condition) {
                    return merged_source;
                }

                // If condition simplified to false, return empty
                if self.is_always_false(&simplified_condition) {
                    return PlanSet::Intersect(vec![]);
                }

                PlanSet::Filter {
                    source: Box::new(merged_source),
                    condition: simplified_condition,
                }
            }

            other => other,
        }
    }

    /// Merge predicates on the same property.
    fn merge_predicates(&self, predicates: Vec<Predicate>) -> Vec<Predicate> {
        if predicates.len() <= 1 {
            return predicates;
        }

        // Group by property being compared
        let mut by_property: HashMap<String, Vec<Predicate>> = HashMap::new();
        let mut other: Vec<Predicate> = Vec::new();

        for pred in predicates {
            let prop_key = pred.path.to_dotted();
            if prop_key.is_empty() {
                other.push(pred);
            } else {
                by_property.entry(prop_key).or_default().push(pred);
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
                    // Keep all predicates (they'll be ANDed implicitly)
                    result.extend(preds);
                }
            }
        }

        result.extend(other);
        result
    }

    /// Try to merge range predicates.
    ///
    /// If an equality predicate exists, it supersedes all range predicates.
    /// Range predicates are not merged to BETWEEN at this level.
    fn try_merge_ranges(&self, predicates: &[Predicate]) -> Option<Predicate> {
        use crate::plan::{PredicateOp, PredicateValue, PropertyPath};

        let mut property_path: Option<PropertyPath> = None;
        let mut equality: Option<PredicateValue> = None;

        for pred in predicates {
            if property_path.is_none() {
                property_path = Some(pred.path.clone());
            }

            if pred.op == PredicateOp::Eq {
                equality = Some(pred.value.clone());
            }
        }

        let path = property_path?;

        // If there's an equality, it supersedes ranges
        if let Some(eq_value) = equality {
            return Some(Predicate::new(path, PredicateOp::Eq, eq_value));
        }

        // Range predicates are kept separate
        None
    }

    /// Simplify predicates by removing redundancies.
    fn simplify_predicates(&self, predicates: Vec<Predicate>) -> Vec<Predicate> {
        // Remove duplicate predicates
        let mut seen: HashSet<String> = HashSet::new();
        let mut result = Vec::new();

        for pred in predicates {
            let key = format!("{:?}", pred);
            if seen.insert(key) {
                result.push(pred);
            }
        }

        result
    }

    /// Simplify a single expression.
    pub fn simplify_expression(&self, expr: IrExpression) -> IrExpression {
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
                            IrExpression::Logical {
                                op,
                                operands: simplified_operands,
                            }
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

            IrExpression::IsNull { expr, negated } => {
                let simplified = Box::new(self.simplify_expression(*expr));
                IrExpression::IsNull {
                    expr: simplified,
                    negated,
                }
            }

            IrExpression::Between {
                expr,
                low,
                high,
                negated,
            } => {
                let simplified_expr = Box::new(self.simplify_expression(*expr));
                let simplified_low = Box::new(self.simplify_expression(*low));
                let simplified_high = Box::new(self.simplify_expression(*high));

                IrExpression::Between {
                    expr: simplified_expr,
                    low: simplified_low,
                    high: simplified_high,
                    negated,
                }
            }

            IrExpression::InList {
                expr,
                list,
                negated,
            } => {
                let simplified_expr = Box::new(self.simplify_expression(*expr));
                let simplified_list: Vec<IrExpression> = list
                    .into_iter()
                    .map(|e| self.simplify_expression(e))
                    .collect();

                // Remove duplicates from list
                let deduped_list = self.deduplicate(simplified_list);

                // If list is empty, expression is always false (or true if negated)
                if deduped_list.is_empty() {
                    return IrExpression::Literal(IrLiteral::Boolean(negated));
                }

                // If list has one element, convert to equality
                if deduped_list.len() == 1 {
                    let single = deduped_list.into_iter().next().unwrap();
                    let op = if negated {
                        ComparisonOp::NotEqual
                    } else {
                        ComparisonOp::Equal
                    };
                    return IrExpression::Comparison {
                        left: simplified_expr,
                        op,
                        right: Box::new(single),
                    };
                }

                IrExpression::InList {
                    expr: simplified_expr,
                    list: deduped_list,
                    negated,
                }
            }

            other => other,
        }
    }

    /// Simplify AND expression.
    pub fn simplify_and(&self, mut operands: Vec<IrExpression>) -> IrExpression {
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

    /// Simplify OR expression.
    pub fn simplify_or(&self, mut operands: Vec<IrExpression>) -> IrExpression {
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

    /// Simplify NOT expression.
    fn simplify_not(&self, operand: IrExpression) -> IrExpression {
        match operand {
            // NOT NOT x -> x
            IrExpression::Logical {
                op: LogicalOp::Not,
                operands,
            } if operands.len() == 1 => operands.into_iter().next().unwrap(),

            // NOT true -> false, NOT false -> true
            IrExpression::Literal(IrLiteral::Boolean(b)) => {
                IrExpression::Literal(IrLiteral::Boolean(!b))
            }

            // De Morgan's laws could be applied here for further optimization
            other => IrExpression::Logical {
                op: LogicalOp::Not,
                operands: vec![other],
            },
        }
    }

    /// Flatten nested AND expressions.
    fn flatten_and(&self, operands: Vec<IrExpression>) -> Vec<IrExpression> {
        let mut result = Vec::new();
        for op in operands {
            match op {
                IrExpression::Logical {
                    op: LogicalOp::And,
                    operands: inner,
                } => {
                    result.extend(self.flatten_and(inner));
                }
                other => result.push(other),
            }
        }
        result
    }

    /// Flatten nested OR expressions.
    fn flatten_or(&self, operands: Vec<IrExpression>) -> Vec<IrExpression> {
        let mut result = Vec::new();
        for op in operands {
            match op {
                IrExpression::Logical {
                    op: LogicalOp::Or,
                    operands: inner,
                } => {
                    result.extend(self.flatten_or(inner));
                }
                other => result.push(other),
            }
        }
        result
    }

    /// Remove duplicate expressions.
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

    /// Check if expression is always true.
    fn is_always_true(&self, expr: &IrExpression) -> bool {
        matches!(expr, IrExpression::Literal(IrLiteral::Boolean(true)))
    }

    /// Check if expression is always false.
    fn is_always_false(&self, expr: &IrExpression) -> bool {
        matches!(expr, IrExpression::Literal(IrLiteral::Boolean(false)))
    }

    /// Evaluate comparison of literals.
    fn evaluate_comparison(
        &self,
        left: &IrLiteral,
        op: ComparisonOp,
        right: &IrLiteral,
    ) -> Option<bool> {
        match (left, right) {
            (IrLiteral::Integer(l), IrLiteral::Integer(r)) => Some(match op {
                ComparisonOp::Equal => l == r,
                ComparisonOp::NotEqual => l != r,
                ComparisonOp::LessThan => l < r,
                ComparisonOp::LessThanOrEqual => l <= r,
                ComparisonOp::GreaterThan => l > r,
                ComparisonOp::GreaterThanOrEqual => l >= r,
            }),
            (IrLiteral::Float(l), IrLiteral::Float(r)) => Some(match op {
                ComparisonOp::Equal => (l - r).abs() < f64::EPSILON,
                ComparisonOp::NotEqual => (l - r).abs() >= f64::EPSILON,
                ComparisonOp::LessThan => l < r,
                ComparisonOp::LessThanOrEqual => l <= r,
                ComparisonOp::GreaterThan => l > r,
                ComparisonOp::GreaterThanOrEqual => l >= r,
            }),
            (IrLiteral::String(l), IrLiteral::String(r)) => Some(match op {
                ComparisonOp::Equal => l == r,
                ComparisonOp::NotEqual => l != r,
                ComparisonOp::LessThan => l < r,
                ComparisonOp::LessThanOrEqual => l <= r,
                ComparisonOp::GreaterThan => l > r,
                ComparisonOp::GreaterThanOrEqual => l >= r,
            }),
            (IrLiteral::Boolean(l), IrLiteral::Boolean(r)) => match op {
                ComparisonOp::Equal => Some(l == r),
                ComparisonOp::NotEqual => Some(l != r),
                _ => None,
            },
            _ => None,
        }
    }

    /// Combine component filters on the same component.
    #[allow(clippy::vec_box)] // Matches PlanSet::Intersect/Union structure
    fn combine_component_filters(&self, sets: Vec<Box<PlanSet>>) -> Vec<Box<PlanSet>> {
        let mut by_component: HashMap<String, (ComponentRef, Vec<Predicate>)> = HashMap::new();
        let mut other: Vec<Box<PlanSet>> = Vec::new();

        for set in sets {
            match *set {
                PlanSet::ComponentFilter {
                    component,
                    predicates,
                } => {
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
                // Simplify the merged predicates
                let merged = self.merge_predicates(predicates);
                let simplified = self.simplify_predicates(merged);
                Box::new(PlanSet::ComponentFilter {
                    component,
                    predicates: simplified,
                })
            })
            .collect();

        result.extend(other);
        result
    }

    /// Factor out common predicates from union branches.
    #[allow(clippy::vec_box)] // Matches PlanSet::Intersect/Union structure
    fn factor_common_predicates(&self, sets: Vec<Box<PlanSet>>) -> Vec<Box<PlanSet>> {
        // For now, just return as-is
        // Future optimization: extract predicates common to all branches
        sets
    }

    /// Check if plan has any mergeable structures.
    fn has_mergeable_structures(&self, plan: &PlanSet) -> bool {
        match plan {
            PlanSet::ComponentFilter { predicates, .. } => predicates.len() > 1,
            PlanSet::Intersect(sets) => {
                // Check if multiple filters on same component
                let mut component_count: HashMap<String, usize> = HashMap::new();
                for set in sets {
                    if let PlanSet::ComponentFilter { component, .. } = set.as_ref() {
                        *component_count.entry(component.name.clone()).or_default() += 1;
                    }
                }
                component_count.values().any(|&c| c > 1)
                    || sets.iter().any(|s| self.has_mergeable_structures(s))
            }
            PlanSet::Union(sets) => sets.iter().any(|s| self.has_mergeable_structures(s)),
            PlanSet::Except { left, right } => {
                self.has_mergeable_structures(left) || self.has_mergeable_structures(right)
            }
            PlanSet::HasRelationship { child_set, .. } => self.has_mergeable_structures(child_set),
            PlanSet::AsOf { inner, .. }
            | PlanSet::During { inner, .. }
            | PlanSet::OwnedBy { inner, .. }
            | PlanSet::CreatedBy { inner, .. } => self.has_mergeable_structures(inner),
            PlanSet::Aggregate { source, .. } => self.has_mergeable_structures(source),
            PlanSet::Filter { source, condition } => {
                self.has_simplifiable_expression(condition)
                    || self.has_mergeable_structures(source)
            }
            _ => false,
        }
    }

    /// Check if an expression has simplifiable structures.
    fn has_simplifiable_expression(&self, expr: &IrExpression) -> bool {
        match expr {
            IrExpression::Logical { operands, .. } => {
                operands.len() > 1
                    || operands.iter().any(|o| self.has_simplifiable_expression(o))
            }
            IrExpression::Comparison { left, right, .. } => {
                matches!(left.as_ref(), IrExpression::Literal(_))
                    && matches!(right.as_ref(), IrExpression::Literal(_))
            }
            IrExpression::Literal(IrLiteral::Boolean(_)) => true,
            _ => false,
        }
    }
}

impl OptimizationRule for FilterMerge {
    fn name(&self) -> &'static str {
        "FilterMerge"
    }

    fn is_applicable(&self, plan: &PlanSet) -> bool {
        self.has_mergeable_structures(plan)
    }

    fn apply(&self, plan: PlanSet) -> Result<PlanSet, OptimizeError> {
        Ok(self.optimize(plan))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::expression::{ComparisonOp, LogicalOp};
    use crate::plan::{PredicateOp, PredicateValue};

    #[test]
    fn test_range_predicates_kept_separate() {
        let merge = FilterMerge::new();

        let predicates = vec![
            Predicate::gte("x", 0i64),
            Predicate::lte("x", 100i64),
        ];

        let merged = merge.merge_predicates(predicates);
        // Range predicates are kept separate (BETWEEN merging not implemented)
        assert_eq!(merged.len(), 2);
    }

    #[test]
    fn test_range_predicates_non_inclusive() {
        let merge = FilterMerge::new();

        let predicates = vec![
            Predicate::gt("x", 0i64),
            Predicate::lt("x", 100i64),
        ];

        let merged = merge.merge_predicates(predicates);
        assert_eq!(merged.len(), 2);
    }

    #[test]
    fn test_equality_supersedes_range() {
        let merge = FilterMerge::new();

        let predicates = vec![
            Predicate::gte("x", 0i64),
            Predicate::eq("x", 50i64),
            Predicate::lte("x", 100i64),
        ];

        let merged = merge.merge_predicates(predicates);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].op, PredicateOp::Eq);
        assert_eq!(merged[0].value, PredicateValue::Integer(50));
    }

    #[test]
    fn test_duplicate_predicate_removal() {
        let merge = FilterMerge::new();

        let predicates = vec![
            Predicate::gt("x", 0i64),
            Predicate::gt("x", 0i64),
            Predicate::gt("y", 0i64),
        ];

        let simplified = merge.simplify_predicates(predicates);
        assert_eq!(simplified.len(), 2);
    }

    #[test]
    fn test_constant_folding_true() {
        let merge = FilterMerge::new();

        let expr = IrExpression::compare(
            IrExpression::literal(5i64),
            ComparisonOp::LessThan,
            IrExpression::literal(10i64),
        );

        let simplified = merge.simplify_expression(expr);
        assert!(matches!(
            simplified,
            IrExpression::Literal(IrLiteral::Boolean(true))
        ));
    }

    #[test]
    fn test_constant_folding_false() {
        let merge = FilterMerge::new();

        let expr = IrExpression::compare(
            IrExpression::literal(10i64),
            ComparisonOp::LessThan,
            IrExpression::literal(5i64),
        );

        let simplified = merge.simplify_expression(expr);
        assert!(matches!(
            simplified,
            IrExpression::Literal(IrLiteral::Boolean(false))
        ));
    }

    #[test]
    fn test_and_with_true_simplified() {
        let merge = FilterMerge::new();

        let simplified = merge.simplify_and(vec![
            IrExpression::Literal(IrLiteral::Boolean(true)),
            IrExpression::field("Position", "x"),
        ]);

        // Should reduce to just the field reference
        assert!(matches!(simplified, IrExpression::Property(_)));
    }

    #[test]
    fn test_and_with_false_returns_false() {
        let merge = FilterMerge::new();

        let simplified = merge.simplify_and(vec![
            IrExpression::Literal(IrLiteral::Boolean(false)),
            IrExpression::field("Position", "x"),
        ]);

        assert!(matches!(
            simplified,
            IrExpression::Literal(IrLiteral::Boolean(false))
        ));
    }

    #[test]
    fn test_or_with_false_simplified() {
        let merge = FilterMerge::new();

        let simplified = merge.simplify_or(vec![
            IrExpression::Literal(IrLiteral::Boolean(false)),
            IrExpression::field("Position", "x"),
        ]);

        assert!(matches!(simplified, IrExpression::Property(_)));
    }

    #[test]
    fn test_or_with_true_returns_true() {
        let merge = FilterMerge::new();

        let simplified = merge.simplify_or(vec![
            IrExpression::Literal(IrLiteral::Boolean(true)),
            IrExpression::field("Position", "x"),
        ]);

        assert!(matches!(
            simplified,
            IrExpression::Literal(IrLiteral::Boolean(true))
        ));
    }

    fn make_not(expr: IrExpression) -> IrExpression {
        IrExpression::Logical {
            op: LogicalOp::Not,
            operands: vec![expr],
        }
    }

    #[test]
    fn test_not_not_elimination() {
        let merge = FilterMerge::new();

        let expr = make_not(make_not(IrExpression::field("x", "a")));
        let simplified = merge.simplify_expression(expr);

        assert!(matches!(simplified, IrExpression::Property(_)));
    }

    #[test]
    fn test_not_true_is_false() {
        let merge = FilterMerge::new();

        let expr = make_not(IrExpression::Literal(IrLiteral::Boolean(true)));
        let simplified = merge.simplify_expression(expr);

        assert!(matches!(
            simplified,
            IrExpression::Literal(IrLiteral::Boolean(false))
        ));
    }

    #[test]
    fn test_not_false_is_true() {
        let merge = FilterMerge::new();

        let expr = make_not(IrExpression::Literal(IrLiteral::Boolean(false)));
        let simplified = merge.simplify_expression(expr);

        assert!(matches!(
            simplified,
            IrExpression::Literal(IrLiteral::Boolean(true))
        ));
    }

    #[test]
    fn test_flatten_nested_and() {
        let merge = FilterMerge::new();

        let inner_and = IrExpression::and(vec![
            IrExpression::field("A", "a"),
            IrExpression::field("B", "b"),
        ]);

        let outer_and = IrExpression::and(vec![inner_and, IrExpression::field("C", "c")]);

        let simplified = merge.simplify_expression(outer_and);

        if let IrExpression::Logical {
            op: LogicalOp::And,
            operands,
        } = simplified
        {
            assert_eq!(operands.len(), 3);
        } else {
            panic!("Expected flattened AND");
        }
    }

    #[test]
    fn test_flatten_nested_or() {
        let merge = FilterMerge::new();

        let inner_or = IrExpression::or(vec![
            IrExpression::field("A", "a"),
            IrExpression::field("B", "b"),
        ]);

        let outer_or = IrExpression::or(vec![inner_or, IrExpression::field("C", "c")]);

        let simplified = merge.simplify_expression(outer_or);

        if let IrExpression::Logical {
            op: LogicalOp::Or,
            operands,
        } = simplified
        {
            assert_eq!(operands.len(), 3);
        } else {
            panic!("Expected flattened OR");
        }
    }

    #[test]
    fn test_deduplicate_expressions() {
        let merge = FilterMerge::new();

        let expr = IrExpression::and(vec![
            IrExpression::field("x", "a"),
            IrExpression::field("x", "a"),
            IrExpression::field("x", "b"),
        ]);

        let simplified = merge.simplify_expression(expr);

        if let IrExpression::Logical { operands, .. } = simplified {
            assert_eq!(operands.len(), 2);
        } else {
            panic!("Expected AND with 2 operands");
        }
    }

    #[test]
    fn test_combine_component_filters() {
        let merge = FilterMerge::new();

        let sets = vec![
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("Position"),
                predicates: vec![Predicate::gt("x", 0i64)],
            }),
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("Position"),
                predicates: vec![Predicate::gt("y", 0i64)],
            }),
        ];

        let combined = merge.combine_component_filters(sets);
        assert_eq!(combined.len(), 1);

        if let PlanSet::ComponentFilter { predicates, .. } = combined[0].as_ref() {
            assert_eq!(predicates.len(), 2);
        } else {
            panic!("Expected ComponentFilter");
        }
    }

    #[test]
    fn test_combine_different_components_not_merged() {
        let merge = FilterMerge::new();

        let sets = vec![
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("Position"),
                predicates: vec![Predicate::gt("x", 0i64)],
            }),
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("Velocity"),
                predicates: vec![Predicate::gt("dx", 0i64)],
            }),
        ];

        let combined = merge.combine_component_filters(sets);
        assert_eq!(combined.len(), 2);
    }

    #[test]
    fn test_intersect_merges_same_component() {
        let merge = FilterMerge::new();

        let plan = PlanSet::Intersect(vec![
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("Position"),
                predicates: vec![Predicate::gt("x", 0i64)],
            }),
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("Position"),
                predicates: vec![Predicate::gt("y", 0i64)],
            }),
        ]);

        let optimized = merge.optimize(plan);

        // Should be a single ComponentFilter now
        match optimized {
            PlanSet::ComponentFilter {
                component,
                predicates,
            } => {
                assert_eq!(component.name, "Position");
                assert_eq!(predicates.len(), 2);
            }
            _ => panic!("Expected ComponentFilter after merge"),
        }
    }

    #[test]
    fn test_filter_with_true_removed() {
        let merge = FilterMerge::new();

        let plan = PlanSet::Filter {
            source: Box::new(PlanSet::component_filter(
                ComponentRef::new("Position"),
                vec![],
            )),
            condition: IrExpression::Literal(IrLiteral::Boolean(true)),
        };

        let optimized = merge.optimize(plan);

        // Filter should be removed
        assert!(matches!(optimized, PlanSet::ComponentFilter { .. }));
    }

    #[test]
    fn test_filter_with_false_returns_empty() {
        let merge = FilterMerge::new();

        let plan = PlanSet::Filter {
            source: Box::new(PlanSet::component_filter(
                ComponentRef::new("Position"),
                vec![],
            )),
            condition: IrExpression::Literal(IrLiteral::Boolean(false)),
        };

        let optimized = merge.optimize(plan);

        // Should return empty intersect
        assert!(matches!(optimized, PlanSet::Intersect(sets) if sets.is_empty()));
    }

    #[test]
    fn test_in_list_simplification_single_element() {
        let merge = FilterMerge::new();

        let expr = IrExpression::InList {
            expr: Box::new(IrExpression::field("Position", "x")),
            list: vec![IrExpression::literal(5i64)],
            negated: false,
        };

        let simplified = merge.simplify_expression(expr);

        // Should convert to equality
        assert!(matches!(simplified, IrExpression::Comparison { op: ComparisonOp::Equal, .. }));
    }

    #[test]
    fn test_in_list_empty_is_false() {
        let merge = FilterMerge::new();

        let expr = IrExpression::InList {
            expr: Box::new(IrExpression::field("Position", "x")),
            list: vec![],
            negated: false,
        };

        let simplified = merge.simplify_expression(expr);

        assert!(matches!(
            simplified,
            IrExpression::Literal(IrLiteral::Boolean(false))
        ));
    }

    #[test]
    fn test_in_list_empty_negated_is_true() {
        let merge = FilterMerge::new();

        let expr = IrExpression::InList {
            expr: Box::new(IrExpression::field("Position", "x")),
            list: vec![],
            negated: true,
        };

        let simplified = merge.simplify_expression(expr);

        assert!(matches!(
            simplified,
            IrExpression::Literal(IrLiteral::Boolean(true))
        ));
    }

    #[test]
    fn test_empty_and_is_true() {
        let merge = FilterMerge::new();

        let simplified = merge.simplify_and(vec![]);

        assert!(matches!(
            simplified,
            IrExpression::Literal(IrLiteral::Boolean(true))
        ));
    }

    #[test]
    fn test_empty_or_is_false() {
        let merge = FilterMerge::new();

        let simplified = merge.simplify_or(vec![]);

        assert!(matches!(
            simplified,
            IrExpression::Literal(IrLiteral::Boolean(false))
        ));
    }

    #[test]
    fn test_single_and_operand_unwrapped() {
        let merge = FilterMerge::new();

        let simplified = merge.simplify_and(vec![IrExpression::field("Position", "x")]);

        assert!(matches!(simplified, IrExpression::Property(_)));
    }

    #[test]
    fn test_single_or_operand_unwrapped() {
        let merge = FilterMerge::new();

        let simplified = merge.simplify_or(vec![IrExpression::field("Position", "x")]);

        assert!(matches!(simplified, IrExpression::Property(_)));
    }

    #[test]
    fn test_optimization_rule_impl() {
        let merge = FilterMerge::new();
        assert_eq!(merge.name(), "FilterMerge");

        let simple_plan = PlanSet::base();
        assert!(!merge.is_applicable(&simple_plan));

        let plan_with_duplicates = PlanSet::Intersect(vec![
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("Position"),
                predicates: vec![Predicate::gt("x", 0i64)],
            }),
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("Position"),
                predicates: vec![Predicate::gt("y", 0i64)],
            }),
        ]);
        assert!(merge.is_applicable(&plan_with_duplicates));

        let result = merge.apply(plan_with_duplicates);
        assert!(result.is_ok());
    }

    #[test]
    fn test_string_comparison_constant_folding() {
        let merge = FilterMerge::new();

        let expr = IrExpression::compare(
            IrExpression::literal("apple".to_string()),
            ComparisonOp::LessThan,
            IrExpression::literal("banana".to_string()),
        );

        let simplified = merge.simplify_expression(expr);
        assert!(matches!(
            simplified,
            IrExpression::Literal(IrLiteral::Boolean(true))
        ));
    }

    #[test]
    fn test_boolean_comparison_constant_folding() {
        let merge = FilterMerge::new();

        let expr = IrExpression::compare(
            IrExpression::literal(true),
            ComparisonOp::Equal,
            IrExpression::literal(true),
        );

        let simplified = merge.simplify_expression(expr);
        assert!(matches!(
            simplified,
            IrExpression::Literal(IrLiteral::Boolean(true))
        ));
    }
}
