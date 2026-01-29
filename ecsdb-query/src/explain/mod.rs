//! Query plan explanation for debugging and performance analysis.
//!
//! This module provides EXPLAIN plan output that generates human-readable
//! text representations of query execution plans with cost estimates and
//! debug information.
//!
//! # Formats
//!
//! - **Text** - Simple one-line-per-node format
//! - **Tree** - Indented tree with cost/row estimates (default)
//! - **Json** - Structured JSON for programmatic use
//! - **Verbose** - All details including properties
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_query::explain::{explain, explain_json, ExplainOptions, ExplainFormat};
//! use ecsdb_query::plan::PlanSet;
//!
//! // Quick explain with default options
//! let output = explain(&plan);
//!
//! // JSON format for programmatic access
//! let json = explain_json(&plan);
//!
//! // Custom options
//! let options = ExplainOptions::new()
//!     .with_format(ExplainFormat::Verbose)
//!     .with_costs(true);
//! let output = ExplainPlan::new(options).explain(&plan);
//! ```

use std::fmt::Write;

use crate::plan::PlanSet;

// ============================================================================
// Explain Format
// ============================================================================

/// Output format options for explain output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExplainFormat {
    /// Simple text format (one line per node).
    Text,
    /// Tree format with indentation (default).
    #[default]
    Tree,
    /// JSON format for programmatic use.
    Json,
    /// Verbose format with all details.
    Verbose,
}

// ============================================================================
// Explain Options
// ============================================================================

/// Configuration options for explain output.
#[derive(Debug, Clone)]
pub struct ExplainOptions {
    /// Output format.
    pub format: ExplainFormat,
    /// Include cost estimates.
    pub costs: bool,
    /// Include timing information (for analyze).
    pub timing: bool,
    /// Include buffer usage statistics.
    pub buffers: bool,
    /// Include row count estimates.
    pub rows: bool,
    /// Include verbose details.
    pub verbose: bool,
    /// Actually execute the query (analyze mode).
    pub analyze: bool,
}

impl Default for ExplainOptions {
    fn default() -> Self {
        Self {
            format: ExplainFormat::Tree,
            costs: true,
            timing: false,
            buffers: false,
            rows: true,
            verbose: false,
            analyze: false,
        }
    }
}

impl ExplainOptions {
    /// Create new options with defaults.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the output format.
    pub fn with_format(mut self, format: ExplainFormat) -> Self {
        self.format = format;
        self
    }

    /// Enable or disable cost estimates.
    pub fn with_costs(mut self, costs: bool) -> Self {
        self.costs = costs;
        self
    }

    /// Enable or disable timing information.
    pub fn with_timing(mut self, timing: bool) -> Self {
        self.timing = timing;
        self
    }

    /// Enable or disable buffer statistics.
    pub fn with_buffers(mut self, buffers: bool) -> Self {
        self.buffers = buffers;
        self
    }

    /// Enable or disable row estimates.
    pub fn with_rows(mut self, rows: bool) -> Self {
        self.rows = rows;
        self
    }

    /// Enable or disable verbose output.
    pub fn with_verbose(mut self, verbose: bool) -> Self {
        self.verbose = verbose;
        self
    }

    /// Enable or disable analyze mode.
    pub fn with_analyze(mut self, analyze: bool) -> Self {
        self.analyze = analyze;
        self
    }

    /// Create options for text format.
    pub fn text() -> Self {
        Self::new().with_format(ExplainFormat::Text)
    }

    /// Create options for JSON format.
    pub fn json() -> Self {
        Self::new().with_format(ExplainFormat::Json)
    }

    /// Create options for verbose format.
    pub fn verbose() -> Self {
        Self::new().with_format(ExplainFormat::Verbose).with_verbose(true)
    }
}

// ============================================================================
// Explain Node
// ============================================================================

/// A node in the explain output tree.
#[derive(Debug, Clone)]
pub struct ExplainNode {
    /// Node type (e.g., "ComponentFilter", "IndexScan").
    pub node_type: String,
    /// Description of the operation.
    pub description: String,
    /// Estimated number of rows.
    pub estimated_rows: Option<f64>,
    /// Estimated cost.
    pub estimated_cost: Option<f64>,
    /// Actual rows (if analyzed).
    pub actual_rows: Option<u64>,
    /// Actual time in milliseconds (if analyzed).
    pub actual_time_ms: Option<f64>,
    /// Additional properties.
    pub properties: Vec<(String, String)>,
    /// Child nodes.
    pub children: Vec<ExplainNode>,
}

impl ExplainNode {
    /// Create a new explain node.
    pub fn new(node_type: impl Into<String>, description: impl Into<String>) -> Self {
        Self {
            node_type: node_type.into(),
            description: description.into(),
            estimated_rows: None,
            estimated_cost: None,
            actual_rows: None,
            actual_time_ms: None,
            properties: Vec::new(),
            children: Vec::new(),
        }
    }

    /// Set estimated rows.
    pub fn with_estimated_rows(mut self, rows: f64) -> Self {
        self.estimated_rows = Some(rows);
        self
    }

    /// Set estimated cost.
    pub fn with_estimated_cost(mut self, cost: f64) -> Self {
        self.estimated_cost = Some(cost);
        self
    }

    /// Set actual rows (for analyze).
    pub fn with_actual_rows(mut self, rows: u64) -> Self {
        self.actual_rows = Some(rows);
        self
    }

    /// Set actual time (for analyze).
    pub fn with_actual_time_ms(mut self, time: f64) -> Self {
        self.actual_time_ms = Some(time);
        self
    }

    /// Add a property.
    pub fn with_property(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.properties.push((key.into(), value.into()));
        self
    }

    /// Add a child node.
    pub fn with_child(mut self, child: ExplainNode) -> Self {
        self.children.push(child);
        self
    }

    /// Add a child node (mutable).
    pub fn add_child(&mut self, child: ExplainNode) {
        self.children.push(child);
    }

    /// Add a property (mutable).
    pub fn add_property(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.properties.push((key.into(), value.into()));
    }
}

// ============================================================================
// Explain Plan Generator
// ============================================================================

/// Explain plan generator.
///
/// Converts a `PlanSet` into an `ExplainNode` tree and formats it
/// according to the specified options.
pub struct ExplainPlan {
    options: ExplainOptions,
}

impl ExplainPlan {
    /// Create a new explain plan generator with the given options.
    pub fn new(options: ExplainOptions) -> Self {
        Self { options }
    }

    /// Generate explain output for a plan.
    pub fn explain(&self, plan: &PlanSet) -> String {
        let tree = self.build_tree(plan);
        self.format_tree(&tree)
    }

    /// Build the explain node tree from a plan.
    pub fn build_tree(&self, plan: &PlanSet) -> ExplainNode {
        match plan {
            PlanSet::Base => {
                ExplainNode::new("AllEntities", "Scan all entities")
                    .with_estimated_rows(10000.0)
                    .with_estimated_cost(1000.0)
            }

            PlanSet::IdScan(ids) => {
                let mut node = ExplainNode::new(
                    "IdScan",
                    format!("Lookup {} entity IDs", ids.len()),
                )
                .with_estimated_rows(ids.len() as f64)
                .with_estimated_cost(ids.len() as f64);

                if self.options.verbose && !ids.is_empty() {
                    let display_ids: Vec<_> = ids.iter().take(5).map(|id| id.to_string()).collect();
                    let suffix = if ids.len() > 5 {
                        format!("... ({} total)", ids.len())
                    } else {
                        String::new()
                    };
                    node = node.with_property("ids", format!("[{}]{}", display_ids.join(", "), suffix));
                }

                node
            }

            PlanSet::ComponentFilter { component, predicates } => {
                let mut node = ExplainNode::new(
                    "ComponentFilter",
                    format!("Filter on {}", component.name),
                )
                .with_estimated_rows(1000.0)
                .with_estimated_cost(100.0);

                if self.options.verbose {
                    for (i, pred) in predicates.iter().enumerate() {
                        node = node.with_property(
                            format!("predicate_{}", i),
                            format!("{:?}", pred),
                        );
                    }
                } else {
                    node = node.with_property(
                        "predicates",
                        format!("{} conditions", predicates.len()),
                    );
                }

                if let Some(alias) = &component.alias {
                    node = node.with_property("alias", alias.clone());
                }

                node
            }

            PlanSet::IndexScan {
                component,
                index,
                index_predicates,
                residual_predicates,
                estimated_cost,
            } => {
                let index_name = index.as_deref().unwrap_or("(table scan)");
                let mut node = ExplainNode::new(
                    "IndexScan",
                    format!("Scan {} using {}", component.name, index_name),
                )
                .with_estimated_cost(*estimated_cost);

                if let Some(idx) = index {
                    node = node.with_property("index", idx.clone());
                }

                node = node.with_property(
                    "index_cond",
                    format!("{} conditions", index_predicates.len()),
                );

                if !residual_predicates.is_empty() {
                    node = node.with_property(
                        "filter",
                        format!("{} residual conditions", residual_predicates.len()),
                    );
                }

                node
            }

            PlanSet::Union(children) => {
                let mut node = ExplainNode::new(
                    "Union",
                    format!("Union {} sources", children.len()),
                );

                for child in children {
                    node.add_child(self.build_tree(child));
                }

                node
            }

            PlanSet::Intersect(children) => {
                let mut node = ExplainNode::new(
                    "Intersect",
                    format!("Intersect {} sources", children.len()),
                );

                for child in children {
                    node.add_child(self.build_tree(child));
                }

                node
            }

            PlanSet::Except { left, right } => {
                ExplainNode::new("Except", "Exclude right from left")
                    .with_child(self.build_tree(left))
                    .with_child(self.build_tree(right))
            }

            PlanSet::HasRelationship {
                direction,
                relationship_type,
                child_set,
            } => {
                let rel_type = relationship_type.as_deref().unwrap_or("(any)");
                ExplainNode::new(
                    "RelationshipTraversal",
                    format!("Traverse {} {:?}", rel_type, direction),
                )
                .with_property("relationship", rel_type.to_string())
                .with_property("direction", format!("{:?}", direction))
                .with_child(self.build_tree(child_set))
            }

            PlanSet::AsOf { timestamp, inner } => {
                ExplainNode::new(
                    "TemporalAsOf",
                    format!("As of timestamp {}", timestamp),
                )
                .with_property("timestamp", timestamp.to_string())
                .with_child(self.build_tree(inner))
            }

            PlanSet::During { from, to, inner } => {
                ExplainNode::new(
                    "TemporalDuring",
                    format!("During {} to {}", from, to),
                )
                .with_property("from", from.to_string())
                .with_property("to", to.to_string())
                .with_child(self.build_tree(inner))
            }

            PlanSet::Aggregate {
                source,
                selections,
                group_by,
            } => {
                let mut node = ExplainNode::new(
                    "Aggregate",
                    format!(
                        "Aggregate {} selections{}",
                        selections.len(),
                        if group_by.is_empty() {
                            String::new()
                        } else {
                            format!(" grouped by {} keys", group_by.len())
                        }
                    ),
                );

                if self.options.verbose {
                    for (i, sel) in selections.iter().enumerate() {
                        node = node.with_property(
                            format!("select_{}", i),
                            format!("{:?}", sel),
                        );
                    }
                    for (i, gb) in group_by.iter().enumerate() {
                        node = node.with_property(
                            format!("group_by_{}", i),
                            format!("{:?}", gb),
                        );
                    }
                }

                node.with_child(self.build_tree(source))
            }

            PlanSet::OwnedBy { user_id, inner } => {
                ExplainNode::new("OwnedByFilter", format!("Filter by owner {}", user_id))
                    .with_property("user_id", user_id.to_string())
                    .with_child(self.build_tree(inner))
            }

            PlanSet::CreatedBy { user_id, inner } => {
                ExplainNode::new("CreatedByFilter", format!("Filter by creator {}", user_id))
                    .with_property("user_id", user_id.to_string())
                    .with_child(self.build_tree(inner))
            }

            PlanSet::Changed { from, to, components } => {
                let mut node = ExplainNode::new(
                    "ChangedFilter",
                    format!("Entities changed between {} and {}", from, to),
                )
                .with_property("from", from.to_string())
                .with_property("to", to.to_string());

                if let Some(comps) = components {
                    node = node.with_property("components", comps.join(", "));
                }

                node
            }

            PlanSet::Filter { source, condition } => {
                let mut node = ExplainNode::new("Filter", "Apply expression filter");

                if self.options.verbose {
                    node = node.with_property("condition", format!("{:?}", condition));
                }

                node.with_child(self.build_tree(source))
            }
        }
    }

    /// Format the explain tree according to options.
    fn format_tree(&self, root: &ExplainNode) -> String {
        match self.options.format {
            ExplainFormat::Text => self.format_text(root),
            ExplainFormat::Tree => self.format_tree_text(root, 0),
            ExplainFormat::Json => self.format_json(root),
            ExplainFormat::Verbose => self.format_verbose(root, 0),
        }
    }

    /// Format as simple text.
    fn format_text(&self, node: &ExplainNode) -> String {
        let mut output = String::new();
        self.format_text_recursive(node, &mut output, 0);
        output
    }

    fn format_text_recursive(&self, node: &ExplainNode, output: &mut String, depth: usize) {
        let indent = "  ".repeat(depth);
        writeln!(output, "{}{}", indent, node.description).unwrap();

        for child in &node.children {
            self.format_text_recursive(child, output, depth + 1);
        }
    }

    /// Format as indented tree.
    fn format_tree_text(&self, node: &ExplainNode, depth: usize) -> String {
        let mut output = String::new();
        let indent = "  ".repeat(depth);
        let prefix = if depth == 0 { "" } else { "-> " };

        // Node type line
        write!(output, "{}{}{}", indent, prefix, node.node_type).unwrap();

        // Cost/rows info
        if self.options.costs || self.options.rows {
            let mut parts = Vec::new();
            if self.options.costs {
                if let Some(cost) = node.estimated_cost {
                    parts.push(format!("cost={:.2}", cost));
                }
            }
            if self.options.rows {
                if let Some(rows) = node.estimated_rows {
                    parts.push(format!("rows={:.0}", rows));
                }
            }
            if !parts.is_empty() {
                write!(output, "  ({})", parts.join(" ")).unwrap();
            }
        }

        writeln!(output).unwrap();

        // Description
        writeln!(output, "{}     {}", indent, node.description).unwrap();

        // Properties
        for (key, value) in &node.properties {
            writeln!(output, "{}     {}: {}", indent, key, value).unwrap();
        }

        // Children
        for child in &node.children {
            output.push_str(&self.format_tree_text(child, depth + 1));
        }

        output
    }

    /// Format as JSON.
    fn format_json(&self, node: &ExplainNode) -> String {
        serde_json::to_string_pretty(&self.node_to_json(node))
            .unwrap_or_else(|_| "{}".to_string())
    }

    fn node_to_json(&self, node: &ExplainNode) -> serde_json::Value {
        let mut obj = serde_json::Map::new();

        obj.insert("nodeType".to_string(), serde_json::json!(node.node_type));
        obj.insert("description".to_string(), serde_json::json!(node.description));

        if let Some(cost) = node.estimated_cost {
            obj.insert("estimatedCost".to_string(), serde_json::json!(cost));
        }

        if let Some(rows) = node.estimated_rows {
            obj.insert("estimatedRows".to_string(), serde_json::json!(rows));
        }

        if let Some(actual) = node.actual_rows {
            obj.insert("actualRows".to_string(), serde_json::json!(actual));
        }

        if let Some(time) = node.actual_time_ms {
            obj.insert("actualTimeMs".to_string(), serde_json::json!(time));
        }

        if !node.properties.is_empty() {
            let props: serde_json::Map<_, _> = node
                .properties
                .iter()
                .map(|(k, v)| (k.clone(), serde_json::json!(v)))
                .collect();
            obj.insert("properties".to_string(), serde_json::Value::Object(props));
        }

        if !node.children.is_empty() {
            let children: Vec<_> = node
                .children
                .iter()
                .map(|c| self.node_to_json(c))
                .collect();
            obj.insert("children".to_string(), serde_json::Value::Array(children));
        }

        serde_json::Value::Object(obj)
    }

    /// Format as verbose output.
    fn format_verbose(&self, node: &ExplainNode, depth: usize) -> String {
        let mut output = String::new();
        let indent = "  ".repeat(depth);

        writeln!(output, "{}[{}]", indent, node.node_type).unwrap();
        writeln!(output, "{}  Description: {}", indent, node.description).unwrap();

        if let Some(cost) = node.estimated_cost {
            writeln!(output, "{}  Estimated Cost: {:.4}", indent, cost).unwrap();
        }

        if let Some(rows) = node.estimated_rows {
            writeln!(output, "{}  Estimated Rows: {:.0}", indent, rows).unwrap();
        }

        if let Some(actual) = node.actual_rows {
            writeln!(output, "{}  Actual Rows: {}", indent, actual).unwrap();
        }

        if let Some(time) = node.actual_time_ms {
            writeln!(output, "{}  Actual Time: {:.3}ms", indent, time).unwrap();
        }

        for (key, value) in &node.properties {
            writeln!(output, "{}  {}: {}", indent, key, value).unwrap();
        }

        for child in &node.children {
            output.push_str(&self.format_verbose(child, depth + 1));
        }

        output
    }
}

impl Default for ExplainPlan {
    fn default() -> Self {
        Self::new(ExplainOptions::default())
    }
}

// ============================================================================
// Convenience Functions
// ============================================================================

/// Generate explain output with default options.
pub fn explain(plan: &PlanSet) -> String {
    ExplainPlan::default().explain(plan)
}

/// Generate verbose explain output.
pub fn explain_verbose(plan: &PlanSet) -> String {
    ExplainPlan::new(ExplainOptions::verbose()).explain(plan)
}

/// Generate JSON explain output.
pub fn explain_json(plan: &PlanSet) -> String {
    ExplainPlan::new(ExplainOptions::json()).explain(plan)
}

/// Generate text explain output.
pub fn explain_text(plan: &PlanSet) -> String {
    ExplainPlan::new(ExplainOptions::text()).explain(plan)
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{ComponentRef, Predicate, PredicateOp, PredicateValue, PropertyPath, RelationshipDirection};
    use uuid::Uuid;

    // ========================================================================
    // ExplainFormat Tests
    // ========================================================================

    #[test]
    fn test_explain_format_default() {
        assert_eq!(ExplainFormat::default(), ExplainFormat::Tree);
    }

    // ========================================================================
    // ExplainOptions Tests
    // ========================================================================

    #[test]
    fn test_explain_options_default() {
        let options = ExplainOptions::default();
        assert_eq!(options.format, ExplainFormat::Tree);
        assert!(options.costs);
        assert!(!options.timing);
        assert!(!options.buffers);
        assert!(options.rows);
        assert!(!options.verbose);
        assert!(!options.analyze);
    }

    #[test]
    fn test_explain_options_builder() {
        let options = ExplainOptions::new()
            .with_format(ExplainFormat::Json)
            .with_costs(false)
            .with_timing(true)
            .with_verbose(true);

        assert_eq!(options.format, ExplainFormat::Json);
        assert!(!options.costs);
        assert!(options.timing);
        assert!(options.verbose);
    }

    #[test]
    fn test_explain_options_presets() {
        let text = ExplainOptions::text();
        assert_eq!(text.format, ExplainFormat::Text);

        let json = ExplainOptions::json();
        assert_eq!(json.format, ExplainFormat::Json);

        let verbose = ExplainOptions::verbose();
        assert_eq!(verbose.format, ExplainFormat::Verbose);
        assert!(verbose.verbose);
    }

    // ========================================================================
    // ExplainNode Tests
    // ========================================================================

    #[test]
    fn test_explain_node_new() {
        let node = ExplainNode::new("Test", "Test description");
        assert_eq!(node.node_type, "Test");
        assert_eq!(node.description, "Test description");
        assert!(node.estimated_rows.is_none());
        assert!(node.children.is_empty());
    }

    #[test]
    fn test_explain_node_builders() {
        let node = ExplainNode::new("Test", "Test")
            .with_estimated_rows(100.0)
            .with_estimated_cost(50.0)
            .with_property("key", "value")
            .with_child(ExplainNode::new("Child", "Child node"));

        assert_eq!(node.estimated_rows, Some(100.0));
        assert_eq!(node.estimated_cost, Some(50.0));
        assert_eq!(node.properties.len(), 1);
        assert_eq!(node.children.len(), 1);
    }

    #[test]
    fn test_explain_node_mutable_add() {
        let mut node = ExplainNode::new("Test", "Test");
        node.add_child(ExplainNode::new("Child1", "First"));
        node.add_child(ExplainNode::new("Child2", "Second"));
        node.add_property("key", "value");

        assert_eq!(node.children.len(), 2);
        assert_eq!(node.properties.len(), 1);
    }

    // ========================================================================
    // Simple Plan Explain Tests
    // ========================================================================

    #[test]
    fn test_explain_base() {
        let plan = PlanSet::Base;
        let output = explain(&plan);

        assert!(output.contains("AllEntities"));
        assert!(output.contains("Scan all entities"));
    }

    #[test]
    fn test_explain_id_scan() {
        let ids = vec![Uuid::new_v4(), Uuid::new_v4()];
        let plan = PlanSet::IdScan(ids);
        let output = explain(&plan);

        assert!(output.contains("IdScan"));
        assert!(output.contains("Lookup 2 entity IDs"));
    }

    #[test]
    fn test_explain_component_filter() {
        let plan = PlanSet::ComponentFilter {
            component: ComponentRef::new("Position"),
            predicates: vec![],
        };
        let output = explain(&plan);

        assert!(output.contains("ComponentFilter"));
        assert!(output.contains("Position"));
    }

    #[test]
    fn test_explain_component_filter_with_predicates() {
        let plan = PlanSet::ComponentFilter {
            component: ComponentRef::new("Position"),
            predicates: vec![
                Predicate {
                    path: PropertyPath::single("x"),
                    op: PredicateOp::Gt,
                    value: PredicateValue::Integer(10),
                },
            ],
        };
        let output = explain(&plan);

        assert!(output.contains("ComponentFilter"));
        assert!(output.contains("1 conditions"));
    }

    #[test]
    fn test_explain_index_scan() {
        let plan = PlanSet::IndexScan {
            component: ComponentRef::new("Velocity"),
            index: Some("idx_velocity".to_string()),
            index_predicates: vec![],
            residual_predicates: vec![],
            estimated_cost: 42.5,
        };
        let output = explain(&plan);

        assert!(output.contains("IndexScan"));
        assert!(output.contains("idx_velocity"));
        assert!(output.contains("42.5") || output.contains("42.50"));
    }

    // ========================================================================
    // Set Operation Tests
    // ========================================================================

    #[test]
    fn test_explain_union() {
        let plan = PlanSet::Union(vec![
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("A"),
                predicates: vec![],
            }),
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("B"),
                predicates: vec![],
            }),
        ]);
        let output = explain(&plan);

        assert!(output.contains("Union"));
        assert!(output.contains("2 sources"));
        assert!(output.contains("A"));
        assert!(output.contains("B"));
    }

    #[test]
    fn test_explain_intersect() {
        let plan = PlanSet::Intersect(vec![
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("Position"),
                predicates: vec![],
            }),
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("Velocity"),
                predicates: vec![],
            }),
        ]);
        let output = explain(&plan);

        assert!(output.contains("Intersect"));
        assert!(output.contains("Position"));
        assert!(output.contains("Velocity"));
    }

    #[test]
    fn test_explain_except() {
        let plan = PlanSet::Except {
            left: Box::new(PlanSet::Base),
            right: Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("Inactive"),
                predicates: vec![],
            }),
        };
        let output = explain(&plan);

        assert!(output.contains("Except"));
        assert!(output.contains("Exclude right from left"));
    }

    // ========================================================================
    // Temporal Tests
    // ========================================================================

    #[test]
    fn test_explain_as_of() {
        let plan = PlanSet::AsOf {
            timestamp: 1700000000000,
            inner: Box::new(PlanSet::Base),
        };
        let output = explain(&plan);

        assert!(output.contains("TemporalAsOf"));
        assert!(output.contains("1700000000000"));
    }

    #[test]
    fn test_explain_during() {
        let plan = PlanSet::During {
            from: 1700000000000,
            to: 1700100000000,
            inner: Box::new(PlanSet::Base),
        };
        let output = explain(&plan);

        assert!(output.contains("TemporalDuring"));
        assert!(output.contains("1700000000000"));
        assert!(output.contains("1700100000000"));
    }

    #[test]
    fn test_explain_changed() {
        let plan = PlanSet::Changed {
            from: 1700000000000,
            to: 1700100000000,
            components: Some(vec!["Position".to_string()]),
        };
        let output = explain(&plan);

        assert!(output.contains("ChangedFilter"));
        assert!(output.contains("Position"));
    }

    // ========================================================================
    // Relationship Tests
    // ========================================================================

    #[test]
    fn test_explain_has_relationship() {
        let plan = PlanSet::HasRelationship {
            direction: RelationshipDirection::Parent,
            relationship_type: Some("follows".to_string()),
            child_set: Box::new(PlanSet::Base),
        };
        let output = explain(&plan);

        assert!(output.contains("RelationshipTraversal"));
        assert!(output.contains("follows"));
        assert!(output.contains("Parent"));
    }

    // ========================================================================
    // Filter Tests
    // ========================================================================

    #[test]
    fn test_explain_owned_by() {
        let user_id = Uuid::new_v4();
        let plan = PlanSet::OwnedBy {
            user_id,
            inner: Box::new(PlanSet::Base),
        };
        let output = explain(&plan);

        assert!(output.contains("OwnedByFilter"));
        assert!(output.contains(&user_id.to_string()));
    }

    #[test]
    fn test_explain_created_by() {
        let user_id = Uuid::new_v4();
        let plan = PlanSet::CreatedBy {
            user_id,
            inner: Box::new(PlanSet::Base),
        };
        let output = explain(&plan);

        assert!(output.contains("CreatedByFilter"));
    }

    // ========================================================================
    // Aggregate Tests
    // ========================================================================

    #[test]
    fn test_explain_aggregate() {
        let plan = PlanSet::Aggregate {
            source: Box::new(PlanSet::Base),
            selections: vec![],
            group_by: vec![],
        };
        let output = explain(&plan);

        assert!(output.contains("Aggregate"));
    }

    // ========================================================================
    // Format Tests
    // ========================================================================

    #[test]
    fn test_explain_json_format() {
        let plan = PlanSet::Base;
        let output = explain_json(&plan);

        let parsed: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(parsed["nodeType"], "AllEntities");
        assert!(parsed["estimatedRows"].as_f64().is_some());
    }

    #[test]
    fn test_explain_json_nested() {
        let plan = PlanSet::Intersect(vec![
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("A"),
                predicates: vec![],
            }),
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("B"),
                predicates: vec![],
            }),
        ]);
        let output = explain_json(&plan);

        let parsed: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(parsed["nodeType"], "Intersect");
        assert!(parsed["children"].is_array());
        assert_eq!(parsed["children"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn test_explain_text_format() {
        let plan = PlanSet::Base;
        let output = explain_text(&plan);

        assert!(output.contains("Scan all entities"));
        assert!(!output.contains("AllEntities")); // Text format doesn't include node type
    }

    #[test]
    fn test_explain_verbose_format() {
        let plan = PlanSet::Base;
        let output = explain_verbose(&plan);

        assert!(output.contains("[AllEntities]"));
        assert!(output.contains("Description:"));
        assert!(output.contains("Estimated Cost:"));
        assert!(output.contains("Estimated Rows:"));
    }

    #[test]
    fn test_explain_tree_with_costs() {
        let options = ExplainOptions::new().with_costs(true).with_rows(true);
        let explainer = ExplainPlan::new(options);

        let plan = PlanSet::IndexScan {
            component: ComponentRef::new("Test"),
            index: Some("idx_test".to_string()),
            index_predicates: vec![],
            residual_predicates: vec![],
            estimated_cost: 42.5,
        };
        let output = explainer.explain(&plan);

        assert!(output.contains("cost=42.50"));
    }

    #[test]
    fn test_explain_tree_without_costs() {
        let options = ExplainOptions::new().with_costs(false).with_rows(false);
        let explainer = ExplainPlan::new(options);

        let plan = PlanSet::IndexScan {
            component: ComponentRef::new("Test"),
            index: Some("idx_test".to_string()),
            index_predicates: vec![],
            residual_predicates: vec![],
            estimated_cost: 42.5,
        };
        let output = explainer.explain(&plan);

        assert!(!output.contains("cost="));
        assert!(!output.contains("rows="));
    }

    // ========================================================================
    // Deeply Nested Plan Tests
    // ========================================================================

    #[test]
    fn test_explain_deeply_nested() {
        let plan = PlanSet::AsOf {
            timestamp: 1700000000000,
            inner: Box::new(PlanSet::Intersect(vec![
                Box::new(PlanSet::ComponentFilter {
                    component: ComponentRef::new("Position"),
                    predicates: vec![],
                }),
                Box::new(PlanSet::HasRelationship {
                    direction: RelationshipDirection::Parent,
                    relationship_type: Some("owns".to_string()),
                    child_set: Box::new(PlanSet::ComponentFilter {
                        component: ComponentRef::new("Item"),
                        predicates: vec![],
                    }),
                }),
            ])),
        };
        let output = explain(&plan);

        assert!(output.contains("TemporalAsOf"));
        assert!(output.contains("Intersect"));
        assert!(output.contains("Position"));
        assert!(output.contains("RelationshipTraversal"));
        assert!(output.contains("owns"));
        assert!(output.contains("Item"));
    }

    // ========================================================================
    // Convenience Function Tests
    // ========================================================================

    #[test]
    fn test_explain_default() {
        let plan = PlanSet::Base;
        let output = explain(&plan);

        // Default is Tree format
        assert!(output.contains("AllEntities"));
        assert!(output.contains("cost="));
    }
}
