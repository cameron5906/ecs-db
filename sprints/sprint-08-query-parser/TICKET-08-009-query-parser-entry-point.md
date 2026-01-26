# TICKET-08-009: Query Parser Entry Point

## Metadata
- **Sprint:** 08
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-08-004, TICKET-08-005, TICKET-08-006, TICKET-08-007, TICKET-08-008, TICKET-08-010
- **Blocks:** TICKET-09-003

## Description
Implement the unified query parser entry point that orchestrates all the individual scope parsers. The `parse()` function accepts a JSON string and returns a fully-constructed `QueryAst`. This function handles JSON parsing, detects the query structure, and delegates to the appropriate sub-parsers while managing error aggregation and context tracking.

## Acceptance Criteria
- [ ] `parse(json: &str) -> Result<QueryAst, ParseError>` function
- [ ] `parse_value(value: &Value) -> Result<QueryAst, ParseError>` for pre-parsed JSON
- [ ] Proper handling of temporal operators at root level
- [ ] Proper handling of aggregate operators at root level
- [ ] JSON syntax error handling with position information
- [ ] Support for query options (e.g., strict mode)
- [ ] Comprehensive error messages for all failure modes

## Technical Details

### Data Structures
```rust
// ecsdb-query/src/parser/mod.rs

mod root;
mod component;
mod property;
mod temporal;
mod aggregate;

pub use root::ParseContext;

use serde_json::Value;
use crate::ast::QueryAst;
use crate::error::{ParseError, ParseErrorKind, Location};

/// Configuration options for query parsing
#[derive(Debug, Clone, Default)]
pub struct ParseOptions {
    /// Enable strict mode (reject unknown keys)
    pub strict: bool,
    /// Maximum query depth to prevent stack overflow
    pub max_depth: Option<usize>,
    /// Allow empty queries (returns QueryAst::All)
    pub allow_empty: bool,
}

impl ParseOptions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn strict() -> Self {
        Self {
            strict: true,
            ..Default::default()
        }
    }

    pub fn with_max_depth(mut self, depth: usize) -> Self {
        self.max_depth = Some(depth);
        self
    }
}

/// Parse a JSON string into a QueryAst
///
/// This is the main entry point for query parsing. It handles JSON syntax
/// errors and delegates to the appropriate scope parsers based on the
/// query structure.
///
/// # Examples
///
/// ```rust
/// use ecsdb_query::parse;
///
/// // Simple component query
/// let ast = parse(r#"{ "Position": { "x": { "$gt": 0 } } }"#)?;
///
/// // Temporal query
/// let ast = parse(r#"{
///     "$asOf": "2024-01-01T00:00:00Z",
///     "Health": { "value": { "$gt": 50 } }
/// }"#)?;
///
/// // Aggregate query
/// let ast = parse(r#"{
///     "$aggregate": {
///         "select": [{ "$count": true }]
///     },
///     "Position": true
/// }"#)?;
/// ```
pub fn parse(json: &str) -> Result<QueryAst, ParseError> {
    parse_with_options(json, &ParseOptions::default())
}

/// Parse a JSON string with custom options
pub fn parse_with_options(json: &str, options: &ParseOptions) -> Result<QueryAst, ParseError> {
    let value: Value = serde_json::from_str(json).map_err(|e| {
        ParseError::new(
            ParseErrorKind::JsonSyntax {
                message: e.to_string(),
                line: e.line(),
                column: e.column(),
            },
            Location::Position {
                line: e.line(),
                column: e.column(),
            },
        )
    })?;

    parse_value_with_options(&value, options)
}

/// Parse a pre-parsed JSON Value into a QueryAst
pub fn parse_value(value: &Value) -> Result<QueryAst, ParseError> {
    parse_value_with_options(value, &ParseOptions::default())
}

/// Parse a pre-parsed JSON Value with custom options
pub fn parse_value_with_options(
    value: &Value,
    options: &ParseOptions,
) -> Result<QueryAst, ParseError> {
    let ctx = ParseContext::new();
    parse_root(value, &ctx, options, 0)
}

/// Internal root parsing with depth tracking
fn parse_root(
    value: &Value,
    ctx: &ParseContext,
    options: &ParseOptions,
    depth: usize,
) -> Result<QueryAst, ParseError> {
    if let Some(max_depth) = options.max_depth {
        if depth > max_depth {
            return Err(ctx.error(ParseErrorKind::MaxDepthExceeded {
                max: max_depth,
                hint: Some("consider simplifying the query or increasing max_depth".to_string()),
            }));
        }
    }

    match value {
        Value::Object(map) => {
            if map.is_empty() {
                if options.allow_empty {
                    return Ok(QueryAst::All);
                } else if options.strict {
                    return Err(ctx.error(ParseErrorKind::EmptyQuery));
                } else {
                    return Ok(QueryAst::All);
                }
            }

            if temporal::has_temporal_operator(map) {
                return temporal::parse_temporal_operators(map, ctx);
            }

            if aggregate::has_aggregate_operator(map) {
                return aggregate::parse_aggregate_operator(map, ctx);
            }

            root::parse_root_scope(value, ctx)
        }
        Value::Null => {
            if options.strict {
                Err(ctx.error(ParseErrorKind::NullQuery))
            } else {
                Ok(QueryAst::All)
            }
        }
        Value::Array(_) => Err(ctx.error(ParseErrorKind::ExpectedObject {
            found: "array".to_string(),
        })),
        _ => Err(ctx.error(ParseErrorKind::ExpectedObject {
            found: value_type_name(value).to_string(),
        })),
    }
}

fn value_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// Utility function to check if a query contains temporal operators
pub fn has_temporal_operators(ast: &QueryAst) -> bool {
    match ast {
        QueryAst::AsOf { .. } | QueryAst::During { .. } | QueryAst::Changed { .. } => true,
        QueryAst::And(children) | QueryAst::Or(children) => {
            children.iter().any(has_temporal_operators)
        }
        QueryAst::Not(inner) => has_temporal_operators(inner),
        QueryAst::HasChild { query, .. } | QueryAst::HasParent { query, .. } => {
            has_temporal_operators(query)
        }
        QueryAst::Aggregate { source, .. } => has_temporal_operators(source),
        _ => false,
    }
}

/// Utility function to check if a query contains aggregate operators
pub fn has_aggregate_operators(ast: &QueryAst) -> bool {
    matches!(ast, QueryAst::Aggregate { .. })
}

/// Utility function to get all component names referenced in a query
pub fn get_referenced_components(ast: &QueryAst) -> Vec<String> {
    let mut components = Vec::new();
    collect_components(ast, &mut components);
    components.sort();
    components.dedup();
    components
}

fn collect_components(ast: &QueryAst, components: &mut Vec<String>) {
    match ast {
        QueryAst::Component { name, .. } => {
            components.push(name.clone());
        }
        QueryAst::And(children) | QueryAst::Or(children) => {
            for child in children {
                collect_components(child, components);
            }
        }
        QueryAst::Not(inner) => collect_components(inner, components),
        QueryAst::HasChild { query, .. } | QueryAst::HasParent { query, .. } => {
            collect_components(query, components);
        }
        QueryAst::AsOf { query, .. } | QueryAst::During { query, .. } => {
            collect_components(query, components);
        }
        QueryAst::Aggregate { source, .. } => collect_components(source, components),
        QueryAst::Changed { components: comps, .. } => {
            if let Some(c) = comps {
                components.extend(c.iter().cloned());
            }
        }
        _ => {}
    }
}
```

### Interfaces/Traits
```rust
// Public API surface in lib.rs

pub use parser::{
    parse,
    parse_value,
    parse_with_options,
    parse_value_with_options,
    ParseOptions,
    has_temporal_operators,
    has_aggregate_operators,
    get_referenced_components,
};

/// Query parsing result type alias
pub type ParseResult = Result<QueryAst, ParseError>;

/// Trait for types that can be parsed into QueryAst
pub trait Parseable {
    fn parse_query(&self) -> ParseResult;
}

impl Parseable for str {
    fn parse_query(&self) -> ParseResult {
        parse(self)
    }
}

impl Parseable for String {
    fn parse_query(&self) -> ParseResult {
        parse(self)
    }
}

impl Parseable for Value {
    fn parse_query(&self) -> ParseResult {
        parse_value(self)
    }
}

/// Extension trait for serde_json::Value
pub trait QueryValueExt {
    fn as_query(&self) -> ParseResult;
}

impl QueryValueExt for Value {
    fn as_query(&self) -> ParseResult {
        parse_value(self)
    }
}
```

### Implementation Notes
- JSON parsing errors include line and column information
- Temporal and aggregate operators are detected first at the root level
- Depth tracking prevents stack overflow on maliciously deep queries
- Strict mode provides additional validation for production use
- Component collection is useful for validation and planning
- The parser is designed to be stateless and thread-safe
- All functions are `Send + Sync` for async compatibility

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-query/src/parser/mod.rs` | Modify | Complete parser entry point |
| `ecsdb-query/src/lib.rs` | Modify | Export public API |

## Testing Requirements
- [ ] Unit tests for parse() with valid queries
- [ ] Tests for JSON syntax error handling
- [ ] Tests for ParseOptions (strict mode, max depth)
- [ ] Tests for temporal operator detection
- [ ] Tests for aggregate operator detection
- [ ] Tests for component name collection
- [ ] Integration tests with all query types
- [ ] Fuzz testing for malformed input

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for public types
- [ ] Code reviewed
