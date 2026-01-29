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
//! ```rust
//! use ecsdb_query::{parse, QueryAst};
//!
//! // Parse a simple component query
//! let ast = parse(r#"{"Position": {}}"#).unwrap();
//!
//! // Parse a query with logical operators
//! let ast = parse(r#"{"$and": [{"Position": {}}, {"Velocity": {}}]}"#).unwrap();
//! ```

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod ast;
pub mod constraint_integration;
pub mod error;
pub mod executor;
pub mod explain;
pub mod operators;
pub mod optimize;
pub mod parser;
pub mod plan;
pub mod stats;
pub mod validation;

pub use ast::{
    AggregateOp, AggregateSpec, AstVisitor, CompareOp, ComponentPredicate, GroupByExpr,
    HavingClause, HavingCondition, OffsetDirection, OrderByExpr, PropertyPath, PropertyPredicate,
    QueryAst, Selection, SortDirection, TemporalClause, TemporalError, TimeInterval, TimeOffset,
    TimeUnit, Timestamp, ValueType, walk_ast,
    serialize::{SerializeOptions, ToQueryJson, normalize, normalize_pretty},
};
pub use error::{
    ApiError, Location, ParseError, ParseErrorKind, ToApiError, ValidationError,
    ValidationErrorCode, json_type_name,
};
pub use parser::{
    parse, parse_value, parse_with_options, parse_value_with_options,
    ParseOptions, ParseResult, Parseable, QueryValueExt,
    get_referenced_components, query_has_temporal_operators, query_has_aggregate_operators,
    parse_temporal_clause, parse_temporal_clause_with_error, TemporalParseError,
};
pub use validation::{
    validate, validate_structure, PropertyType, QueryValidator, SchemaValidator, ValidationResult,
    ValidationWarning, WarningCode,
};
pub use plan::{
    PlanSet, ComponentRef, Predicate, PredicateOp, PredicateValue,
    RelationshipDirection, PlanVisitor, PlanTransformer, walk_plan,
    NodeCounter, ComponentCollector,
    IdentityTransformer, SimplifySingleElement, FlattenSetOps, ComposedTransformer,
    PropertyPath as PlanPropertyPath,
    Selection as PlanSelection,
    GroupByExpr as PlanGroupByExpr,
    AggregateOp as PlanAggregateOp,
    expression::{
        IrExpression, IrLiteral, IrType, PropertyAccess,
        ComparisonOp, LogicalOp, ArithmeticOp, AggregateFunc,
        CaseBranch, SubqueryKind,
        ExpressionVisitor, walk_expression, fold_expression,
    },
    translate::{
        PlanTranslator, TranslateContext, TranslateError,
        translate, translate_with_context,
    },
    schema::{
        json_schema_to_property_type, property_type_to_json_schema,
        get_property_type_from_schema, is_valid_property_path,
        is_required_property, is_nullable,
    },
    validate::{
        SchemaAwarePlanner, ValidatedPlan, SchemaValidationError,
        PlanSchemaValidator,
    },
};
pub use optimize::{
    OptimizationRule, OptimizeError, Optimizer,
    PredicatePushdown, is_pushable, collect_components,
    FilterMerge,
    IndexType, IndexInfo, IndexSelector, IndexSelection, IndexSelectionRule,
    SelectivityEstimator, CostModel, AccessCost,
    ConstraintIndexLookup, UniqueConstraintOptimizer,
    JoinStrategy, JoinCost, JoinCostModel, JoinPlan, JoinSide, JoinStrategySelector,
    RelationshipCardinality,
    QueryOptimizer, OptimizerBuilder, OptimizerConfig, OptimizationPass, OptimizationResult,
    optimize, optimize_with_stats,
};
pub use stats::{
    TableStats, ColumnStats, IndexStats, StatValue, Histogram,
    MostCommonValues, CollectorConfig, StatisticsCollector, StatisticsStore,
};
pub use executor::{
    ExecutorError, ExecutorResult,
    TemporalExecutor, TemporalExecutionResult, TemporalQueryType,
    RelationshipExecutor, RelationshipConfig, RelationshipQueryResult,
    QueryExecutor, QueryOptions, QueryExecutionResult, QueryError, QueryResult,
    ConsistencyLevel, ExecutionStats, CacheStats, NodeExecutionStats,
    EntityQueryResult, EntityMetadata,
    ResultStream, VecResultStream, EmptyResultStream, TimeoutStream, LimitOffsetStream,
    collect_stream, count_stream, stream_exists,
    PlanExecutor, PlanExecutorExt, EntityBatch, BatchComponents, ComponentColumn,
    TakeExecutor, SkipExecutor, FilterExecutor, ChainExecutor, VecExecutor, EmptyExecutor,
    LazyExecutionEngine, LazyResultIterator, BufferedResultIterator, BatchIterator,
    ColumnBatch, SelectionVector, TypedColumn, BoolColumn, Int32Column, Int64Column,
    Float32Column, Float64Column, StringColumn, BinaryColumn, NullableColumn,
    ColumnPredicate, VectorizedPredicateEvaluator,
    BatchPipeline, BatchStage, FilterStage, ProjectStage, DEFAULT_BATCH_SIZE,
    EntityValidator, AcceptAllValidator, SetValidator, IdScanExecutor,
    SortedIdScanExecutor, SingleIdExecutor, IdScanBuilder, IdScanStats,
};
pub use operators::{
    AndOperator, ComparisonOp as RelComparisonOp, HasRelationship, HasRelationshipTo,
    NotOperator, OrOperator, PathExists, ReachableFrom, RelationshipCount, RelationshipOperator,
    RelationshipQueryBuilder,
};
pub use constraint_integration::{
    ConstraintAwareContext, ConstraintAwareQueryBuilder, ConstraintAwareQueryResult,
    ConstraintCheckMode, ConstraintQueryError, DeferredCheck, DeferredOperation,
    DeleteConstraintHook, InsertConstraintHook, UpdateConstraintHook,
};
pub use explain::{
    explain, explain_json, explain_text, explain_verbose,
    ExplainFormat, ExplainNode, ExplainOptions, ExplainPlan,
};
