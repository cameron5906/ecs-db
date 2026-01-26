# TICKET-09-011: Explain Plan Output

## Priority: P2 (Medium)
## Story Points: 2
## Component: Query Planner
## Dependencies: TICKET-09-001, TICKET-09-009

## Description

Implement EXPLAIN plan output that provides a human-readable text representation of query execution plans with cost estimates and debug information. This is essential for query debugging, performance tuning, and understanding optimizer decisions.

## Technical Details

### Explain Plan Implementation

```rust
// ecsdb-query/src/explain/mod.rs

use std::fmt::{self, Write};

use crate::plan::PlanSet;
use crate::optimize::index_select::AccessCost;

/// Format options for explain output
#[derive(Debug, Clone, Copy)]
pub enum ExplainFormat {
    /// Simple text format
    Text,
    /// Tree format with indentation
    Tree,
    /// JSON format
    Json,
    /// Verbose format with all details
    Verbose,
}

impl Default for ExplainFormat {
    fn default() -> Self {
        ExplainFormat::Tree
    }
}

/// Options for explain output
#[derive(Debug, Clone)]
pub struct ExplainOptions {
    /// Output format
    pub format: ExplainFormat,
    /// Include cost estimates
    pub costs: bool,
    /// Include timing information
    pub timing: bool,
    /// Include buffer usage
    pub buffers: bool,
    /// Include row count estimates
    pub rows: bool,
    /// Include verbose details
    pub verbose: bool,
    /// Analyze (actually execute)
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
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_format(mut self, format: ExplainFormat) -> Self {
        self.format = format;
        self
    }

    pub fn with_costs(mut self, costs: bool) -> Self {
        self.costs = costs;
        self
    }

    pub fn with_verbose(mut self, verbose: bool) -> Self {
        self.verbose = verbose;
        self
    }

    pub fn with_analyze(mut self, analyze: bool) -> Self {
        self.analyze = analyze;
        self
    }
}

/// Node in the explain output
#[derive(Debug, Clone)]
pub struct ExplainNode {
    /// Node type (e.g., "ComponentFilter", "IndexScan")
    pub node_type: String,
    /// Description of the operation
    pub description: String,
    /// Estimated rows
    pub estimated_rows: Option<f64>,
    /// Estimated cost
    pub estimated_cost: Option<f64>,
    /// Actual rows (if analyzed)
    pub actual_rows: Option<u64>,
    /// Actual time in ms (if analyzed)
    pub actual_time_ms: Option<f64>,
    /// Additional properties
    pub properties: Vec<(String, String)>,
    /// Child nodes
    pub children: Vec<ExplainNode>,
}

impl ExplainNode {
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

    pub fn with_estimated_rows(mut self, rows: f64) -> Self {
        self.estimated_rows = Some(rows);
        self
    }

    pub fn with_estimated_cost(mut self, cost: f64) -> Self {
        self.estimated_cost = Some(cost);
        self
    }

    pub fn with_property(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.properties.push((key.into(), value.into()));
        self
    }

    pub fn with_child(mut self, child: ExplainNode) -> Self {
        self.children.push(child);
        self
    }

    pub fn add_child(&mut self, child: ExplainNode) {
        self.children.push(child);
    }
}

/// Explain plan generator
pub struct ExplainPlan {
    options: ExplainOptions,
}

impl ExplainPlan {
    pub fn new(options: ExplainOptions) -> Self {
        Self { options }
    }

    /// Generate explain output for a plan
    pub fn explain(&self, plan: &PlanSet) -> String {
        let tree = self.build_tree(plan);
        self.format_tree(&tree)
    }

    /// Build explain tree from plan
    fn build_tree(&self, plan: &PlanSet) -> ExplainNode {
        match plan {
            PlanSet::Base => {
                ExplainNode::new("AllEntities", "Scan all entities")
                    .with_estimated_rows(10000.0)
            }

            PlanSet::IdScan(ids) => {
                ExplainNode::new("IdScan", format!("Lookup {} entity IDs", ids.len()))
                    .with_estimated_rows(ids.len() as f64)
                    .with_estimated_cost(ids.len() as f64)
                    .with_property("ids", format!("{:?}", ids))
            }

            PlanSet::ComponentFilter { component, predicates } => {
                let mut node = ExplainNode::new(
                    "ComponentFilter",
                    format!("Filter on {}", component.name),
                );

                if self.options.verbose {
                    for (i, pred) in predicates.iter().enumerate() {
                        node = node.with_property(
                            format!("predicate_{}", i),
                            format!("{:?}", pred.expr),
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
                let mut node = ExplainNode::new(
                    "IndexScan",
                    format!(
                        "Index scan on {} using {}",
                        component.name,
                        index.as_deref().unwrap_or("(none)")
                    ),
                );

                node = node.with_estimated_cost(*estimated_cost);

                if let Some(idx_name) = index {
                    node = node.with_property("index", idx_name.clone());
                }

                node = node.with_property(
                    "index_cond",
                    format!("{} conditions", index_predicates.len()),
                );

                if !residual_predicates.is_empty() {
                    node = node.with_property(
                        "filter",
                        format!("{} conditions", residual_predicates.len()),
                    );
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
                ExplainNode::new(
                    "RelationshipTraversal",
                    format!("Traverse {} {:?}", relationship_type, direction),
                )
                .with_property("relationship", relationship_type.clone())
                .with_property("direction", format!("{:?}", direction))
                .with_child(self.build_tree(child_set))
            }

            PlanSet::RelationshipJoin {
                direction,
                relationship_type,
                child_set,
                strategy,
                use_index,
                estimated_cost,
            } => {
                ExplainNode::new(
                    "RelationshipJoin",
                    format!(
                        "{:?} join on {} {:?}",
                        strategy, relationship_type, direction
                    ),
                )
                .with_estimated_cost(*estimated_cost)
                .with_property("strategy", format!("{:?}", strategy))
                .with_property("use_index", format!("{}", use_index))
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
                }

                node.with_child(self.build_tree(source))
            }

            _ => ExplainNode::new("Unknown", format!("{:?}", plan)),
        }
    }

    /// Format the explain tree according to options
    fn format_tree(&self, root: &ExplainNode) -> String {
        match self.options.format {
            ExplainFormat::Text => self.format_text(root),
            ExplainFormat::Tree => self.format_tree_text(root, 0),
            ExplainFormat::Json => self.format_json(root),
            ExplainFormat::Verbose => self.format_verbose(root, 0),
        }
    }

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

    fn format_tree_text(&self, node: &ExplainNode, depth: usize) -> String {
        let mut output = String::new();
        let indent = "  ".repeat(depth);
        let prefix = if depth == 0 { "" } else { "-> " };

        // Main line
        write!(output, "{}{}{}", indent, prefix, node.node_type).unwrap();

        if self.options.costs {
            if let Some(cost) = node.estimated_cost {
                write!(output, "  (cost={:.2}", cost).unwrap();
                if let Some(rows) = node.estimated_rows {
                    write!(output, " rows={:.0}", rows).unwrap();
                }
                write!(output, ")").unwrap();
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

        if !node.properties.is_empty() {
            let props: serde_json::Map<_, _> = node.properties
                .iter()
                .map(|(k, v)| (k.clone(), serde_json::json!(v)))
                .collect();
            obj.insert("properties".to_string(), serde_json::Value::Object(props));
        }

        if !node.children.is_empty() {
            let children: Vec<_> = node.children
                .iter()
                .map(|c| self.node_to_json(c))
                .collect();
            obj.insert("children".to_string(), serde_json::Value::Array(children));
        }

        serde_json::Value::Object(obj)
    }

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

/// Convenience function for quick explain
pub fn explain(plan: &PlanSet) -> String {
    ExplainPlan::new(ExplainOptions::default()).explain(plan)
}

/// Convenience function for verbose explain
pub fn explain_verbose(plan: &PlanSet) -> String {
    ExplainPlan::new(ExplainOptions::default().with_verbose(true)).explain(plan)
}

/// Convenience function for JSON explain
pub fn explain_json(plan: &PlanSet) -> String {
    ExplainPlan::new(ExplainOptions::default().with_format(ExplainFormat::Json)).explain(plan)
}
```

## Files to Create/Modify

| File | Action | Description |
|------|--------|-------------|
| `ecsdb-query/src/explain/mod.rs` | Create | Explain plan implementation |
| `ecsdb-query/src/lib.rs` | Modify | Export explain module |

## Acceptance Criteria

1. Text format explain output
2. Tree format with indentation
3. JSON format for programmatic use
4. Verbose format with all details
5. Cost estimates included when available
6. Row estimates included when available
7. Properties for each node type
8. Recursive handling of child nodes

## Example Output

### Tree Format
```
ComponentFilter  (cost=125.00 rows=1000)
     Filter on Position
     predicates: 2 conditions
  -> IndexScan  (cost=50.00 rows=500)
       Index scan on Velocity using idx_velocity_magnitude
       index: idx_velocity_magnitude
       index_cond: 1 conditions
```

### JSON Format
```json
{
  "nodeType": "Intersect",
  "description": "Intersect 2 sources",
  "children": [
    {
      "nodeType": "ComponentFilter",
      "description": "Filter on Position",
      "estimatedCost": 100.0,
      "estimatedRows": 1000.0,
      "properties": {
        "predicates": "2 conditions"
      }
    }
  ]
}
```

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_simple_explain() {
        let plan = PlanSet::ComponentFilter {
            component: ComponentRef::new("Position"),
            predicates: vec![],
        };

        let output = explain(&plan);
        assert!(output.contains("ComponentFilter"));
        assert!(output.contains("Position"));
    }

    #[test]
    fn test_explain_json() {
        let plan = PlanSet::Base;

        let output = explain_json(&plan);
        let parsed: serde_json::Value = serde_json::from_str(&output).unwrap();

        assert_eq!(parsed["nodeType"], "AllEntities");
    }

    #[test]
    fn test_nested_explain() {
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

        let output = explain(&plan);
        assert!(output.contains("Intersect"));
        assert!(output.contains("A"));
        assert!(output.contains("B"));
    }

    #[test]
    fn test_explain_with_costs() {
        let options = ExplainOptions::new().with_costs(true);
        let explainer = ExplainPlan::new(options);

        let plan = PlanSet::IndexScan {
            component: ComponentRef::new("Test"),
            index: Some("idx_test".to_string()),
            index_predicates: vec![],
            residual_predicates: vec![],
            estimated_cost: 42.5,
        };

        let output = explainer.explain(&plan);
        assert!(output.contains("42.5") || output.contains("42.50"));
    }

    #[test]
    fn test_verbose_format() {
        let output = explain_verbose(&PlanSet::Base);
        assert!(output.contains("Description:"));
    }
}
```

## Performance Considerations

- String building uses Write trait for efficiency
- JSON serialization uses serde
- Tree building is single-pass

## Notes

- Essential for query debugging
- Used by query analyzer tools
- Consider ANALYZE for actual execution stats
- Format matches PostgreSQL-style output
