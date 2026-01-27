//! # ecsdb-query
//!
//! JSON query language parser for ECSdb, implementing the Nebula.Queries
//! specification. This crate provides:
//!
//! - `QueryAst` - Abstract syntax tree representation of queries
//! - `parse()` - Entry point for parsing JSON queries
//! - `validate()` - Semantic validation against schema
//! - Error types with detailed location information
//!
//! ## Example
//!
//! ```rust,ignore
//! use ecsdb_query::{parse, QueryAst};
//!
//! let json = r#"{
//!     "Position": {
//!         "x": { "$gt": 0 }
//!     }
//! }"#;
//!
//! let ast = parse(json)?;
//! ```

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod ast;
pub mod error;
pub mod parser;
pub mod validation;

pub use ast::{
    AggregateOp, AggregateSpec, AstVisitor, CompareOp, ComponentPredicate, GroupByExpr,
    HavingClause, HavingCondition, OrderByExpr, PropertyPath, PropertyPredicate, QueryAst,
    Selection, SortDirection, ValueType, walk_ast,
};
pub use error::{
    ApiError, Location, ParseError, ParseErrorKind, ToApiError, ValidationError,
    ValidationErrorCode, json_type_name,
};
pub use parser::parse;
pub use validation::validate;
