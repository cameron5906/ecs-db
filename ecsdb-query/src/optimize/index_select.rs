//! Index selection optimization.
//!
//! This module implements cost-based index selection that chooses the optimal
//! index for each predicate based on selectivity estimation and access costs.
//!
//! # Overview
//!
//! Index selection evaluates available indexes for component filters and
//! chooses the access path with the lowest estimated cost. This includes:
//!
//! - B-tree indexes for range and equality queries
//! - Bitmap indexes for low-cardinality equality queries
//! - Hash indexes for point lookups
//! - Full table scans when no index helps
//!
//! # Examples
//!
//! ```rust
//! use ecsdb_query::optimize::index_select::{IndexSelector, SelectivityEstimator, IndexType, IndexInfo};
//! use ecsdb_query::plan::{ComponentRef, Predicate};
//! use std::collections::HashMap;
//!
//! // Create an index selector with available indexes
//! let mut indexes = HashMap::new();
//! indexes.insert("Position".to_string(), vec![
//!     IndexInfo::new("idx_position_x", "Position", "x", IndexType::BTree),
//! ]);
//!
//! let selector = IndexSelector::new(indexes, SelectivityEstimator::new());
//!
//! // Select best index for a component filter
//! let component = ComponentRef::new("Position");
//! let predicates = vec![Predicate::gt("x", 0i64)];
//! let selection = selector.select_index(&component, &predicates, 10000.0);
//! ```

use std::collections::HashMap;

use crate::plan::expression::{ComparisonOp, IrExpression, IrLiteral, LogicalOp};
use crate::plan::{ComponentRef, Predicate, PredicateOp, PredicateValue};
use crate::stats::{ColumnStats, IndexStats, TableStats};

use super::{OptimizationRule, OptimizeError};

/// Types of indexes available for query execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IndexType {
    /// B-tree index - good for range queries and equality.
    BTree,
    /// Bitmap index - good for low-cardinality columns.
    Bitmap,
    /// Hash index - good for equality only.
    Hash,
    /// Full table scan (no index).
    TableScan,
}

impl IndexType {
    /// Check if this index type supports range queries.
    pub fn supports_range(&self) -> bool {
        matches!(self, IndexType::BTree)
    }

    /// Check if this index type supports equality queries.
    pub fn supports_equality(&self) -> bool {
        matches!(self, IndexType::BTree | IndexType::Bitmap | IndexType::Hash)
    }

    /// Check if this index type supports prefix queries.
    pub fn supports_prefix(&self) -> bool {
        matches!(self, IndexType::BTree)
    }

    /// Check if this index type supports IN list queries.
    pub fn supports_in_list(&self) -> bool {
        matches!(self, IndexType::BTree | IndexType::Bitmap | IndexType::Hash)
    }
}

impl std::fmt::Display for IndexType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IndexType::BTree => write!(f, "B-Tree"),
            IndexType::Bitmap => write!(f, "Bitmap"),
            IndexType::Hash => write!(f, "Hash"),
            IndexType::TableScan => write!(f, "TableScan"),
        }
    }
}

/// Metadata about an available index.
#[derive(Debug, Clone)]
pub struct IndexInfo {
    /// Index name.
    pub name: String,
    /// Component this index is on.
    pub component: String,
    /// Indexed property path.
    pub property: String,
    /// Type of index.
    pub index_type: IndexType,
    /// Statistics for this index.
    pub stats: Option<IndexStats>,
    /// Whether this is a unique index.
    pub unique: bool,
    /// Number of entries in the index.
    pub cardinality: u64,
}

impl IndexInfo {
    /// Create a new index info.
    pub fn new(
        name: impl Into<String>,
        component: impl Into<String>,
        property: impl Into<String>,
        index_type: IndexType,
    ) -> Self {
        Self {
            name: name.into(),
            component: component.into(),
            property: property.into(),
            index_type,
            stats: None,
            unique: false,
            cardinality: 0,
        }
    }

    /// Set index statistics.
    pub fn with_stats(mut self, stats: IndexStats) -> Self {
        self.stats = Some(stats);
        self
    }

    /// Mark as unique index.
    pub fn unique(mut self) -> Self {
        self.unique = true;
        self
    }

    /// Set cardinality.
    pub fn with_cardinality(mut self, cardinality: u64) -> Self {
        self.cardinality = cardinality;
        self
    }

    /// Calculate selectivity for an equality predicate on this index.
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

    /// Calculate selectivity for a range predicate.
    pub fn selectivity_for_range(&self, fraction: f64) -> f64 {
        fraction.clamp(0.0, 1.0)
    }

    /// Get the full property key for matching predicates.
    pub fn property_key(&self) -> String {
        format!("{}.{}", self.component, self.property)
    }
}

/// Cost model for query execution.
#[derive(Debug, Clone)]
pub struct CostModel {
    /// Cost of reading a single page from disk.
    pub page_read_cost: f64,
    /// Cost of reading a single tuple.
    pub tuple_read_cost: f64,
    /// Cost of a CPU operation.
    pub cpu_cost: f64,
    /// Cost of a random I/O.
    pub random_io_cost: f64,
    /// Cost of a sequential I/O.
    pub sequential_io_cost: f64,
    /// Average tuples per page.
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

impl CostModel {
    /// Create a new cost model with default values.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a cost model optimized for SSD storage.
    pub fn ssd() -> Self {
        Self {
            page_read_cost: 1.0,
            tuple_read_cost: 0.01,
            cpu_cost: 0.0025,
            random_io_cost: 1.5, // SSDs have lower random I/O penalty
            sequential_io_cost: 1.0,
            tuples_per_page: 100.0,
        }
    }

    /// Create a cost model optimized for in-memory operations.
    pub fn in_memory() -> Self {
        Self {
            page_read_cost: 0.1,
            tuple_read_cost: 0.001,
            cpu_cost: 0.0025,
            random_io_cost: 0.1,
            sequential_io_cost: 0.1,
            tuples_per_page: 100.0,
        }
    }
}

/// Estimated cost for an access path.
#[derive(Debug, Clone)]
pub struct AccessCost {
    /// Total estimated cost.
    pub total_cost: f64,
    /// Estimated I/O cost.
    pub io_cost: f64,
    /// Estimated CPU cost.
    pub cpu_cost: f64,
    /// Estimated rows returned.
    pub estimated_rows: f64,
    /// Access method used.
    pub access_method: IndexType,
    /// Index used (if any).
    pub index_name: Option<String>,
}

impl AccessCost {
    /// Calculate cost for a full table scan.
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

    /// Calculate cost for an index scan.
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
                let index_pages = (index.cardinality.max(1) as f64).log2().ceil();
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

/// Result of index selection.
#[derive(Debug, Clone)]
pub struct IndexSelection {
    /// Selected index (None = table scan).
    pub index: Option<IndexInfo>,
    /// Estimated cost.
    pub cost: AccessCost,
    /// Selectivity used.
    pub selectivity: f64,
    /// Predicates that can be pushed to index.
    pub index_predicates: Vec<Predicate>,
    /// Predicates that must be evaluated after index lookup.
    pub residual_predicates: Vec<Predicate>,
}

impl IndexSelection {
    /// Check if an index was selected (vs table scan).
    pub fn uses_index(&self) -> bool {
        self.index.is_some()
    }

    /// Get the index name if one was selected.
    pub fn index_name(&self) -> Option<&str> {
        self.index.as_ref().map(|i| i.name.as_str())
    }

    /// Get the access method.
    pub fn access_method(&self) -> IndexType {
        self.cost.access_method
    }
}

/// Estimates selectivity for predicates based on statistics.
#[derive(Debug, Default)]
pub struct SelectivityEstimator {
    /// Statistics for tables/components.
    stats: HashMap<String, TableStats>,
}

impl SelectivityEstimator {
    /// Create a new selectivity estimator.
    pub fn new() -> Self {
        Self {
            stats: HashMap::new(),
        }
    }

    /// Create an estimator with statistics.
    pub fn with_stats(stats: HashMap<String, TableStats>) -> Self {
        Self { stats }
    }

    /// Add statistics for a component.
    pub fn add_stats(&mut self, component: impl Into<String>, stats: TableStats) {
        self.stats.insert(component.into(), stats);
    }

    /// Estimate selectivity for a predicate.
    pub fn estimate(&self, predicate: &Predicate, component: &str) -> f64 {
        let property = predicate.path.to_dotted();
        let column_stats = self.get_column_stats(component, &property);

        self.estimate_predicate_selectivity(&predicate.op, &predicate.value, column_stats)
    }

    /// Estimate selectivity for an IrExpression.
    pub fn estimate_expression(&self, expr: &IrExpression, component: &str) -> f64 {
        match expr {
            IrExpression::Comparison { left, op, right } => {
                self.estimate_comparison(left, *op, right, component)
            }

            IrExpression::Logical { op, operands } => match op {
                LogicalOp::And => {
                    // Assume independence: P(A and B) = P(A) * P(B)
                    operands
                        .iter()
                        .map(|o| self.estimate_expression(o, component))
                        .product()
                }
                LogicalOp::Or => {
                    // P(A or B) = P(A) + P(B) - P(A) * P(B)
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
                LogicalOp::Not => {
                    if let Some(inner) = operands.first() {
                        1.0 - self.estimate_expression(inner, component)
                    } else {
                        0.5
                    }
                }
            },

            IrExpression::Between { negated, .. } => {
                if *negated {
                    0.75 // NOT BETWEEN - most rows match
                } else {
                    0.25 // BETWEEN - default range estimate
                }
            }

            IrExpression::InList {
                list, negated, ..
            } => {
                let base = (list.len() as f64 * 0.01).min(0.5);
                if *negated {
                    1.0 - base
                } else {
                    base
                }
            }

            IrExpression::IsNull { negated, .. } => {
                if *negated {
                    0.95
                } else {
                    0.05
                }
            }

            IrExpression::Literal(IrLiteral::Boolean(b)) => {
                if *b {
                    1.0
                } else {
                    0.0
                }
            }

            _ => 0.5, // Default estimate
        }
    }

    fn estimate_predicate_selectivity(
        &self,
        op: &PredicateOp,
        _value: &PredicateValue,
        column_stats: Option<&ColumnStats>,
    ) -> f64 {
        match op {
            PredicateOp::Eq => column_stats
                .map(|s| 1.0 / s.distinct_values.max(1) as f64)
                .unwrap_or(0.1),
            PredicateOp::Neq => {
                1.0 - column_stats
                    .map(|s| 1.0 / s.distinct_values.max(1) as f64)
                    .unwrap_or(0.1)
            }
            PredicateOp::Lt | PredicateOp::Lte | PredicateOp::Gt | PredicateOp::Gte => {
                // Default range estimate
                column_stats
                    .and_then(|s| s.histogram.as_ref())
                    .map(|_| 0.33)
                    .unwrap_or(0.33)
            }
            PredicateOp::In => 0.1,   // Assume small list
            PredicateOp::NotIn => 0.9, // Most rows match
            PredicateOp::ILike | PredicateOp::Regex => 0.2,
            PredicateOp::Exists => 0.5,
            PredicateOp::Contains | PredicateOp::ContainsAny => 0.1,
            PredicateOp::ContainsAll => 0.05,
            PredicateOp::Between => 0.25,
        }
    }

    fn estimate_comparison(
        &self,
        left: &IrExpression,
        op: ComparisonOp,
        _right: &IrExpression,
        component: &str,
    ) -> f64 {
        let column_stats = self.get_column_stats_from_expr(left, component);

        match op {
            ComparisonOp::Equal => column_stats
                .map(|s| 1.0 / s.distinct_values.max(1) as f64)
                .unwrap_or(0.1),
            ComparisonOp::NotEqual => {
                1.0 - column_stats
                    .map(|s| 1.0 / s.distinct_values.max(1) as f64)
                    .unwrap_or(0.1)
            }
            ComparisonOp::LessThan
            | ComparisonOp::LessThanOrEqual
            | ComparisonOp::GreaterThan
            | ComparisonOp::GreaterThanOrEqual => 0.33,
        }
    }

    fn get_column_stats(&self, component: &str, property: &str) -> Option<&ColumnStats> {
        self.stats
            .get(component)
            .and_then(|ts| ts.column_stats.get(property))
    }

    fn get_column_stats_from_expr<'a>(
        &'a self,
        expr: &IrExpression,
        component: &str,
    ) -> Option<&'a ColumnStats> {
        if let IrExpression::Property(prop) = expr {
            let property = if prop.path.is_empty() {
                String::new()
            } else {
                prop.path.join(".")
            };
            self.get_column_stats(component, &property)
        } else {
            None
        }
    }
}

/// Selects the best index for query execution.
#[derive(Debug)]
pub struct IndexSelector {
    /// Available indexes by component.
    indexes: HashMap<String, Vec<IndexInfo>>,
    /// Selectivity estimator.
    estimator: SelectivityEstimator,
    /// Cost model.
    cost_model: CostModel,
}

impl IndexSelector {
    /// Create a new index selector.
    pub fn new(indexes: HashMap<String, Vec<IndexInfo>>, estimator: SelectivityEstimator) -> Self {
        Self {
            indexes,
            estimator,
            cost_model: CostModel::default(),
        }
    }

    /// Set the cost model.
    pub fn with_cost_model(mut self, cost_model: CostModel) -> Self {
        self.cost_model = cost_model;
        self
    }

    /// Add indexes for a component.
    pub fn add_indexes(&mut self, component: impl Into<String>, indexes: Vec<IndexInfo>) {
        self.indexes.insert(component.into(), indexes);
    }

    /// Select the best index for a component filter.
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
            if let Some(selection) = self.evaluate_index(index, predicates, total_rows, &component.name) {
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
            Some(idx_selection)
                if idx_selection.cost.total_cost < scan_selection.cost.total_cost =>
            {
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
        component: &str,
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
            .map(|p| self.estimator.estimate(p, component))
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
        let pred_property = predicate.path.to_dotted();
        if pred_property != index.property {
            return false;
        }

        // Check if the operation is supported by this index type
        self.index_supports_op(index.index_type, &predicate.op)
    }

    fn index_supports_op(&self, index_type: IndexType, op: &PredicateOp) -> bool {
        match op {
            PredicateOp::Eq => index_type.supports_equality(),
            PredicateOp::Lt | PredicateOp::Lte | PredicateOp::Gt | PredicateOp::Gte => {
                index_type.supports_range()
            }
            PredicateOp::In => index_type.supports_in_list(),
            PredicateOp::Between => index_type.supports_range(),
            PredicateOp::Neq => false, // Generally not indexable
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

    /// Choose the best index type for a predicate (for index creation advice).
    pub fn recommend_index_type(&self, predicate: &Predicate, component: &str) -> IndexType {
        let selectivity = self.estimator.estimate(predicate, component);

        // Bitmap is better for low selectivity (many rows match, low cardinality)
        // B-tree is better for high selectivity (few rows match)
        match &predicate.op {
            PredicateOp::Eq => {
                if selectivity > 0.2 {
                    IndexType::Bitmap // Low cardinality, many duplicates
                } else {
                    IndexType::BTree // High cardinality
                }
            }
            PredicateOp::Lt
            | PredicateOp::Lte
            | PredicateOp::Gt
            | PredicateOp::Gte
            | PredicateOp::Between => IndexType::BTree, // Range queries need B-tree
            _ => IndexType::BTree, // Default to B-tree
        }
    }
}

/// Optimization rule that applies index selection to plans.
pub struct IndexSelectionRule {
    /// Index selector.
    selector: IndexSelector,
    /// Table statistics.
    stats: HashMap<String, TableStats>,
}

impl IndexSelectionRule {
    /// Create a new index selection rule.
    pub fn new(selector: IndexSelector, stats: HashMap<String, TableStats>) -> Self {
        Self { selector, stats }
    }

    /// Get row count for a component.
    fn get_row_count(&self, component: &str) -> f64 {
        self.stats
            .get(component)
            .map(|s| s.row_count as f64)
            .unwrap_or(10000.0)
    }
}

impl OptimizationRule for IndexSelectionRule {
    fn name(&self) -> &'static str {
        "IndexSelection"
    }

    fn is_applicable(&self, plan: &crate::plan::PlanSet) -> bool {
        // Applicable if there are any ComponentFilters
        has_component_filter(plan)
    }

    fn apply(&self, plan: crate::plan::PlanSet) -> Result<crate::plan::PlanSet, OptimizeError> {
        Ok(self.apply_recursive(plan))
    }
}

impl IndexSelectionRule {
    fn apply_recursive(&self, plan: crate::plan::PlanSet) -> crate::plan::PlanSet {
        use crate::plan::PlanSet;

        match plan {
            PlanSet::ComponentFilter {
                component,
                predicates,
            } => {
                let total_rows = self.get_row_count(&component.name);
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

            PlanSet::Intersect(sets) => PlanSet::Intersect(
                sets.into_iter()
                    .map(|s| Box::new(self.apply_recursive(*s)))
                    .collect(),
            ),

            PlanSet::Union(sets) => PlanSet::Union(
                sets.into_iter()
                    .map(|s| Box::new(self.apply_recursive(*s)))
                    .collect(),
            ),

            PlanSet::Except { left, right } => PlanSet::Except {
                left: Box::new(self.apply_recursive(*left)),
                right: Box::new(self.apply_recursive(*right)),
            },

            PlanSet::HasRelationship {
                direction,
                relationship_type,
                child_set,
            } => PlanSet::HasRelationship {
                direction,
                relationship_type,
                child_set: Box::new(self.apply_recursive(*child_set)),
            },

            PlanSet::AsOf { timestamp, inner } => PlanSet::AsOf {
                timestamp,
                inner: Box::new(self.apply_recursive(*inner)),
            },

            PlanSet::During { from, to, inner } => PlanSet::During {
                from,
                to,
                inner: Box::new(self.apply_recursive(*inner)),
            },

            PlanSet::OwnedBy { user_id, inner } => PlanSet::OwnedBy {
                user_id,
                inner: Box::new(self.apply_recursive(*inner)),
            },

            PlanSet::CreatedBy { user_id, inner } => PlanSet::CreatedBy {
                user_id,
                inner: Box::new(self.apply_recursive(*inner)),
            },

            PlanSet::Aggregate {
                source,
                selections,
                group_by,
            } => PlanSet::Aggregate {
                source: Box::new(self.apply_recursive(*source)),
                selections,
                group_by,
            },

            PlanSet::Filter { source, condition } => PlanSet::Filter {
                source: Box::new(self.apply_recursive(*source)),
                condition,
            },

            other => other,
        }
    }
}

/// Check if a plan contains any ComponentFilter nodes.
fn has_component_filter(plan: &crate::plan::PlanSet) -> bool {
    use crate::plan::PlanSet;

    match plan {
        PlanSet::ComponentFilter { .. } => true,
        PlanSet::Intersect(sets) | PlanSet::Union(sets) => {
            sets.iter().any(|s| has_component_filter(s))
        }
        PlanSet::Except { left, right } => has_component_filter(left) || has_component_filter(right),
        PlanSet::HasRelationship { child_set, .. } => has_component_filter(child_set),
        PlanSet::AsOf { inner, .. }
        | PlanSet::During { inner, .. }
        | PlanSet::OwnedBy { inner, .. }
        | PlanSet::CreatedBy { inner, .. } => has_component_filter(inner),
        PlanSet::Aggregate { source, .. } | PlanSet::Filter { source, .. } => {
            has_component_filter(source)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::ComponentRef;

    #[test]
    fn test_index_type_supports() {
        assert!(IndexType::BTree.supports_range());
        assert!(IndexType::BTree.supports_equality());
        assert!(IndexType::BTree.supports_prefix());

        assert!(!IndexType::Bitmap.supports_range());
        assert!(IndexType::Bitmap.supports_equality());
        assert!(!IndexType::Bitmap.supports_prefix());

        assert!(!IndexType::Hash.supports_range());
        assert!(IndexType::Hash.supports_equality());
        assert!(!IndexType::Hash.supports_prefix());

        assert!(!IndexType::TableScan.supports_range());
        assert!(!IndexType::TableScan.supports_equality());
    }

    #[test]
    fn test_index_info_new() {
        let info = IndexInfo::new("idx_x", "Position", "x", IndexType::BTree);
        assert_eq!(info.name, "idx_x");
        assert_eq!(info.component, "Position");
        assert_eq!(info.property, "x");
        assert_eq!(info.index_type, IndexType::BTree);
        assert!(!info.unique);
    }

    #[test]
    fn test_index_info_builder() {
        let stats = IndexStats::new(100, 10000);
        let info = IndexInfo::new("idx_x", "Position", "x", IndexType::BTree)
            .with_stats(stats)
            .unique()
            .with_cardinality(10000);

        assert!(info.unique);
        assert_eq!(info.cardinality, 10000);
        assert!(info.stats.is_some());
    }

    #[test]
    fn test_index_info_selectivity_unique() {
        let info = IndexInfo::new("idx_id", "Entity", "id", IndexType::BTree)
            .unique()
            .with_cardinality(10000);

        let selectivity = info.selectivity_for_equality();
        assert!((selectivity - 0.0001).abs() < 0.00001);
    }

    #[test]
    fn test_cost_model_default() {
        let model = CostModel::default();
        assert_eq!(model.page_read_cost, 1.0);
        assert_eq!(model.random_io_cost, 4.0);
    }

    #[test]
    fn test_cost_model_ssd() {
        let model = CostModel::ssd();
        assert!(model.random_io_cost < CostModel::default().random_io_cost);
    }

    #[test]
    fn test_access_cost_table_scan() {
        let model = CostModel::default();
        let cost = AccessCost::table_scan(10000.0, &model);

        assert_eq!(cost.estimated_rows, 10000.0);
        assert_eq!(cost.access_method, IndexType::TableScan);
        assert!(cost.index_name.is_none());
        assert!(cost.total_cost > 0.0);
    }

    #[test]
    fn test_access_cost_index_scan() {
        let model = CostModel::default();
        let index = IndexInfo::new("idx_x", "Position", "x", IndexType::BTree)
            .with_cardinality(10000);

        let cost = AccessCost::index_scan(&index, 0.01, 10000.0, &model);

        assert!((cost.estimated_rows - 100.0).abs() < 0.1);
        assert_eq!(cost.access_method, IndexType::BTree);
        assert_eq!(cost.index_name, Some("idx_x".to_string()));
    }

    #[test]
    fn test_access_cost_comparison() {
        let model = CostModel::default();
        let scan_cost = AccessCost::table_scan(10000.0, &model);

        let index = IndexInfo::new("idx", "Test", "id", IndexType::BTree)
            .unique()
            .with_cardinality(10000);
        let index_cost = AccessCost::index_scan(&index, 0.0001, 10000.0, &model);

        // Index should be cheaper for highly selective query
        assert!(index_cost.total_cost < scan_cost.total_cost);
    }

    #[test]
    fn test_selectivity_estimator_new() {
        let estimator = SelectivityEstimator::new();
        assert!(estimator.stats.is_empty());
    }

    #[test]
    fn test_selectivity_estimator_with_stats() {
        let mut stats = HashMap::new();
        let mut column_stats = HashMap::new();
        column_stats.insert("x".to_string(), ColumnStats::new(100, 0));
        stats.insert(
            "Position".to_string(),
            TableStats::new(10000).with_column_stats(column_stats),
        );

        let estimator = SelectivityEstimator::with_stats(stats);
        let pred = Predicate::eq("x", 50i64);
        let selectivity = estimator.estimate(&pred, "Position");

        assert!((selectivity - 0.01).abs() < 0.001);
    }

    #[test]
    fn test_selectivity_estimator_range() {
        let estimator = SelectivityEstimator::new();
        let pred = Predicate::gt("x", 0i64);
        let selectivity = estimator.estimate(&pred, "Position");

        // Default range selectivity
        assert!((selectivity - 0.33).abs() < 0.01);
    }

    #[test]
    fn test_index_selector_no_indexes() {
        let selector = IndexSelector::new(HashMap::new(), SelectivityEstimator::new());

        let component = ComponentRef::new("Position");
        let predicates = vec![Predicate::gt("x", 0i64)];
        let selection = selector.select_index(&component, &predicates, 10000.0);

        assert!(!selection.uses_index());
        assert_eq!(selection.access_method(), IndexType::TableScan);
    }

    #[test]
    fn test_index_selector_with_index() {
        // Use equality on a high-cardinality column for high selectivity
        let mut indexes = HashMap::new();
        let mut stats = HashMap::new();
        let mut col_stats = HashMap::new();
        col_stats.insert("x".to_string(), ColumnStats::new(10000, 0)); // 10k distinct = unique
        stats.insert(
            "Position".to_string(),
            TableStats::new(10000).with_column_stats(col_stats),
        );

        indexes.insert(
            "Position".to_string(),
            vec![IndexInfo::new("idx_x", "Position", "x", IndexType::BTree)
                .with_cardinality(10000)],
        );

        let selector = IndexSelector::new(indexes, SelectivityEstimator::with_stats(stats));

        let component = ComponentRef::new("Position");
        // Use equality which is highly selective (1/10000)
        let predicates = vec![Predicate::eq("x", 50i64)];
        let selection = selector.select_index(&component, &predicates, 10000.0);

        assert!(selection.uses_index());
        assert_eq!(selection.index_name(), Some("idx_x"));
    }

    #[test]
    fn test_index_selector_bitmap_for_equality() {
        let mut indexes = HashMap::new();
        indexes.insert(
            "Status".to_string(),
            vec![IndexInfo::new("idx_active", "Status", "active", IndexType::Bitmap)
                .with_cardinality(2)], // Low cardinality
        );

        let selector = IndexSelector::new(indexes, SelectivityEstimator::new());

        let component = ComponentRef::new("Status");
        let predicates = vec![Predicate::eq("active", true)];
        let selection = selector.select_index(&component, &predicates, 10000.0);

        assert!(selection.uses_index());
        assert_eq!(selection.access_method(), IndexType::Bitmap);
    }

    #[test]
    fn test_index_selector_residual_predicates() {
        // Use high-selectivity predicates so index is chosen
        let mut indexes = HashMap::new();
        let mut stats = HashMap::new();
        let mut col_stats = HashMap::new();
        col_stats.insert("x".to_string(), ColumnStats::new(10000, 0)); // Unique
        stats.insert(
            "Position".to_string(),
            TableStats::new(10000).with_column_stats(col_stats),
        );

        indexes.insert(
            "Position".to_string(),
            vec![IndexInfo::new("idx_x", "Position", "x", IndexType::BTree)
                .with_cardinality(10000)],
        );

        let selector = IndexSelector::new(indexes, SelectivityEstimator::with_stats(stats));

        let component = ComponentRef::new("Position");
        let predicates = vec![
            Predicate::eq("x", 50i64), // Can use index (highly selective)
            Predicate::gt("y", 0i64),  // Cannot use index (no index on y)
        ];
        let selection = selector.select_index(&component, &predicates, 10000.0);

        assert_eq!(selection.index_predicates.len(), 1);
        assert_eq!(selection.residual_predicates.len(), 1);
    }

    #[test]
    fn test_index_selector_recommend_btree_for_range() {
        let selector = IndexSelector::new(HashMap::new(), SelectivityEstimator::new());

        let pred = Predicate::gt("x", 0i64);
        let recommended = selector.recommend_index_type(&pred, "Position");

        assert_eq!(recommended, IndexType::BTree);
    }

    #[test]
    fn test_selectivity_expression_and() {
        let estimator = SelectivityEstimator::new();

        let expr = IrExpression::and(vec![
            IrExpression::compare(
                IrExpression::field("Position", "x"),
                ComparisonOp::GreaterThan,
                IrExpression::literal(0i64),
            ),
            IrExpression::compare(
                IrExpression::field("Position", "y"),
                ComparisonOp::GreaterThan,
                IrExpression::literal(0i64),
            ),
        ]);

        let selectivity = estimator.estimate_expression(&expr, "Position");
        // 0.33 * 0.33 ≈ 0.109
        assert!(selectivity < 0.15 && selectivity > 0.05);
    }

    #[test]
    fn test_selectivity_expression_or() {
        let estimator = SelectivityEstimator::new();

        let expr = IrExpression::or(vec![
            IrExpression::compare(
                IrExpression::field("Position", "x"),
                ComparisonOp::Equal,
                IrExpression::literal(0i64),
            ),
            IrExpression::compare(
                IrExpression::field("Position", "y"),
                ComparisonOp::Equal,
                IrExpression::literal(0i64),
            ),
        ]);

        let selectivity = estimator.estimate_expression(&expr, "Position");
        // P(A) + P(B) - P(A)*P(B) with default 0.1 each = 0.19
        assert!(selectivity > 0.15 && selectivity < 0.25);
    }

    #[test]
    fn test_selectivity_expression_boolean_literal() {
        let estimator = SelectivityEstimator::new();

        let true_expr = IrExpression::Literal(IrLiteral::Boolean(true));
        let false_expr = IrExpression::Literal(IrLiteral::Boolean(false));

        assert!((estimator.estimate_expression(&true_expr, "X") - 1.0).abs() < 0.001);
        assert!((estimator.estimate_expression(&false_expr, "X")).abs() < 0.001);
    }

    #[test]
    fn test_index_selection_rule() {
        use crate::plan::PlanSet;

        // Use high-selectivity scenario so index is chosen
        let mut indexes = HashMap::new();
        indexes.insert(
            "Position".to_string(),
            vec![IndexInfo::new("idx_x", "Position", "x", IndexType::BTree)
                .with_cardinality(10000)],
        );

        let mut col_stats = HashMap::new();
        col_stats.insert("x".to_string(), ColumnStats::new(10000, 0)); // Unique

        let mut stats = HashMap::new();
        stats.insert(
            "Position".to_string(),
            TableStats::new(10000).with_column_stats(col_stats.clone()),
        );

        let mut estimator_stats = HashMap::new();
        estimator_stats.insert(
            "Position".to_string(),
            TableStats::new(10000).with_column_stats(col_stats),
        );

        let selector = IndexSelector::new(indexes, SelectivityEstimator::with_stats(estimator_stats));
        let rule = IndexSelectionRule::new(selector, stats);

        let plan = PlanSet::ComponentFilter {
            component: ComponentRef::new("Position"),
            predicates: vec![Predicate::eq("x", 50i64)], // Highly selective equality
        };

        assert!(rule.is_applicable(&plan));

        let result = rule.apply(plan).unwrap();
        match result {
            PlanSet::IndexScan { index, .. } => {
                assert_eq!(index, Some("idx_x".to_string()));
            }
            _ => panic!("Expected IndexScan"),
        }
    }
}
