# TICKET-09-003: AST to Logical Plan Translation

## Priority: P0 (Critical)
## Story Points: 8
## Component: Query Planner
## Dependencies: TICKET-09-001, TICKET-09-002

## Description

Implement translation from the parsed `QueryAst` to the logical `PlanSet` representation. This phase converts the surface syntax tree into a normalized intermediate form suitable for optimization. The translator must handle all query constructs while maintaining semantic equivalence.

## Technical Details

### Translator Structure

```rust
// ecsdb-query/src/plan/translate.rs

use crate::ast::{QueryAst, SelectClause, FromClause, WhereClause, GroupByClause};
use crate::plan::{PlanSet, ComponentRef, Predicate, Selection, GroupByExpr};
use crate::plan::expression::{IrExpression, IrLiteral, ComparisonOp, LogicalOp};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum TranslateError {
    #[error("Unknown component: {0}")]
    UnknownComponent(String),

    #[error("Invalid expression: {0}")]
    InvalidExpression(String),

    #[error("Unsupported construct: {0}")]
    UnsupportedConstruct(String),

    #[error("Ambiguous reference: {0}")]
    AmbiguousReference(String),

    #[error("Invalid temporal clause: {0}")]
    InvalidTemporal(String),
}

/// Translates AST to logical plan
pub struct PlanTranslator {
    /// Component name to alias mapping
    component_aliases: HashMap<String, String>,
    /// Schema information for validation
    schema: Option<Arc<Schema>>,
}

impl PlanTranslator {
    pub fn new() -> Self {
        Self {
            component_aliases: HashMap::new(),
            schema: None,
        }
    }

    pub fn with_schema(mut self, schema: Arc<Schema>) -> Self {
        self.schema = Some(schema);
        self
    }

    /// Translate a complete query AST to a plan
    pub fn translate(&mut self, ast: &QueryAst) -> Result<PlanSet, TranslateError> {
        self.component_aliases.clear();

        match ast {
            QueryAst::Select(select) => self.translate_select(select),
            QueryAst::Insert(_) | QueryAst::Update(_) | QueryAst::Delete(_) => {
                Err(TranslateError::UnsupportedConstruct(
                    "DML statements not supported in query planner".to_string()
                ))
            }
        }
    }

    /// Translate a SELECT statement
    fn translate_select(&mut self, select: &SelectStatement) -> Result<PlanSet, TranslateError> {
        // 1. Build base plan from FROM clause
        let mut plan = self.translate_from(&select.from)?;

        // 2. Apply WHERE clause as filters
        if let Some(where_clause) = &select.where_clause {
            plan = self.apply_where(plan, where_clause)?;
        }

        // 3. Apply temporal clauses
        if let Some(temporal) = &select.temporal {
            plan = self.apply_temporal(plan, temporal)?;
        }

        // 4. Apply GROUP BY and aggregates
        if select.group_by.is_some() || self.has_aggregates(&select.select) {
            plan = self.apply_aggregation(plan, &select.select, &select.group_by)?;
        }

        // 5. Apply HAVING clause (post-aggregation filter)
        if let Some(having) = &select.having {
            plan = self.apply_having(plan, having)?;
        }

        Ok(plan)
    }

    /// Translate FROM clause to base plan
    fn translate_from(&mut self, from: &FromClause) -> Result<PlanSet, TranslateError> {
        match from {
            FromClause::Components(components) => {
                // Multiple components = intersection
                let mut component_filters: Vec<PlanSet> = Vec::new();

                for comp in components {
                    let comp_ref = ComponentRef::new(&comp.name);
                    let comp_ref = if let Some(alias) = &comp.alias {
                        self.component_aliases.insert(alias.clone(), comp.name.clone());
                        comp_ref.with_alias(alias)
                    } else {
                        comp_ref
                    };

                    component_filters.push(PlanSet::ComponentFilter {
                        component: comp_ref,
                        predicates: vec![],
                    });
                }

                if component_filters.len() == 1 {
                    Ok(component_filters.remove(0))
                } else {
                    Ok(PlanSet::intersect(component_filters))
                }
            }

            FromClause::Entities => Ok(PlanSet::Base),

            FromClause::EntityIds(ids) => {
                Ok(PlanSet::IdScan(ids.clone()))
            }

            FromClause::Subquery(subquery) => {
                self.translate_select(subquery)
            }

            FromClause::Relationship { source, direction, target } => {
                let source_plan = self.translate_from(source)?;
                let target_plan = self.translate_from(target)?;

                Ok(PlanSet::HasRelationship {
                    direction: self.translate_direction(direction),
                    relationship_type: None,
                    child_set: Box::new(target_plan),
                })
            }
        }
    }

    /// Apply WHERE clause predicates
    fn apply_where(&self, plan: PlanSet, where_clause: &WhereClause) -> Result<PlanSet, TranslateError> {
        let predicates = self.translate_where_expr(&where_clause.condition)?;

        // Group predicates by component for pushdown
        let grouped = self.group_predicates_by_component(predicates)?;

        let mut result = plan;

        for (component, preds) in grouped {
            if let Some(comp_name) = component {
                // Push predicate to specific component filter
                result = self.push_predicates_to_component(result, &comp_name, preds)?;
            } else {
                // Cross-component predicate - wrap in filter
                result = self.wrap_with_filter(result, preds)?;
            }
        }

        Ok(result)
    }

    /// Translate WHERE expression to predicates
    fn translate_where_expr(&self, expr: &AstExpression) -> Result<Vec<Predicate>, TranslateError> {
        match expr {
            AstExpression::And(left, right) => {
                let mut predicates = self.translate_where_expr(left)?;
                predicates.extend(self.translate_where_expr(right)?);
                Ok(predicates)
            }

            AstExpression::Or(left, right) => {
                // OR creates a single combined predicate
                let left_ir = self.translate_expression(left)?;
                let right_ir = self.translate_expression(right)?;

                Ok(vec![Predicate {
                    expr: IrExpression::or(vec![left_ir, right_ir]),
                }])
            }

            _ => {
                let ir = self.translate_expression(expr)?;
                Ok(vec![Predicate { expr: ir }])
            }
        }
    }

    /// Translate AST expression to IR expression
    fn translate_expression(&self, expr: &AstExpression) -> Result<IrExpression, TranslateError> {
        match expr {
            AstExpression::Literal(lit) => {
                Ok(IrExpression::Literal(self.translate_literal(lit)?))
            }

            AstExpression::Identifier(name) => {
                // Could be component.property or just property
                if let Some(dot_pos) = name.find('.') {
                    let (comp, prop) = name.split_at(dot_pos);
                    let prop = &prop[1..]; // skip the dot
                    let comp_name = self.resolve_component_name(comp)?;
                    Ok(IrExpression::field(comp_name, prop))
                } else {
                    // Ambiguous - need context to resolve
                    Err(TranslateError::AmbiguousReference(name.clone()))
                }
            }

            AstExpression::PropertyAccess { object, property } => {
                let comp_name = match object.as_ref() {
                    AstExpression::Identifier(name) => self.resolve_component_name(name)?,
                    _ => return Err(TranslateError::InvalidExpression(
                        "Property access must be on component".to_string()
                    )),
                };
                Ok(IrExpression::field(comp_name, property))
            }

            AstExpression::Binary { left, op, right } => {
                let left_ir = self.translate_expression(left)?;
                let right_ir = self.translate_expression(right)?;

                match op {
                    BinaryOp::Eq => Ok(IrExpression::compare(left_ir, ComparisonOp::Equal, right_ir)),
                    BinaryOp::Ne => Ok(IrExpression::compare(left_ir, ComparisonOp::NotEqual, right_ir)),
                    BinaryOp::Lt => Ok(IrExpression::compare(left_ir, ComparisonOp::LessThan, right_ir)),
                    BinaryOp::Le => Ok(IrExpression::compare(left_ir, ComparisonOp::LessThanOrEqual, right_ir)),
                    BinaryOp::Gt => Ok(IrExpression::compare(left_ir, ComparisonOp::GreaterThan, right_ir)),
                    BinaryOp::Ge => Ok(IrExpression::compare(left_ir, ComparisonOp::GreaterThanOrEqual, right_ir)),
                    BinaryOp::Add => Ok(IrExpression::Arithmetic {
                        left: Box::new(left_ir),
                        op: ArithmeticOp::Add,
                        right: Box::new(right_ir),
                    }),
                    BinaryOp::Sub => Ok(IrExpression::Arithmetic {
                        left: Box::new(left_ir),
                        op: ArithmeticOp::Subtract,
                        right: Box::new(right_ir),
                    }),
                    BinaryOp::Mul => Ok(IrExpression::Arithmetic {
                        left: Box::new(left_ir),
                        op: ArithmeticOp::Multiply,
                        right: Box::new(right_ir),
                    }),
                    BinaryOp::Div => Ok(IrExpression::Arithmetic {
                        left: Box::new(left_ir),
                        op: ArithmeticOp::Divide,
                        right: Box::new(right_ir),
                    }),
                }
            }

            AstExpression::And(left, right) => {
                let left_ir = self.translate_expression(left)?;
                let right_ir = self.translate_expression(right)?;
                Ok(IrExpression::and(vec![left_ir, right_ir]))
            }

            AstExpression::Or(left, right) => {
                let left_ir = self.translate_expression(left)?;
                let right_ir = self.translate_expression(right)?;
                Ok(IrExpression::or(vec![left_ir, right_ir]))
            }

            AstExpression::Not(inner) => {
                let inner_ir = self.translate_expression(inner)?;
                Ok(IrExpression::not(inner_ir))
            }

            AstExpression::FunctionCall { name, args } => {
                let args_ir: Result<Vec<_>, _> = args
                    .iter()
                    .map(|a| self.translate_expression(a))
                    .collect();

                // Check for aggregate functions
                match name.to_uppercase().as_str() {
                    "COUNT" => Ok(IrExpression::aggregate(
                        AggregateFunc::Count,
                        args_ir?.into_iter().next(),
                    )),
                    "SUM" => Ok(IrExpression::aggregate(
                        AggregateFunc::Sum,
                        args_ir?.into_iter().next(),
                    )),
                    "AVG" => Ok(IrExpression::aggregate(
                        AggregateFunc::Avg,
                        args_ir?.into_iter().next(),
                    )),
                    "MIN" => Ok(IrExpression::aggregate(
                        AggregateFunc::Min,
                        args_ir?.into_iter().next(),
                    )),
                    "MAX" => Ok(IrExpression::aggregate(
                        AggregateFunc::Max,
                        args_ir?.into_iter().next(),
                    )),
                    _ => Ok(IrExpression::function(name, args_ir?)),
                }
            }

            AstExpression::InList { expr, list, negated } => {
                let expr_ir = self.translate_expression(expr)?;
                let list_ir: Result<Vec<_>, _> = list
                    .iter()
                    .map(|l| self.translate_expression(l))
                    .collect();
                Ok(IrExpression::InList {
                    expr: Box::new(expr_ir),
                    list: list_ir?,
                    negated: *negated,
                })
            }

            AstExpression::Between { expr, low, high, negated } => {
                let expr_ir = self.translate_expression(expr)?;
                let low_ir = self.translate_expression(low)?;
                let high_ir = self.translate_expression(high)?;
                Ok(IrExpression::Between {
                    expr: Box::new(expr_ir),
                    low: Box::new(low_ir),
                    high: Box::new(high_ir),
                    negated: *negated,
                })
            }

            AstExpression::IsNull { expr, negated } => {
                let expr_ir = self.translate_expression(expr)?;
                Ok(IrExpression::IsNull {
                    expr: Box::new(expr_ir),
                    negated: *negated,
                })
            }

            AstExpression::EntityId => Ok(IrExpression::EntityId),
        }
    }

    /// Translate literal value
    fn translate_literal(&self, lit: &AstLiteral) -> Result<IrLiteral, TranslateError> {
        match lit {
            AstLiteral::Null => Ok(IrLiteral::Null),
            AstLiteral::Boolean(b) => Ok(IrLiteral::Boolean(*b)),
            AstLiteral::Integer(i) => Ok(IrLiteral::Integer(*i)),
            AstLiteral::Float(f) => Ok(IrLiteral::Float(*f)),
            AstLiteral::String(s) => Ok(IrLiteral::String(s.clone())),
            AstLiteral::Uuid(u) => Ok(IrLiteral::Uuid(*u)),
        }
    }

    /// Apply temporal clause
    fn apply_temporal(&self, plan: PlanSet, temporal: &TemporalClause) -> Result<PlanSet, TranslateError> {
        match temporal {
            TemporalClause::AsOf(timestamp) => {
                Ok(PlanSet::AsOf {
                    timestamp: *timestamp,
                    inner: Box::new(plan),
                })
            }

            TemporalClause::During { from, to } => {
                if from >= to {
                    return Err(TranslateError::InvalidTemporal(
                        "During range start must be before end".to_string()
                    ));
                }
                Ok(PlanSet::During {
                    from: *from,
                    to: *to,
                    inner: Box::new(plan),
                })
            }

            TemporalClause::Versions { limit } => {
                // Versions query - return multiple versions per entity
                Ok(plan) // Version handling is done at execution time
            }
        }
    }

    /// Apply aggregation
    fn apply_aggregation(
        &self,
        plan: PlanSet,
        select: &SelectClause,
        group_by: &Option<GroupByClause>,
    ) -> Result<PlanSet, TranslateError> {
        let selections: Result<Vec<_>, _> = select
            .items
            .iter()
            .map(|item| {
                let expr = self.translate_expression(&item.expr)?;
                Ok(Selection {
                    expr,
                    alias: item.alias.clone(),
                })
            })
            .collect();

        let group_by_exprs: Vec<GroupByExpr> = if let Some(gb) = group_by {
            gb.exprs
                .iter()
                .map(|e| {
                    let expr = self.translate_expression(e)?;
                    Ok(GroupByExpr { expr })
                })
                .collect::<Result<Vec<_>, TranslateError>>()?
        } else {
            vec![]
        };

        Ok(PlanSet::Aggregate {
            source: Box::new(plan),
            selections: selections?,
            group_by: group_by_exprs,
        })
    }

    /// Resolve component name from alias
    fn resolve_component_name(&self, name: &str) -> Result<String, TranslateError> {
        if let Some(resolved) = self.component_aliases.get(name) {
            Ok(resolved.clone())
        } else {
            Ok(name.to_string())
        }
    }

    /// Check if select clause has aggregates
    fn has_aggregates(&self, select: &SelectClause) -> bool {
        select.items.iter().any(|item| {
            self.expr_has_aggregate(&item.expr)
        })
    }

    fn expr_has_aggregate(&self, expr: &AstExpression) -> bool {
        match expr {
            AstExpression::FunctionCall { name, .. } => {
                matches!(
                    name.to_uppercase().as_str(),
                    "COUNT" | "SUM" | "AVG" | "MIN" | "MAX"
                )
            }
            AstExpression::Binary { left, right, .. } => {
                self.expr_has_aggregate(left) || self.expr_has_aggregate(right)
            }
            _ => false,
        }
    }

    fn translate_direction(&self, dir: &RelDirection) -> RelationshipDirection {
        match dir {
            RelDirection::Parent => RelationshipDirection::Parent,
            RelDirection::Child => RelationshipDirection::Child,
            RelDirection::Any => RelationshipDirection::Any,
        }
    }

    fn group_predicates_by_component(
        &self,
        predicates: Vec<Predicate>,
    ) -> Result<Vec<(Option<String>, Vec<Predicate>)>, TranslateError> {
        let mut grouped: HashMap<Option<String>, Vec<Predicate>> = HashMap::new();

        for pred in predicates {
            let refs = pred.expr.property_refs();
            let component = if refs.len() == 1 {
                Some(refs[0].component.clone())
            } else if refs.iter().map(|r| &r.component).collect::<HashSet<_>>().len() == 1 {
                Some(refs[0].component.clone())
            } else {
                None
            };

            grouped.entry(component).or_default().push(pred);
        }

        Ok(grouped.into_iter().collect())
    }

    fn push_predicates_to_component(
        &self,
        plan: PlanSet,
        component: &str,
        predicates: Vec<Predicate>,
    ) -> Result<PlanSet, TranslateError> {
        // Walk the plan and push predicates to matching component filter
        Ok(self.push_to_component_recursive(plan, component, predicates))
    }

    fn push_to_component_recursive(
        &self,
        plan: PlanSet,
        target_component: &str,
        predicates: Vec<Predicate>,
    ) -> PlanSet {
        match plan {
            PlanSet::ComponentFilter { component, mut predicates: existing } => {
                if component.name == target_component || component.alias.as_deref() == Some(target_component) {
                    existing.extend(predicates);
                    PlanSet::ComponentFilter { component, predicates: existing }
                } else {
                    PlanSet::ComponentFilter { component, predicates: existing }
                }
            }
            PlanSet::Intersect(sets) => {
                let transformed: Vec<_> = sets
                    .into_iter()
                    .map(|s| {
                        Box::new(self.push_to_component_recursive(*s, target_component, predicates.clone()))
                    })
                    .collect();
                PlanSet::Intersect(transformed)
            }
            other => other,
        }
    }

    fn wrap_with_filter(&self, plan: PlanSet, predicates: Vec<Predicate>) -> Result<PlanSet, TranslateError> {
        // For cross-component predicates, we need a post-filter
        // This is handled during execution
        Ok(plan)
    }
}

impl Default for PlanTranslator {
    fn default() -> Self {
        Self::new()
    }
}
```

## Files to Create/Modify

| File | Action | Description |
|------|--------|-------------|
| `ecsdb-query/src/plan/translate.rs` | Create | AST to PlanSet translation logic |
| `ecsdb-query/src/plan/mod.rs` | Modify | Add translate module export |

## Acceptance Criteria

1. Translation handles all query constructs:
   - SELECT with component sources
   - WHERE with complex predicates
   - Temporal clauses (AS OF, DURING)
   - GROUP BY with aggregates
   - HAVING clause
   - Subqueries
   - Relationship traversal

2. Component aliases are resolved correctly
3. Predicates are grouped by component for pushdown
4. Aggregate functions are recognized and translated
5. Error messages are descriptive for invalid queries
6. Semantic equivalence maintained between AST and plan

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_simple_component_query() {
        let ast = parse("SELECT * FROM Position").unwrap();
        let mut translator = PlanTranslator::new();
        let plan = translator.translate(&ast).unwrap();

        assert!(matches!(plan, PlanSet::ComponentFilter { .. }));
    }

    #[test]
    fn test_multi_component_query() {
        let ast = parse("SELECT * FROM Position, Velocity").unwrap();
        let mut translator = PlanTranslator::new();
        let plan = translator.translate(&ast).unwrap();

        assert!(matches!(plan, PlanSet::Intersect(_)));
    }

    #[test]
    fn test_where_clause() {
        let ast = parse("SELECT * FROM Position WHERE x > 10").unwrap();
        let mut translator = PlanTranslator::new();
        let plan = translator.translate(&ast).unwrap();

        if let PlanSet::ComponentFilter { predicates, .. } = plan {
            assert_eq!(predicates.len(), 1);
        } else {
            panic!("Expected ComponentFilter");
        }
    }

    #[test]
    fn test_temporal_as_of() {
        let ast = parse("SELECT * FROM Position AS OF 1000").unwrap();
        let mut translator = PlanTranslator::new();
        let plan = translator.translate(&ast).unwrap();

        assert!(matches!(plan, PlanSet::AsOf { timestamp: 1000, .. }));
    }

    #[test]
    fn test_aggregation() {
        let ast = parse("SELECT COUNT(*) FROM Position").unwrap();
        let mut translator = PlanTranslator::new();
        let plan = translator.translate(&ast).unwrap();

        assert!(matches!(plan, PlanSet::Aggregate { .. }));
    }

    #[test]
    fn test_component_alias() {
        let ast = parse("SELECT p.x FROM Position AS p WHERE p.x > 0").unwrap();
        let mut translator = PlanTranslator::new();
        let plan = translator.translate(&ast).unwrap();

        // Should resolve 'p' to 'Position'
        if let PlanSet::ComponentFilter { component, .. } = plan {
            assert_eq!(component.alias, Some("p".to_string()));
        }
    }
}
```

## Performance Considerations

- Translation is O(n) where n is AST size
- Component alias lookup uses HashMap for O(1) resolution
- Predicate grouping requires single pass over predicates

## Notes

- Relies on AST types from parser crate
- PlanSet types from TICKET-09-001
- IrExpression types from TICKET-09-002
- Optimization passes (TICKET-09-004+) will transform the generated plan
