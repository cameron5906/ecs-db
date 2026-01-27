# TICKET-09-006: Index Selection

## Priority: P0 (Critical)
## Story Points: 5
## Component: Query Optimizer
## Dependencies: TICKET-09-001, TICKET-09-002, TICKET-09-004, TICKET-09-005

## Status: COMPLETE

## Description

Implement cost-based index selection that chooses the optimal index for each predicate based on selectivity estimation, index type (bitmap vs B-tree), and query characteristics. The selector should evaluate available indexes and estimate costs for each access path.

## Technical Details

### Index Selection Implementation

```rust
// ecsdb-query/src/optimize/index_select.rs

use std::collections::HashMap;
use std::sync::Arc;

use crate::plan::{PlanSet, ComponentRef, Predicate};
use crate::plan::expression::{IrExpression, ComparisonOp, IrLiteral};
use crate::stats::{TableStats, IndexStats, ColumnStats};

/// Types of indexes available
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexType {
    /// B-tree index - good for range queries and equality
    BTree,
    /// Bitmap index - good for low-cardinality columns
    Bitmap,
    /// Hash index - good for equality only
    Hash,
    /// Full table scan (no index)
    TableScan,
}

impl IndexType {
    pub fn supports_range(&self) -> bool {
        matches!(self, IndexType::BTree)
    }

    pub fn supports_equality(&self) -> bool {
        matches!(self, IndexType::BTree | IndexType::Bitmap | IndexType::Hash)
    }

    pub fn supports_prefix(&self) -> bool {
        matches!(self, IndexType::BTree)
    }
}

/// Index metadata for selection
#[derive(Debug, Clone)]
pub struct IndexInfo {
    /// Index name
    pub name: String,
    /// Component this index is on
    pub component: String,
    /// Indexed property path
    pub property: String,
    /// Type of index
    pub index_type: IndexType,
    /// Statistics for this index
    pub stats: Option<IndexStats>,
    /// Whether this is a unique index
    pub unique: bool,
    /// Number of entries in the index
    pub cardinality: u64,
}

impl IndexInfo {
    pub fn selectivity_for_equality(&self) -> f64 {
        if self.unique {
            1.0 / self.cardinality.max(1) as f64
        } else {
            self.stats
                .as_ref()
                .map(|s| 1.0 / s.distinct_values.max(1) as f64)
                .unwrap_or(0.1) // Default estimate
        }
    }

    pub fn selectivity_for_range(&self, fraction: f64) -> f64 {
        fraction.clamp(0.0, 1.0)
    }
}

/// Cost model for index access
#[derive(Debug, Clone)]
pub struct CostModel {
    /// Cost of reading a single page from disk
    pub page_read_cost: f64,
    /// Cost of reading a single tuple
    pub tuple_read_cost: f64,
    /// Cost of a CPU operation
    pub cpu_cost: f64,
    /// Cost of a random I/O
    pub random_io_cost: f64,
    /// Cost of a sequential I/O
    pub sequential_io_cost: f64,
    /// Average tuples per page
    pub tuples_per_page: f64,
}

impl Default for CostModel {
    fn default() -> Self {
        Self {
            page_read_cost: 1.0,
            tuple_read_cost: 0.01,
            cpu_cost: 0.0025,
            random_io_cost: 4.0,
            sequential_io_cost: 1.0,
            tuples_per_page: 100.0,
        }
    }
}

/// Estimated cost for an access path
#[derive(Debug, Clone)]
pub struct AccessCost {
    /// Total estimated cost
    pub total_cost: f64,
    /// Estimated I/O cost
    pub io_cost: f64,
    /// Estimated CPU cost
    pub cpu_cost: f64,
    /// Estimated rows returned
    pub estimated_rows: f64,
    /// Access method used
    pub access_method: IndexType,
    /// Index used (if any)
    pub index_name: Option<String>,
}

impl AccessCost {
    pub fn table_scan(rows: f64, cost_model: &CostModel) -> Self {
        let pages = (rows / cost_model.tuples_per_page).ceil();
        let io_cost = pages * cost_model.sequential_io_cost;
        let cpu_cost = rows * cost_model.cpu_cost;

        Self {
            total_cost: io_cost + cpu_cost,
            io_cost,
            cpu_cost,
            estimated_rows: rows,
            access_method: IndexType::TableScan,
            index_name: None,
        }
    }

    pub fn index_scan(
        index: &IndexInfo,
        selectivity: f64,
        total_rows: f64,
        cost_model: &CostModel,
    ) -> Self {
        let estimated_rows = (total_rows * selectivity).max(1.0);

        let (io_cost, cpu_cost) = match index.index_type {
            IndexType::BTree => {
                // B-tree: log(N) index pages + data pages
                let index_pages = (index.cardinality as f64).log2().ceil();
                let data_pages = estimated_rows / cost_model.tuples_per_page;
                let io = index_pages * cost_model.random_io_cost
                    + data_pages * cost_model.random_io_cost;
                let cpu = estimated_rows * cost_model.cpu_cost;
                (io, cpu)
            }
            IndexType::Bitmap => {
                // Bitmap: read bitmap + decode
                let bitmap_pages = (total_rows / 8.0 / 4096.0).ceil().max(1.0);
                let io = bitmap_pages * cost_model.sequential_io_cost;
                let cpu = total_rows * cost_model.cpu_cost * 0.1; // Bitmap ops are cheap
                (io, cpu)
            }
            IndexType::Hash => {
                // Hash: single lookup + data page
                let io = cost_model.random_io_cost * 2.0;
                let cpu = cost_model.cpu_cost;
                (io, cpu)
            }
            IndexType::TableScan => {
                return Self::table_scan(total_rows, cost_model);
            }
        };

        Self {
            total_cost: io_cost + cpu_cost,
            io_cost,
            cpu_cost,
            estimated_rows,
            access_method: index.index_type,
            index_name: Some(index.name.clone()),
        }
    }
}

impl PartialEq for AccessCost {
    fn eq(&self, other: &Self) -> bool {
        (self.total_cost - other.total_cost).abs() < f64::EPSILON
    }
}

impl PartialOrd for AccessCost {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        self.total_cost.partial_cmp(&other.total_cost)
    }
}

/// Index selection result
#[derive(Debug, Clone)]
pub struct IndexSelection {
    /// Selected index (None = table scan)
    pub index: Option<IndexInfo>,
    /// Estimated cost
    pub cost: AccessCost,
    /// Selectivity used
    pub selectivity: f64,
    /// Predicates that can be pushed to index
    pub index_predicates: Vec<Predicate>,
    /// Predicates that must be evaluated after index lookup
    pub residual_predicates: Vec<Predicate>,
}

/// Selectivity estimator
pub struct SelectivityEstimator {
    /// Statistics for tables/components
    stats: HashMap<String, TableStats>,
}

impl SelectivityEstimator {
    pub fn new() -> Self {
        Self {
            stats: HashMap::new(),
        }
    }

    pub fn with_stats(stats: HashMap<String, TableStats>) -> Self {
        Self { stats }
    }

    /// Estimate selectivity for a predicate
    pub fn estimate(&self, predicate: &Predicate, component: &str) -> f64 {
        self.estimate_expression(&predicate.expr, component)
    }

    fn estimate_expression(&self, expr: &IrExpression, component: &str) -> f64 {
        match expr {
            IrExpression::Comparison { left, op, right } => {
                self.estimate_comparison(left, *op, right, component)
            }

            IrExpression::Logical { op, operands } => {
                match op {
                    crate::plan::expression::LogicalOp::And => {
                        // Assume independence
                        operands
                            .iter()
                            .map(|o| self.estimate_expression(o, component))
                            .product()
                    }
                    crate::plan::expression::LogicalOp::Or => {
                        // P(A or B) = P(A) + P(B) - P(A and B)
                        let mut total = 0.0;
                        for (i, o) in operands.iter().enumerate() {
                            let p = self.estimate_expression(o, component);
                            if i == 0 {
                                total = p;
                            } else {
                                total = total + p - total * p;
                            }
                        }
                        total.min(1.0)
                    }
                    crate::plan::expression::LogicalOp::Not => {
                        if let Some(inner) = operands.first() {
                            1.0 - self.estimate_expression(inner, component)
                        } else {
                            0.5
                        }
                    }
                }
            }

            IrExpression::Between { negated, .. } => {
                if *negated {
                    0.75 // NOT BETWEEN - most rows match
                } else {
                    0.25 // BETWEEN - default range estimate
                }
            }

            IrExpression::In { values, negated, .. } => {
                let base = (values.len() as f64 * 0.01).min(0.5);
                if *negated { 1.0 - base } else { base }
            }

            IrExpression::IsNull { negated, .. } => {
                if *negated { 0.95 } else { 0.05 }
            }

            IrExpression::Literal(IrLiteral::Boolean(b)) => {
                if *b { 1.0 } else { 0.0 }
            }

            _ => 0.5, // Default estimate
        }
    }

    fn estimate_comparison(
        &self,
        left: &IrExpression,
        op: ComparisonOp,
        right: &IrExpression,
        component: &str,
    ) -> f64 {
        // Get column stats if available
        let column_stats = self.get_column_stats(left, component);

        match op {
            ComparisonOp::Equal => {
                column_stats
                    .map(|s| 1.0 / s.distinct_values.max(1) as f64)
                    .unwrap_or(0.1)
            }
            ComparisonOp::NotEqual => {
                1.0 - column_stats
                    .map(|s| 1.0 / s.distinct_values.max(1) as f64)
                    .unwrap_or(0.1)
            }
            ComparisonOp::LessThan | ComparisonOp::LessThanOrEqual => {
                self.estimate_range_fraction(column_stats, right, true)
            }
            ComparisonOp::GreaterThan | ComparisonOp::GreaterThanOrEqual => {
                self.estimate_range_fraction(column_stats, right, false)
            }
        }
    }

    fn get_column_stats(&self, expr: &IrExpression, component: &str) -> Option<&ColumnStats> {
        if let IrExpression::Property(prop) = expr {
            self.stats
                .get(component)
                .and_then(|ts| ts.column_stats.get(&prop.full_path()))
        } else {
            None
        }
    }

    fn estimate_range_fraction(
        &self,
        column_stats: Option<&ColumnStats>,
        _value: &IrExpression,
        _less_than: bool,
    ) -> f64 {
        // With histogram data, we could be more precise
        // For now, use a default estimate
        column_stats
            .and_then(|s| s.histogram.as_ref())
            .map(|_h| 0.33) // Would compute from histogram
            .unwrap_or(0.33)
    }
}

impl Default for SelectivityEstimator {
    fn default() -> Self {
        Self::new()
    }
}

/// Index selector
pub struct IndexSelector {
    /// Available indexes by component
    indexes: HashMap<String, Vec<IndexInfo>>,
    /// Selectivity estimator
    estimator: SelectivityEstimator,
    /// Cost model
    cost_model: CostModel,
}

impl IndexSelector {
    pub fn new(
        indexes: HashMap<String, Vec<IndexInfo>>,
        estimator: SelectivityEstimator,
    ) -> Self {
        Self {
            indexes,
            estimator,
            cost_model: CostModel::default(),
        }
    }

    pub fn with_cost_model(mut self, cost_model: CostModel) -> Self {
        self.cost_model = cost_model;
        self
    }

    /// Select the best index for a component filter
    pub fn select_index(
        &self,
        component: &ComponentRef,
        predicates: &[Predicate],
        total_rows: f64,
    ) -> IndexSelection {
        let available = self.indexes.get(&component.name);

        if available.is_none() || predicates.is_empty() {
            return self.table_scan_selection(total_rows, predicates);
        }

        let available = available.unwrap();
        let mut best_selection: Option<IndexSelection> = None;

        // Evaluate each index
        for index in available {
            if let Some(selection) = self.evaluate_index(index, predicates, total_rows) {
                if best_selection.is_none()
                    || selection.cost.total_cost
                        < best_selection.as_ref().unwrap().cost.total_cost
                {
                    best_selection = Some(selection);
                }
            }
        }

        // Compare with table scan
        let scan_selection = self.table_scan_selection(total_rows, predicates);

        match best_selection {
            Some(idx_selection) if idx_selection.cost.total_cost < scan_selection.cost.total_cost => {
                idx_selection
            }
            _ => scan_selection,
        }
    }

    fn evaluate_index(
        &self,
        index: &IndexInfo,
        predicates: &[Predicate],
        total_rows: f64,
    ) -> Option<IndexSelection> {
        // Find predicates that can use this index
        let (index_preds, residual_preds): (Vec<_>, Vec<_>) = predicates
            .iter()
            .cloned()
            .partition(|p| self.can_use_index(p, index));

        if index_preds.is_empty() {
            return None;
        }

        // Calculate combined selectivity
        let selectivity: f64 = index_preds
            .iter()
            .map(|p| self.estimator.estimate(p, &index.component))
            .product();

        // Calculate cost
        let cost = AccessCost::index_scan(index, selectivity, total_rows, &self.cost_model);

        Some(IndexSelection {
            index: Some(index.clone()),
            cost,
            selectivity,
            index_predicates: index_preds,
            residual_predicates: residual_preds,
        })
    }

    fn can_use_index(&self, predicate: &Predicate, index: &IndexInfo) -> bool {
        // Check if predicate references the indexed property
        let refs = predicate.expr.property_refs();

        for prop_ref in refs {
            if prop_ref.full_path() == index.property {
                // Check if the operation is supported
                return self.index_supports_predicate(&predicate.expr, index);
            }
        }

        false
    }

    fn index_supports_predicate(&self, expr: &IrExpression, index: &IndexInfo) -> bool {
        match expr {
            IrExpression::Comparison { op, .. } => {
                match op {
                    ComparisonOp::Equal => index.index_type.supports_equality(),
                    ComparisonOp::LessThan
                    | ComparisonOp::LessThanOrEqual
                    | ComparisonOp::GreaterThan
                    | ComparisonOp::GreaterThanOrEqual => index.index_type.supports_range(),
                    ComparisonOp::NotEqual => false, // Generally not indexable
                }
            }
            IrExpression::Between { .. } => index.index_type.supports_range(),
            IrExpression::In { .. } => index.index_type.supports_equality(),
            _ => false,
        }
    }

    fn table_scan_selection(&self, total_rows: f64, predicates: &[Predicate]) -> IndexSelection {
        IndexSelection {
            index: None,
            cost: AccessCost::table_scan(total_rows, &self.cost_model),
            selectivity: 1.0,
            index_predicates: vec![],
            residual_predicates: predicates.to_vec(),
        }
    }

    /// Choose between bitmap and B-tree for a predicate
    pub fn choose_index_type(
        &self,
        predicate: &Predicate,
        component: &str,
    ) -> IndexType {
        let selectivity = self.estimator.estimate(predicate, component);

        // Bitmap is better for low selectivity (many rows match)
        // B-tree is better for high selectivity (few rows match)
        if selectivity > 0.2 {
            IndexType::Bitmap
        } else {
            IndexType::BTree
        }
    }
}

/// Optimization rule that applies index selection
pub struct IndexSelectionRule {
    selector: Arc<IndexSelector>,
    stats: HashMap<String, TableStats>,
}

impl IndexSelectionRule {
    pub fn new(selector: Arc<IndexSelector>, stats: HashMap<String, TableStats>) -> Self {
        Self { selector, stats }
    }

    pub fn optimize(&self, plan: PlanSet) -> PlanSet {
        self.apply_recursive(plan)
    }

    fn apply_recursive(&self, plan: PlanSet) -> PlanSet {
        match plan {
            PlanSet::ComponentFilter { component, predicates } => {
                let total_rows = self.stats
                    .get(&component.name)
                    .map(|s| s.row_count as f64)
                    .unwrap_or(10000.0);

                let selection = self.selector.select_index(&component, &predicates, total_rows);

                // Return annotated plan with index selection
                PlanSet::IndexScan {
                    component,
                    index: selection.index.map(|i| i.name),
                    index_predicates: selection.index_predicates,
                    residual_predicates: selection.residual_predicates,
                    estimated_cost: selection.cost.total_cost,
                }
            }

            PlanSet::Intersect(sets) => {
                PlanSet::Intersect(
                    sets.into_iter()
                        .map(|s| Box::new(self.apply_recursive(*s)))
                        .collect()
                )
            }

            PlanSet::Union(sets) => {
                PlanSet::Union(
                    sets.into_iter()
                        .map(|s| Box::new(self.apply_recursive(*s)))
                        .collect()
                )
            }

            other => other,
        }
    }
}
```

## Files to Create/Modify

| File | Action | Description |
|------|--------|-------------|
| `ecsdb-query/src/optimize/index_select.rs` | Create | Index selection logic |
| `ecsdb-query/src/optimize/mod.rs` | Modify | Add index_select module |
| `ecsdb-query/src/stats/mod.rs` | Create | Statistics types |

## Acceptance Criteria

1. Selectivity estimation for all predicate types
2. Cost model for B-tree, bitmap, hash, and table scan
3. Index selection chooses lowest-cost option
4. Predicates partitioned into index vs residual
5. Handles composite predicates (AND/OR)
6. Respects index type capabilities (range vs equality)
7. Falls back to table scan when no index helps

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_selectivity_equality() {
        let mut stats = HashMap::new();
        stats.insert("Position".to_string(), TableStats {
            row_count: 10000,
            column_stats: {
                let mut cs = HashMap::new();
                cs.insert("Position.x".to_string(), ColumnStats {
                    distinct_values: 100,
                    null_count: 0,
                    histogram: None,
                });
                cs
            },
        });

        let estimator = SelectivityEstimator::with_stats(stats);

        let pred = Predicate {
            expr: IrExpression::compare(
                IrExpression::field("Position", "x"),
                ComparisonOp::Equal,
                IrExpression::literal(50i64),
            ),
        };

        let selectivity = estimator.estimate(&pred, "Position");
        assert!((selectivity - 0.01).abs() < 0.001); // 1/100 distinct values
    }

    #[test]
    fn test_index_selection_btree() {
        let indexes = {
            let mut m = HashMap::new();
            m.insert("Position".to_string(), vec![
                IndexInfo {
                    name: "idx_position_x".to_string(),
                    component: "Position".to_string(),
                    property: "Position.x".to_string(),
                    index_type: IndexType::BTree,
                    stats: None,
                    unique: false,
                    cardinality: 10000,
                },
            ]);
            m
        };

        let selector = IndexSelector::new(indexes, SelectivityEstimator::new());

        let component = ComponentRef::new("Position");
        let predicates = vec![Predicate {
            expr: IrExpression::compare(
                IrExpression::field("Position", "x"),
                ComparisonOp::GreaterThan,
                IrExpression::literal(50i64),
            ),
        }];

        let selection = selector.select_index(&component, &predicates, 10000.0);
        assert!(selection.index.is_some());
        assert_eq!(selection.index.unwrap().name, "idx_position_x");
    }

    #[test]
    fn test_cost_comparison() {
        let cost_model = CostModel::default();

        let scan_cost = AccessCost::table_scan(10000.0, &cost_model);

        let index = IndexInfo {
            name: "idx".to_string(),
            component: "Test".to_string(),
            property: "Test.id".to_string(),
            index_type: IndexType::BTree,
            stats: None,
            unique: true,
            cardinality: 10000,
        };

        let index_cost = AccessCost::index_scan(&index, 0.001, 10000.0, &cost_model);

        // Index should be cheaper for highly selective query
        assert!(index_cost.total_cost < scan_cost.total_cost);
    }

    #[test]
    fn test_bitmap_vs_btree_selection() {
        let selector = IndexSelector::new(HashMap::new(), SelectivityEstimator::new());

        // Low selectivity predicate - should prefer bitmap
        let low_sel_pred = Predicate {
            expr: IrExpression::compare(
                IrExpression::field("Status", "active"),
                ComparisonOp::Equal,
                IrExpression::literal(true),
            ),
        };

        let choice = selector.choose_index_type(&low_sel_pred, "Status");
        // Would be Bitmap if selectivity > 0.2
    }
}
```

## Performance Considerations

- Cache selectivity estimates for repeated predicates
- Pre-compute index statistics at startup
- Consider multi-column index selection
- Handle correlated predicates (not independent)

## Notes

- Works after predicate pushdown (TICKET-09-004)
- Works after filter merging (TICKET-09-005)
- Feeds into intersection reordering (TICKET-09-007)
- Statistics improve over time with query feedback

## Implementation Notes (2026-01-27)

### Files Created
- `ecsdb-query/src/stats/mod.rs` - ~380 lines with TableStats, ColumnStats, IndexStats, Histogram types
- `ecsdb-query/src/optimize/index_select.rs` - ~1200 lines with index selection logic and 21 tests

### Files Modified
- `ecsdb-query/src/plan/mod.rs` - Added IndexScan variant to PlanSet enum
- `ecsdb-query/src/plan/visitor.rs` - Added visit_index_scan method
- `ecsdb-query/src/plan/transform.rs` - Handle IndexScan in transforms
- `ecsdb-query/src/plan/validate.rs` - Handle IndexScan in validation
- `ecsdb-query/src/optimize/pushdown.rs` - Handle IndexScan in pushdown
- `ecsdb-query/src/optimize/mod.rs` - Export index_select module
- `ecsdb-query/src/lib.rs` - Export stats module and index selection types

### Key Design Decisions

1. **Cost model**: Configurable costs for page reads, tuple reads, CPU ops, random vs sequential I/O. Default favors disk access patterns, with SSD and in-memory presets.

2. **Selectivity estimation**: Based on column statistics (distinct values) and default estimates. Equality: 1/distinct_values. Range: 0.33 default. AND/OR: probabilistic combination.

3. **Index type support**: BTree (range+equality+prefix), Bitmap (equality, low-cardinality), Hash (equality only), TableScan (fallback).

4. **Predicate partitioning**: Separates predicates into index_predicates (can use index) and residual_predicates (evaluated after lookup).

5. **IndexScan variant**: Added to PlanSet to annotate plans with selected index, predicates, and estimated cost.

6. **Cost comparison**: Index is only selected if cheaper than table scan based on estimated selectivity and access costs.

### Test Coverage
- 21 tests in optimize::index_select module
- Tests cover: index types, cost model, access costs, selectivity estimation, index selection, predicate partitioning, optimization rule application

### Acceptance Criteria
- [x] Selectivity estimation for all predicate types
- [x] Cost model for B-tree, bitmap, hash, and table scan
- [x] Index selection chooses lowest-cost option
- [x] Predicates partitioned into index vs residual
- [x] Handles composite predicates (AND/OR)
- [x] Respects index type capabilities (range vs equality)
- [x] Falls back to table scan when no index helps
