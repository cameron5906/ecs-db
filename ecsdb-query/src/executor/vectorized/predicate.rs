//! Vectorized predicate evaluation on column batches.

use super::batch::{ColumnBatch, SelectionVector};
use super::column::TypedColumn;
use crate::executor::QueryError;

/// Comparison operators for predicates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComparisonOp {
    /// Equal.
    Eq,
    /// Not equal.
    Ne,
    /// Less than.
    Lt,
    /// Less than or equal.
    Le,
    /// Greater than.
    Gt,
    /// Greater than or equal.
    Ge,
}

impl ComparisonOp {
    /// Get the display string.
    pub fn as_str(&self) -> &'static str {
        match self {
            ComparisonOp::Eq => "=",
            ComparisonOp::Ne => "!=",
            ComparisonOp::Lt => "<",
            ComparisonOp::Le => "<=",
            ComparisonOp::Gt => ">",
            ComparisonOp::Ge => ">=",
        }
    }
}

/// Predicate values for comparison.
#[derive(Debug, Clone)]
pub enum PredicateValue {
    /// Boolean value.
    Bool(bool),
    /// 32-bit integer.
    Int32(i32),
    /// 64-bit integer.
    Int64(i64),
    /// 32-bit float.
    Float32(f32),
    /// 64-bit float.
    Float64(f64),
    /// String value.
    String(String),
    /// Binary value.
    Binary(Vec<u8>),
    /// List of i64 values (for IN operator).
    Int64List(Vec<i64>),
    /// List of string values (for IN operator).
    StringList(Vec<String>),
    /// Null value.
    Null,
}

impl PredicateValue {
    /// Get the type name.
    pub fn type_name(&self) -> &'static str {
        match self {
            PredicateValue::Bool(_) => "bool",
            PredicateValue::Int32(_) => "int32",
            PredicateValue::Int64(_) => "int64",
            PredicateValue::Float32(_) => "float32",
            PredicateValue::Float64(_) => "float64",
            PredicateValue::String(_) => "string",
            PredicateValue::Binary(_) => "binary",
            PredicateValue::Int64List(_) => "int64[]",
            PredicateValue::StringList(_) => "string[]",
            PredicateValue::Null => "null",
        }
    }
}

/// A predicate to evaluate on a column batch.
#[derive(Debug, Clone)]
pub enum ColumnPredicate {
    /// Comparison predicate.
    Comparison {
        /// Column name.
        column: String,
        /// Comparison operator.
        op: ComparisonOp,
        /// Value to compare against.
        value: PredicateValue,
    },
    /// IN predicate.
    In {
        /// Column name.
        column: String,
        /// Values to check membership.
        values: PredicateValue,
    },
    /// BETWEEN predicate.
    Between {
        /// Column name.
        column: String,
        /// Lower bound.
        low: PredicateValue,
        /// Upper bound.
        high: PredicateValue,
    },
    /// IS NULL predicate.
    IsNull {
        /// Column name.
        column: String,
    },
    /// IS NOT NULL predicate.
    IsNotNull {
        /// Column name.
        column: String,
    },
    /// String LIKE predicate.
    Like {
        /// Column name.
        column: String,
        /// Pattern (prefix match for now).
        pattern: String,
    },
    /// AND of two predicates.
    And(Box<ColumnPredicate>, Box<ColumnPredicate>),
    /// OR of two predicates.
    Or(Box<ColumnPredicate>, Box<ColumnPredicate>),
    /// NOT of a predicate.
    Not(Box<ColumnPredicate>),
    /// Always true.
    True,
    /// Always false.
    False,
}

impl ColumnPredicate {
    /// Create a comparison predicate.
    pub fn compare(column: impl Into<String>, op: ComparisonOp, value: PredicateValue) -> Self {
        ColumnPredicate::Comparison {
            column: column.into(),
            op,
            value,
        }
    }

    /// Create an equality predicate.
    pub fn eq(column: impl Into<String>, value: PredicateValue) -> Self {
        Self::compare(column, ComparisonOp::Eq, value)
    }

    /// Create a not-equal predicate.
    pub fn ne(column: impl Into<String>, value: PredicateValue) -> Self {
        Self::compare(column, ComparisonOp::Ne, value)
    }

    /// Create a less-than predicate.
    pub fn lt(column: impl Into<String>, value: PredicateValue) -> Self {
        Self::compare(column, ComparisonOp::Lt, value)
    }

    /// Create a less-than-or-equal predicate.
    pub fn le(column: impl Into<String>, value: PredicateValue) -> Self {
        Self::compare(column, ComparisonOp::Le, value)
    }

    /// Create a greater-than predicate.
    pub fn gt(column: impl Into<String>, value: PredicateValue) -> Self {
        Self::compare(column, ComparisonOp::Gt, value)
    }

    /// Create a greater-than-or-equal predicate.
    pub fn ge(column: impl Into<String>, value: PredicateValue) -> Self {
        Self::compare(column, ComparisonOp::Ge, value)
    }

    /// Create an IN predicate.
    pub fn is_in(column: impl Into<String>, values: PredicateValue) -> Self {
        ColumnPredicate::In {
            column: column.into(),
            values,
        }
    }

    /// Create a BETWEEN predicate.
    pub fn between(column: impl Into<String>, low: PredicateValue, high: PredicateValue) -> Self {
        ColumnPredicate::Between {
            column: column.into(),
            low,
            high,
        }
    }

    /// Create an IS NULL predicate.
    pub fn is_null(column: impl Into<String>) -> Self {
        ColumnPredicate::IsNull {
            column: column.into(),
        }
    }

    /// Create an IS NOT NULL predicate.
    pub fn is_not_null(column: impl Into<String>) -> Self {
        ColumnPredicate::IsNotNull {
            column: column.into(),
        }
    }

    /// Create a LIKE predicate.
    pub fn like(column: impl Into<String>, pattern: impl Into<String>) -> Self {
        ColumnPredicate::Like {
            column: column.into(),
            pattern: pattern.into(),
        }
    }

    /// Create an AND predicate.
    pub fn and(left: ColumnPredicate, right: ColumnPredicate) -> Self {
        ColumnPredicate::And(Box::new(left), Box::new(right))
    }

    /// Create an OR predicate.
    pub fn or(left: ColumnPredicate, right: ColumnPredicate) -> Self {
        ColumnPredicate::Or(Box::new(left), Box::new(right))
    }

    /// Create a NOT predicate.
    #[allow(clippy::should_implement_trait)]
    pub fn not(inner: ColumnPredicate) -> Self {
        ColumnPredicate::Not(Box::new(inner))
    }

    /// Collect all column names referenced by this predicate.
    pub fn referenced_columns(&self) -> Vec<&str> {
        let mut columns = Vec::new();
        self.collect_columns(&mut columns);
        columns
    }

    fn collect_columns<'a>(&'a self, columns: &mut Vec<&'a str>) {
        match self {
            ColumnPredicate::Comparison { column, .. } => columns.push(column),
            ColumnPredicate::In { column, .. } => columns.push(column),
            ColumnPredicate::Between { column, .. } => columns.push(column),
            ColumnPredicate::IsNull { column } => columns.push(column),
            ColumnPredicate::IsNotNull { column } => columns.push(column),
            ColumnPredicate::Like { column, .. } => columns.push(column),
            ColumnPredicate::And(left, right) => {
                left.collect_columns(columns);
                right.collect_columns(columns);
            }
            ColumnPredicate::Or(left, right) => {
                left.collect_columns(columns);
                right.collect_columns(columns);
            }
            ColumnPredicate::Not(inner) => inner.collect_columns(columns),
            ColumnPredicate::True | ColumnPredicate::False => {}
        }
    }
}

/// Vectorized predicate evaluator.
///
/// Evaluates predicates on column batches, producing selection vectors.
pub struct VectorizedPredicateEvaluator {
    batch_size: usize,
}

impl VectorizedPredicateEvaluator {
    /// Create a new evaluator with the given batch size.
    pub fn new(batch_size: usize) -> Self {
        Self { batch_size }
    }

    /// Create with default batch size.
    pub fn default_size() -> Self {
        Self::new(super::DEFAULT_BATCH_SIZE)
    }

    /// Get the batch size.
    pub fn batch_size(&self) -> usize {
        self.batch_size
    }

    /// Evaluate a predicate on a column batch.
    pub fn evaluate(
        &self,
        batch: &ColumnBatch,
        predicate: &ColumnPredicate,
    ) -> Result<SelectionVector, QueryError> {
        match predicate {
            ColumnPredicate::Comparison { column, op, value } => {
                self.evaluate_comparison(batch, column, *op, value)
            }
            ColumnPredicate::In { column, values } => {
                self.evaluate_in(batch, column, values)
            }
            ColumnPredicate::Between { column, low, high } => {
                self.evaluate_between(batch, column, low, high)
            }
            ColumnPredicate::IsNull { column } => {
                self.evaluate_is_null(batch, column)
            }
            ColumnPredicate::IsNotNull { column } => {
                self.evaluate_is_not_null(batch, column)
            }
            ColumnPredicate::Like { column, pattern } => {
                self.evaluate_like(batch, column, pattern)
            }
            ColumnPredicate::And(left, right) => {
                let left_sel = self.evaluate(batch, left)?;
                let right_sel = self.evaluate(batch, right)?;
                Ok(left_sel.intersect(&right_sel))
            }
            ColumnPredicate::Or(left, right) => {
                let left_sel = self.evaluate(batch, left)?;
                let right_sel = self.evaluate(batch, right)?;
                Ok(left_sel.union(&right_sel))
            }
            ColumnPredicate::Not(inner) => {
                let inner_sel = self.evaluate(batch, inner)?;
                Ok(inner_sel.invert(batch.len()))
            }
            ColumnPredicate::True => {
                Ok(SelectionVector::all(batch.len()))
            }
            ColumnPredicate::False => {
                Ok(SelectionVector::new())
            }
        }
    }

    fn evaluate_comparison(
        &self,
        batch: &ColumnBatch,
        column: &str,
        op: ComparisonOp,
        value: &PredicateValue,
    ) -> Result<SelectionVector, QueryError> {
        let col = batch
            .get_column(column)
            .ok_or_else(|| QueryError::Internal(format!("Column not found: {}", column)))?;

        let result = match (col, value) {
            (TypedColumn::Bool(c), PredicateValue::Bool(v)) => {
                match op {
                    ComparisonOp::Eq => c.compare_eq(*v),
                    ComparisonOp::Ne => c.compare_eq(*v).not(),
                    _ => return Err(QueryError::Internal(
                        "Invalid comparison operator for bool".into(),
                    )),
                }
            }
            (TypedColumn::Int32(c), PredicateValue::Int32(v)) => {
                match op {
                    ComparisonOp::Eq => c.compare_eq(*v),
                    ComparisonOp::Ne => c.compare_ne(*v),
                    ComparisonOp::Lt => c.compare_lt(*v),
                    ComparisonOp::Le => c.compare_le(*v),
                    ComparisonOp::Gt => c.compare_gt(*v),
                    ComparisonOp::Ge => c.compare_ge(*v),
                }
            }
            (TypedColumn::Int64(c), PredicateValue::Int64(v)) => {
                match op {
                    ComparisonOp::Eq => c.compare_eq(*v),
                    ComparisonOp::Ne => c.compare_ne(*v),
                    ComparisonOp::Lt => c.compare_lt(*v),
                    ComparisonOp::Le => c.compare_le(*v),
                    ComparisonOp::Gt => c.compare_gt(*v),
                    ComparisonOp::Ge => c.compare_ge(*v),
                }
            }
            (TypedColumn::Float64(c), PredicateValue::Float64(v)) => {
                match op {
                    ComparisonOp::Eq => c.compare_eq(*v, f64::EPSILON),
                    ComparisonOp::Ne => c.compare_eq(*v, f64::EPSILON).not(),
                    ComparisonOp::Lt => c.compare_lt(*v),
                    ComparisonOp::Le => c.compare_le(*v),
                    ComparisonOp::Gt => c.compare_gt(*v),
                    ComparisonOp::Ge => c.compare_ge(*v),
                }
            }
            (TypedColumn::String(c), PredicateValue::String(v)) => {
                match op {
                    ComparisonOp::Eq => c.compare_eq(v),
                    ComparisonOp::Ne => c.compare_ne(v),
                    _ => return Err(QueryError::Internal(
                        "Invalid comparison operator for string".into(),
                    )),
                }
            }
            (TypedColumn::Binary(c), PredicateValue::Binary(v)) => {
                match op {
                    ComparisonOp::Eq => c.compare_eq(v),
                    ComparisonOp::Ne => c.compare_eq(v).not(),
                    _ => return Err(QueryError::Internal(
                        "Invalid comparison operator for binary".into(),
                    )),
                }
            }
            _ => {
                return Err(QueryError::Internal(format!(
                    "Type mismatch: column {} is {} but value is {}",
                    column,
                    col.type_name(),
                    value.type_name()
                )))
            }
        };

        Ok(result.to_selection())
    }

    fn evaluate_in(
        &self,
        batch: &ColumnBatch,
        column: &str,
        values: &PredicateValue,
    ) -> Result<SelectionVector, QueryError> {
        let col = batch
            .get_column(column)
            .ok_or_else(|| QueryError::Internal(format!("Column not found: {}", column)))?;

        let result = match (col, values) {
            (TypedColumn::Int64(c), PredicateValue::Int64List(vals)) => {
                c.is_in(vals)
            }
            (TypedColumn::String(c), PredicateValue::StringList(vals)) => {
                let refs: Vec<&str> = vals.iter().map(|s| s.as_str()).collect();
                c.is_in(&refs)
            }
            _ => {
                return Err(QueryError::Internal(format!(
                    "Type mismatch for IN: column {} is {}",
                    column,
                    col.type_name()
                )))
            }
        };

        Ok(result.to_selection())
    }

    fn evaluate_between(
        &self,
        batch: &ColumnBatch,
        column: &str,
        low: &PredicateValue,
        high: &PredicateValue,
    ) -> Result<SelectionVector, QueryError> {
        let col = batch
            .get_column(column)
            .ok_or_else(|| QueryError::Internal(format!("Column not found: {}", column)))?;

        let result = match (col, low, high) {
            (TypedColumn::Int64(c), PredicateValue::Int64(l), PredicateValue::Int64(h)) => {
                c.between(*l, *h)
            }
            (TypedColumn::Float64(c), PredicateValue::Float64(l), PredicateValue::Float64(h)) => {
                c.between(*l, *h)
            }
            _ => {
                return Err(QueryError::Internal(format!(
                    "Type mismatch for BETWEEN: column {} is {}",
                    column,
                    col.type_name()
                )))
            }
        };

        Ok(result.to_selection())
    }

    fn evaluate_is_null(
        &self,
        batch: &ColumnBatch,
        column: &str,
    ) -> Result<SelectionVector, QueryError> {
        let col = batch
            .get_column(column)
            .ok_or_else(|| QueryError::Internal(format!("Column not found: {}", column)))?;

        match col {
            TypedColumn::Nullable(c) => Ok(c.is_null_column().to_selection()),
            _ => Ok(SelectionVector::new()),
        }
    }

    fn evaluate_is_not_null(
        &self,
        batch: &ColumnBatch,
        column: &str,
    ) -> Result<SelectionVector, QueryError> {
        let col = batch
            .get_column(column)
            .ok_or_else(|| QueryError::Internal(format!("Column not found: {}", column)))?;

        match col {
            TypedColumn::Nullable(c) => Ok(c.is_not_null_column().to_selection()),
            _ => Ok(SelectionVector::all(batch.len())),
        }
    }

    fn evaluate_like(
        &self,
        batch: &ColumnBatch,
        column: &str,
        pattern: &str,
    ) -> Result<SelectionVector, QueryError> {
        let col = batch
            .get_column(column)
            .ok_or_else(|| QueryError::Internal(format!("Column not found: {}", column)))?;

        match col {
            TypedColumn::String(c) => {
                let result = if pattern.ends_with('%') && !pattern[..pattern.len()-1].contains('%') {
                    c.starts_with(&pattern[..pattern.len()-1])
                } else if pattern.starts_with('%') && !pattern[1..].contains('%') {
                    c.ends_with(&pattern[1..])
                } else if pattern.starts_with('%') && pattern.ends_with('%') {
                    let middle = &pattern[1..pattern.len()-1];
                    if !middle.contains('%') {
                        c.contains(middle)
                    } else {
                        return Err(QueryError::Internal("Complex LIKE patterns not supported".into()));
                    }
                } else {
                    c.compare_eq(pattern)
                };
                Ok(result.to_selection())
            }
            _ => Err(QueryError::Internal(format!(
                "LIKE requires string column, got {}",
                col.type_name()
            ))),
        }
    }
}

impl Default for VectorizedPredicateEvaluator {
    fn default() -> Self {
        Self::default_size()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::vectorized::column::{Int64Column, StringColumn, NullableColumn};
    use uuid::Uuid;

    fn make_test_batch() -> ColumnBatch {
        let ids: Vec<Uuid> = (0..5).map(|_| Uuid::new_v4()).collect();
        let mut batch = ColumnBatch::from_entity_ids(ids);

        batch.add_column(
            "age",
            TypedColumn::Int64(Int64Column::from_vec(vec![25, 30, 35, 40, 45])),
        );
        batch.add_column(
            "name",
            TypedColumn::String(StringColumn::from_vec(vec![
                "Alice".to_string(),
                "Bob".to_string(),
                "Charlie".to_string(),
                "David".to_string(),
                "Eve".to_string(),
            ])),
        );

        batch
    }

    #[test]
    fn test_comparison_eq() {
        let batch = make_test_batch();
        let evaluator = VectorizedPredicateEvaluator::default_size();

        let pred = ColumnPredicate::eq("age", PredicateValue::Int64(35));
        let result = evaluator.evaluate(&batch, &pred).unwrap();

        let indices: Vec<u32> = result.iter().copied().collect();
        assert_eq!(indices, vec![2]);
    }

    #[test]
    fn test_comparison_lt() {
        let batch = make_test_batch();
        let evaluator = VectorizedPredicateEvaluator::default_size();

        let pred = ColumnPredicate::lt("age", PredicateValue::Int64(35));
        let result = evaluator.evaluate(&batch, &pred).unwrap();

        let indices: Vec<u32> = result.iter().copied().collect();
        assert_eq!(indices, vec![0, 1]);
    }

    #[test]
    fn test_comparison_gt() {
        let batch = make_test_batch();
        let evaluator = VectorizedPredicateEvaluator::default_size();

        let pred = ColumnPredicate::gt("age", PredicateValue::Int64(35));
        let result = evaluator.evaluate(&batch, &pred).unwrap();

        let indices: Vec<u32> = result.iter().copied().collect();
        assert_eq!(indices, vec![3, 4]);
    }

    #[test]
    fn test_comparison_string_eq() {
        let batch = make_test_batch();
        let evaluator = VectorizedPredicateEvaluator::default_size();

        let pred = ColumnPredicate::eq("name", PredicateValue::String("Bob".to_string()));
        let result = evaluator.evaluate(&batch, &pred).unwrap();

        let indices: Vec<u32> = result.iter().copied().collect();
        assert_eq!(indices, vec![1]);
    }

    #[test]
    fn test_in_predicate() {
        let batch = make_test_batch();
        let evaluator = VectorizedPredicateEvaluator::default_size();

        let pred = ColumnPredicate::is_in("age", PredicateValue::Int64List(vec![30, 40]));
        let result = evaluator.evaluate(&batch, &pred).unwrap();

        let indices: Vec<u32> = result.iter().copied().collect();
        assert_eq!(indices, vec![1, 3]);
    }

    #[test]
    fn test_between_predicate() {
        let batch = make_test_batch();
        let evaluator = VectorizedPredicateEvaluator::default_size();

        let pred = ColumnPredicate::between(
            "age",
            PredicateValue::Int64(30),
            PredicateValue::Int64(40),
        );
        let result = evaluator.evaluate(&batch, &pred).unwrap();

        let indices: Vec<u32> = result.iter().copied().collect();
        assert_eq!(indices, vec![1, 2, 3]);
    }

    #[test]
    fn test_and_predicate() {
        let batch = make_test_batch();
        let evaluator = VectorizedPredicateEvaluator::default_size();

        let pred = ColumnPredicate::and(
            ColumnPredicate::ge("age", PredicateValue::Int64(30)),
            ColumnPredicate::le("age", PredicateValue::Int64(40)),
        );
        let result = evaluator.evaluate(&batch, &pred).unwrap();

        let indices: Vec<u32> = result.iter().copied().collect();
        assert_eq!(indices, vec![1, 2, 3]);
    }

    #[test]
    fn test_or_predicate() {
        let batch = make_test_batch();
        let evaluator = VectorizedPredicateEvaluator::default_size();

        let pred = ColumnPredicate::or(
            ColumnPredicate::eq("age", PredicateValue::Int64(25)),
            ColumnPredicate::eq("age", PredicateValue::Int64(45)),
        );
        let result = evaluator.evaluate(&batch, &pred).unwrap();

        let indices: Vec<u32> = result.iter().copied().collect();
        assert_eq!(indices, vec![0, 4]);
    }

    #[test]
    fn test_not_predicate() {
        let batch = make_test_batch();
        let evaluator = VectorizedPredicateEvaluator::default_size();

        let pred = ColumnPredicate::not(ColumnPredicate::eq("age", PredicateValue::Int64(35)));
        let result = evaluator.evaluate(&batch, &pred).unwrap();

        let indices: Vec<u32> = result.iter().copied().collect();
        assert_eq!(indices, vec![0, 1, 3, 4]);
    }

    #[test]
    fn test_true_predicate() {
        let batch = make_test_batch();
        let evaluator = VectorizedPredicateEvaluator::default_size();

        let pred = ColumnPredicate::True;
        let result = evaluator.evaluate(&batch, &pred).unwrap();

        assert_eq!(result.len(), 5);
    }

    #[test]
    fn test_false_predicate() {
        let batch = make_test_batch();
        let evaluator = VectorizedPredicateEvaluator::default_size();

        let pred = ColumnPredicate::False;
        let result = evaluator.evaluate(&batch, &pred).unwrap();

        assert_eq!(result.len(), 0);
    }

    #[test]
    fn test_like_starts_with() {
        let batch = make_test_batch();
        let evaluator = VectorizedPredicateEvaluator::default_size();

        let pred = ColumnPredicate::like("name", "Al%");
        let result = evaluator.evaluate(&batch, &pred).unwrap();

        let indices: Vec<u32> = result.iter().copied().collect();
        assert_eq!(indices, vec![0]);
    }

    #[test]
    fn test_like_ends_with() {
        let batch = make_test_batch();
        let evaluator = VectorizedPredicateEvaluator::default_size();

        let pred = ColumnPredicate::like("name", "%e");
        let result = evaluator.evaluate(&batch, &pred).unwrap();

        let indices: Vec<u32> = result.iter().copied().collect();
        assert_eq!(indices, vec![0, 2, 4]);
    }

    #[test]
    fn test_like_contains() {
        let batch = make_test_batch();
        let evaluator = VectorizedPredicateEvaluator::default_size();

        let pred = ColumnPredicate::like("name", "%li%");
        let result = evaluator.evaluate(&batch, &pred).unwrap();

        let indices: Vec<u32> = result.iter().copied().collect();
        assert_eq!(indices, vec![0, 2]);
    }

    #[test]
    fn test_is_null() {
        let ids: Vec<Uuid> = (0..5).map(|_| Uuid::new_v4()).collect();
        let mut batch = ColumnBatch::from_entity_ids(ids);

        let inner = TypedColumn::Int64(Int64Column::from_vec(vec![1, 2, 3, 4, 5]));
        let validity = vec![true, false, true, false, true];
        batch.add_column("value", TypedColumn::Nullable(Box::new(NullableColumn::new(inner, validity))));

        let evaluator = VectorizedPredicateEvaluator::default_size();
        let pred = ColumnPredicate::is_null("value");
        let result = evaluator.evaluate(&batch, &pred).unwrap();

        let indices: Vec<u32> = result.iter().copied().collect();
        assert_eq!(indices, vec![1, 3]);
    }

    #[test]
    fn test_is_not_null() {
        let ids: Vec<Uuid> = (0..5).map(|_| Uuid::new_v4()).collect();
        let mut batch = ColumnBatch::from_entity_ids(ids);

        let inner = TypedColumn::Int64(Int64Column::from_vec(vec![1, 2, 3, 4, 5]));
        let validity = vec![true, false, true, false, true];
        batch.add_column("value", TypedColumn::Nullable(Box::new(NullableColumn::new(inner, validity))));

        let evaluator = VectorizedPredicateEvaluator::default_size();
        let pred = ColumnPredicate::is_not_null("value");
        let result = evaluator.evaluate(&batch, &pred).unwrap();

        let indices: Vec<u32> = result.iter().copied().collect();
        assert_eq!(indices, vec![0, 2, 4]);
    }

    #[test]
    fn test_referenced_columns() {
        let pred = ColumnPredicate::and(
            ColumnPredicate::eq("a", PredicateValue::Int64(1)),
            ColumnPredicate::or(
                ColumnPredicate::lt("b", PredicateValue::Int64(2)),
                ColumnPredicate::gt("c", PredicateValue::Int64(3)),
            ),
        );

        let columns = pred.referenced_columns();
        assert_eq!(columns, vec!["a", "b", "c"]);
    }

    #[test]
    fn test_comparison_op_as_str() {
        assert_eq!(ComparisonOp::Eq.as_str(), "=");
        assert_eq!(ComparisonOp::Ne.as_str(), "!=");
        assert_eq!(ComparisonOp::Lt.as_str(), "<");
        assert_eq!(ComparisonOp::Le.as_str(), "<=");
        assert_eq!(ComparisonOp::Gt.as_str(), ">");
        assert_eq!(ComparisonOp::Ge.as_str(), ">=");
    }

    #[test]
    fn test_predicate_value_type_name() {
        assert_eq!(PredicateValue::Bool(true).type_name(), "bool");
        assert_eq!(PredicateValue::Int32(1).type_name(), "int32");
        assert_eq!(PredicateValue::Int64(1).type_name(), "int64");
        assert_eq!(PredicateValue::Float32(1.0).type_name(), "float32");
        assert_eq!(PredicateValue::Float64(1.0).type_name(), "float64");
        assert_eq!(PredicateValue::String("a".into()).type_name(), "string");
        assert_eq!(PredicateValue::Binary(vec![1]).type_name(), "binary");
        assert_eq!(PredicateValue::Int64List(vec![1]).type_name(), "int64[]");
        assert_eq!(PredicateValue::StringList(vec!["a".into()]).type_name(), "string[]");
        assert_eq!(PredicateValue::Null.type_name(), "null");
    }
}
