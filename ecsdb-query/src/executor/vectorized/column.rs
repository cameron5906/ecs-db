//! Typed column implementations for vectorized processing.
//!
//! Each column type provides efficient storage and SIMD-friendly operations
//! where applicable.

use super::batch::SelectionVector;

/// Type-erased column wrapper.
#[derive(Debug, Clone)]
pub enum TypedColumn {
    /// Boolean column.
    Bool(BoolColumn),
    /// 32-bit signed integer column.
    Int32(Int32Column),
    /// 64-bit signed integer column.
    Int64(Int64Column),
    /// 32-bit floating point column.
    Float32(Float32Column),
    /// 64-bit floating point column.
    Float64(Float64Column),
    /// String column.
    String(StringColumn),
    /// Binary data column.
    Binary(BinaryColumn),
    /// Nullable wrapper around another column type.
    Nullable(Box<NullableColumn>),
}

impl TypedColumn {
    /// Get the number of elements in the column.
    pub fn len(&self) -> usize {
        match self {
            TypedColumn::Bool(c) => c.len(),
            TypedColumn::Int32(c) => c.len(),
            TypedColumn::Int64(c) => c.len(),
            TypedColumn::Float32(c) => c.len(),
            TypedColumn::Float64(c) => c.len(),
            TypedColumn::String(c) => c.len(),
            TypedColumn::Binary(c) => c.len(),
            TypedColumn::Nullable(c) => c.len(),
        }
    }

    /// Check if the column is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Select elements by indices.
    pub fn select(&self, selection: &SelectionVector) -> TypedColumn {
        match self {
            TypedColumn::Bool(c) => TypedColumn::Bool(c.select(selection)),
            TypedColumn::Int32(c) => TypedColumn::Int32(c.select(selection)),
            TypedColumn::Int64(c) => TypedColumn::Int64(c.select(selection)),
            TypedColumn::Float32(c) => TypedColumn::Float32(c.select(selection)),
            TypedColumn::Float64(c) => TypedColumn::Float64(c.select(selection)),
            TypedColumn::String(c) => TypedColumn::String(c.select(selection)),
            TypedColumn::Binary(c) => TypedColumn::Binary(c.select(selection)),
            TypedColumn::Nullable(c) => TypedColumn::Nullable(Box::new(c.select(selection))),
        }
    }

    /// Try to get as bool column.
    pub fn as_bool(&self) -> Option<&BoolColumn> {
        match self {
            TypedColumn::Bool(c) => Some(c),
            _ => None,
        }
    }

    /// Try to get as i32 column.
    pub fn as_int32(&self) -> Option<&Int32Column> {
        match self {
            TypedColumn::Int32(c) => Some(c),
            _ => None,
        }
    }

    /// Try to get as i64 column.
    pub fn as_int64(&self) -> Option<&Int64Column> {
        match self {
            TypedColumn::Int64(c) => Some(c),
            _ => None,
        }
    }

    /// Try to get as f32 column.
    pub fn as_float32(&self) -> Option<&Float32Column> {
        match self {
            TypedColumn::Float32(c) => Some(c),
            _ => None,
        }
    }

    /// Try to get as f64 column.
    pub fn as_float64(&self) -> Option<&Float64Column> {
        match self {
            TypedColumn::Float64(c) => Some(c),
            _ => None,
        }
    }

    /// Try to get as string column.
    pub fn as_string(&self) -> Option<&StringColumn> {
        match self {
            TypedColumn::String(c) => Some(c),
            _ => None,
        }
    }

    /// Try to get as binary column.
    pub fn as_binary(&self) -> Option<&BinaryColumn> {
        match self {
            TypedColumn::Binary(c) => Some(c),
            _ => None,
        }
    }

    /// Try to get as nullable column.
    pub fn as_nullable(&self) -> Option<&NullableColumn> {
        match self {
            TypedColumn::Nullable(c) => Some(c),
            _ => None,
        }
    }

    /// Get the type name of this column.
    pub fn type_name(&self) -> &'static str {
        match self {
            TypedColumn::Bool(_) => "bool",
            TypedColumn::Int32(_) => "int32",
            TypedColumn::Int64(_) => "int64",
            TypedColumn::Float32(_) => "float32",
            TypedColumn::Float64(_) => "float64",
            TypedColumn::String(_) => "string",
            TypedColumn::Binary(_) => "binary",
            TypedColumn::Nullable(_) => "nullable",
        }
    }
}

/// Boolean column.
#[derive(Debug, Clone, Default)]
pub struct BoolColumn {
    data: Vec<bool>,
}

impl BoolColumn {
    /// Create a new empty column.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create with capacity.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            data: Vec::with_capacity(capacity),
        }
    }

    /// Create from a vector.
    pub fn from_vec(data: Vec<bool>) -> Self {
        Self { data }
    }

    /// Push a value.
    pub fn push(&mut self, value: bool) {
        self.data.push(value);
    }

    /// Get value at index.
    pub fn get(&self, index: usize) -> bool {
        self.data[index]
    }

    /// Get the length.
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// Check if empty.
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Get as slice.
    pub fn as_slice(&self) -> &[bool] {
        &self.data
    }

    /// Select by indices.
    pub fn select(&self, selection: &SelectionVector) -> Self {
        let data: Vec<bool> = selection
            .iter()
            .map(|&i| self.data[i as usize])
            .collect();
        Self { data }
    }

    /// Compare equal to scalar.
    pub fn compare_eq(&self, scalar: bool) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|&v| v == scalar).collect())
    }

    /// Count true values.
    pub fn count_true(&self) -> usize {
        self.data.iter().filter(|&&v| v).count()
    }

    /// Logical AND with another column.
    pub fn and(&self, other: &BoolColumn) -> BoolColumn {
        let data: Vec<bool> = self
            .data
            .iter()
            .zip(other.data.iter())
            .map(|(&a, &b)| a && b)
            .collect();
        BoolColumn { data }
    }

    /// Logical OR with another column.
    pub fn or(&self, other: &BoolColumn) -> BoolColumn {
        let data: Vec<bool> = self
            .data
            .iter()
            .zip(other.data.iter())
            .map(|(&a, &b)| a || b)
            .collect();
        BoolColumn { data }
    }

    /// Logical NOT.
    pub fn not(&self) -> BoolColumn {
        let data: Vec<bool> = self.data.iter().map(|&v| !v).collect();
        BoolColumn { data }
    }

    /// Convert to selection vector.
    pub fn to_selection(&self) -> SelectionVector {
        SelectionVector::from_bools(&self.data)
    }
}

/// 32-bit signed integer column.
#[derive(Debug, Clone, Default)]
pub struct Int32Column {
    data: Vec<i32>,
}

impl Int32Column {
    /// Create a new empty column.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create with capacity.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            data: Vec::with_capacity(capacity),
        }
    }

    /// Create from a vector.
    pub fn from_vec(data: Vec<i32>) -> Self {
        Self { data }
    }

    /// Push a value.
    pub fn push(&mut self, value: i32) {
        self.data.push(value);
    }

    /// Get value at index.
    pub fn get(&self, index: usize) -> i32 {
        self.data[index]
    }

    /// Get the length.
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// Check if empty.
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Get as slice.
    pub fn as_slice(&self) -> &[i32] {
        &self.data
    }

    /// Select by indices.
    pub fn select(&self, selection: &SelectionVector) -> Self {
        let data: Vec<i32> = selection
            .iter()
            .map(|&i| self.data[i as usize])
            .collect();
        Self { data }
    }

    /// Compare equal to scalar.
    pub fn compare_eq(&self, scalar: i32) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|&v| v == scalar).collect())
    }

    /// Compare not equal to scalar.
    pub fn compare_ne(&self, scalar: i32) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|&v| v != scalar).collect())
    }

    /// Compare less than scalar.
    pub fn compare_lt(&self, scalar: i32) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|&v| v < scalar).collect())
    }

    /// Compare less than or equal to scalar.
    pub fn compare_le(&self, scalar: i32) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|&v| v <= scalar).collect())
    }

    /// Compare greater than scalar.
    pub fn compare_gt(&self, scalar: i32) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|&v| v > scalar).collect())
    }

    /// Compare greater than or equal to scalar.
    pub fn compare_ge(&self, scalar: i32) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|&v| v >= scalar).collect())
    }

    /// Sum all values.
    pub fn sum(&self) -> i64 {
        self.data.iter().map(|&v| v as i64).sum()
    }

    /// Get minimum value.
    pub fn min(&self) -> Option<i32> {
        self.data.iter().copied().min()
    }

    /// Get maximum value.
    pub fn max(&self) -> Option<i32> {
        self.data.iter().copied().max()
    }
}

/// 64-bit signed integer column.
#[derive(Debug, Clone, Default)]
pub struct Int64Column {
    data: Vec<i64>,
}

impl Int64Column {
    /// Create a new empty column.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create with capacity.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            data: Vec::with_capacity(capacity),
        }
    }

    /// Create from a vector.
    pub fn from_vec(data: Vec<i64>) -> Self {
        Self { data }
    }

    /// Push a value.
    pub fn push(&mut self, value: i64) {
        self.data.push(value);
    }

    /// Get value at index.
    pub fn get(&self, index: usize) -> i64 {
        self.data[index]
    }

    /// Get the length.
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// Check if empty.
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Get as slice.
    pub fn as_slice(&self) -> &[i64] {
        &self.data
    }

    /// Select by indices.
    pub fn select(&self, selection: &SelectionVector) -> Self {
        let data: Vec<i64> = selection
            .iter()
            .map(|&i| self.data[i as usize])
            .collect();
        Self { data }
    }

    /// Compare equal to scalar.
    pub fn compare_eq(&self, scalar: i64) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|&v| v == scalar).collect())
    }

    /// Compare not equal to scalar.
    pub fn compare_ne(&self, scalar: i64) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|&v| v != scalar).collect())
    }

    /// Compare less than scalar.
    pub fn compare_lt(&self, scalar: i64) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|&v| v < scalar).collect())
    }

    /// Compare less than or equal to scalar.
    pub fn compare_le(&self, scalar: i64) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|&v| v <= scalar).collect())
    }

    /// Compare greater than scalar.
    pub fn compare_gt(&self, scalar: i64) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|&v| v > scalar).collect())
    }

    /// Compare greater than or equal to scalar.
    pub fn compare_ge(&self, scalar: i64) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|&v| v >= scalar).collect())
    }

    /// Check if values are in a set.
    pub fn is_in(&self, values: &[i64]) -> BoolColumn {
        use std::collections::HashSet;
        let set: HashSet<i64> = values.iter().copied().collect();
        BoolColumn::from_vec(self.data.iter().map(|v| set.contains(v)).collect())
    }

    /// Check if values are between low and high (inclusive).
    pub fn between(&self, low: i64, high: i64) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|&v| v >= low && v <= high).collect())
    }

    /// Sum all values.
    pub fn sum(&self) -> i64 {
        self.data.iter().sum()
    }

    /// Get minimum value.
    pub fn min(&self) -> Option<i64> {
        self.data.iter().copied().min()
    }

    /// Get maximum value.
    pub fn max(&self) -> Option<i64> {
        self.data.iter().copied().max()
    }

    /// Compute average.
    pub fn avg(&self) -> Option<f64> {
        if self.data.is_empty() {
            None
        } else {
            Some(self.sum() as f64 / self.data.len() as f64)
        }
    }
}

/// 32-bit floating point column.
#[derive(Debug, Clone, Default)]
pub struct Float32Column {
    data: Vec<f32>,
}

impl Float32Column {
    /// Create a new empty column.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create with capacity.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            data: Vec::with_capacity(capacity),
        }
    }

    /// Create from a vector.
    pub fn from_vec(data: Vec<f32>) -> Self {
        Self { data }
    }

    /// Push a value.
    pub fn push(&mut self, value: f32) {
        self.data.push(value);
    }

    /// Get value at index.
    pub fn get(&self, index: usize) -> f32 {
        self.data[index]
    }

    /// Get the length.
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// Check if empty.
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Get as slice.
    pub fn as_slice(&self) -> &[f32] {
        &self.data
    }

    /// Select by indices.
    pub fn select(&self, selection: &SelectionVector) -> Self {
        let data: Vec<f32> = selection
            .iter()
            .map(|&i| self.data[i as usize])
            .collect();
        Self { data }
    }

    /// Compare equal to scalar (with epsilon tolerance).
    pub fn compare_eq(&self, scalar: f32, epsilon: f32) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|&v| (v - scalar).abs() < epsilon).collect())
    }

    /// Compare less than scalar.
    pub fn compare_lt(&self, scalar: f32) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|&v| v < scalar).collect())
    }

    /// Compare less than or equal to scalar.
    pub fn compare_le(&self, scalar: f32) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|&v| v <= scalar).collect())
    }

    /// Compare greater than scalar.
    pub fn compare_gt(&self, scalar: f32) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|&v| v > scalar).collect())
    }

    /// Compare greater than or equal to scalar.
    pub fn compare_ge(&self, scalar: f32) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|&v| v >= scalar).collect())
    }

    /// Sum all values.
    pub fn sum(&self) -> f32 {
        self.data.iter().sum()
    }

    /// Get minimum value.
    pub fn min(&self) -> Option<f32> {
        self.data.iter().copied().reduce(f32::min)
    }

    /// Get maximum value.
    pub fn max(&self) -> Option<f32> {
        self.data.iter().copied().reduce(f32::max)
    }

    /// Compute average.
    pub fn avg(&self) -> Option<f32> {
        if self.data.is_empty() {
            None
        } else {
            Some(self.sum() / self.data.len() as f32)
        }
    }
}

/// 64-bit floating point column.
#[derive(Debug, Clone, Default)]
pub struct Float64Column {
    data: Vec<f64>,
}

impl Float64Column {
    /// Create a new empty column.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create with capacity.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            data: Vec::with_capacity(capacity),
        }
    }

    /// Create from a vector.
    pub fn from_vec(data: Vec<f64>) -> Self {
        Self { data }
    }

    /// Push a value.
    pub fn push(&mut self, value: f64) {
        self.data.push(value);
    }

    /// Get value at index.
    pub fn get(&self, index: usize) -> f64 {
        self.data[index]
    }

    /// Get the length.
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// Check if empty.
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Get as slice.
    pub fn as_slice(&self) -> &[f64] {
        &self.data
    }

    /// Select by indices.
    pub fn select(&self, selection: &SelectionVector) -> Self {
        let data: Vec<f64> = selection
            .iter()
            .map(|&i| self.data[i as usize])
            .collect();
        Self { data }
    }

    /// Compare equal to scalar (with epsilon tolerance).
    pub fn compare_eq(&self, scalar: f64, epsilon: f64) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|&v| (v - scalar).abs() < epsilon).collect())
    }

    /// Compare less than scalar.
    pub fn compare_lt(&self, scalar: f64) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|&v| v < scalar).collect())
    }

    /// Compare less than or equal to scalar.
    pub fn compare_le(&self, scalar: f64) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|&v| v <= scalar).collect())
    }

    /// Compare greater than scalar.
    pub fn compare_gt(&self, scalar: f64) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|&v| v > scalar).collect())
    }

    /// Compare greater than or equal to scalar.
    pub fn compare_ge(&self, scalar: f64) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|&v| v >= scalar).collect())
    }

    /// Check if values are between low and high (inclusive).
    pub fn between(&self, low: f64, high: f64) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|&v| v >= low && v <= high).collect())
    }

    /// Sum all values.
    pub fn sum(&self) -> f64 {
        self.data.iter().sum()
    }

    /// Get minimum value.
    pub fn min(&self) -> Option<f64> {
        self.data.iter().copied().reduce(f64::min)
    }

    /// Get maximum value.
    pub fn max(&self) -> Option<f64> {
        self.data.iter().copied().reduce(f64::max)
    }

    /// Compute average.
    pub fn avg(&self) -> Option<f64> {
        if self.data.is_empty() {
            None
        } else {
            Some(self.sum() / self.data.len() as f64)
        }
    }
}

/// String column.
#[derive(Debug, Clone, Default)]
pub struct StringColumn {
    data: Vec<String>,
}

impl StringColumn {
    /// Create a new empty column.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create with capacity.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            data: Vec::with_capacity(capacity),
        }
    }

    /// Create from a vector.
    pub fn from_vec(data: Vec<String>) -> Self {
        Self { data }
    }

    /// Push a value.
    pub fn push(&mut self, value: String) {
        self.data.push(value);
    }

    /// Get value at index.
    pub fn get(&self, index: usize) -> &str {
        &self.data[index]
    }

    /// Get the length.
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// Check if empty.
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Get as slice.
    pub fn as_slice(&self) -> &[String] {
        &self.data
    }

    /// Select by indices.
    pub fn select(&self, selection: &SelectionVector) -> Self {
        let data: Vec<String> = selection
            .iter()
            .map(|&i| self.data[i as usize].clone())
            .collect();
        Self { data }
    }

    /// Compare equal to scalar.
    pub fn compare_eq(&self, scalar: &str) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|v| v == scalar).collect())
    }

    /// Compare not equal to scalar.
    pub fn compare_ne(&self, scalar: &str) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|v| v != scalar).collect())
    }

    /// Check if values contain substring.
    pub fn contains(&self, substring: &str) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|v| v.contains(substring)).collect())
    }

    /// Check if values start with prefix.
    pub fn starts_with(&self, prefix: &str) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|v| v.starts_with(prefix)).collect())
    }

    /// Check if values end with suffix.
    pub fn ends_with(&self, suffix: &str) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|v| v.ends_with(suffix)).collect())
    }

    /// Case-insensitive comparison.
    pub fn compare_eq_ignore_case(&self, scalar: &str) -> BoolColumn {
        let lower = scalar.to_lowercase();
        BoolColumn::from_vec(self.data.iter().map(|v| v.to_lowercase() == lower).collect())
    }

    /// Check if values are in a set.
    pub fn is_in(&self, values: &[&str]) -> BoolColumn {
        use std::collections::HashSet;
        let set: HashSet<&str> = values.iter().copied().collect();
        BoolColumn::from_vec(self.data.iter().map(|v| set.contains(v.as_str())).collect())
    }
}

/// Binary data column.
#[derive(Debug, Clone, Default)]
pub struct BinaryColumn {
    data: Vec<Vec<u8>>,
}

impl BinaryColumn {
    /// Create a new empty column.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create with capacity.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            data: Vec::with_capacity(capacity),
        }
    }

    /// Create from a vector.
    pub fn from_vec(data: Vec<Vec<u8>>) -> Self {
        Self { data }
    }

    /// Push a value.
    pub fn push(&mut self, value: Vec<u8>) {
        self.data.push(value);
    }

    /// Get value at index.
    pub fn get(&self, index: usize) -> &[u8] {
        &self.data[index]
    }

    /// Get the length.
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// Check if empty.
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Get as slice.
    pub fn as_slice(&self) -> &[Vec<u8>] {
        &self.data
    }

    /// Select by indices.
    pub fn select(&self, selection: &SelectionVector) -> Self {
        let data: Vec<Vec<u8>> = selection
            .iter()
            .map(|&i| self.data[i as usize].clone())
            .collect();
        Self { data }
    }

    /// Compare equal to scalar.
    pub fn compare_eq(&self, scalar: &[u8]) -> BoolColumn {
        BoolColumn::from_vec(self.data.iter().map(|v| v.as_slice() == scalar).collect())
    }

    /// Get lengths of all binary values.
    pub fn lengths(&self) -> Int64Column {
        Int64Column::from_vec(self.data.iter().map(|v| v.len() as i64).collect())
    }
}

/// Nullable column wrapper.
#[derive(Debug, Clone)]
pub struct NullableColumn {
    /// Underlying column data.
    pub inner: TypedColumn,
    /// Validity bitmap (true = not null).
    pub validity: Vec<bool>,
}

impl NullableColumn {
    /// Create a new nullable column.
    pub fn new(inner: TypedColumn, validity: Vec<bool>) -> Self {
        assert_eq!(inner.len(), validity.len());
        Self { inner, validity }
    }

    /// Create from column with all non-null values.
    pub fn from_column(inner: TypedColumn) -> Self {
        let len = inner.len();
        Self {
            inner,
            validity: vec![true; len],
        }
    }

    /// Get the length.
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Check if empty.
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    /// Check if value at index is null.
    pub fn is_null(&self, index: usize) -> bool {
        !self.validity[index]
    }

    /// Get null bitmap.
    pub fn is_null_column(&self) -> BoolColumn {
        BoolColumn::from_vec(self.validity.iter().map(|&v| !v).collect())
    }

    /// Get non-null bitmap.
    pub fn is_not_null_column(&self) -> BoolColumn {
        BoolColumn::from_vec(self.validity.clone())
    }

    /// Count null values.
    pub fn null_count(&self) -> usize {
        self.validity.iter().filter(|&&v| !v).count()
    }

    /// Count non-null values.
    pub fn non_null_count(&self) -> usize {
        self.validity.iter().filter(|&&v| v).count()
    }

    /// Select by indices.
    pub fn select(&self, selection: &SelectionVector) -> Self {
        let validity: Vec<bool> = selection
            .iter()
            .map(|&i| self.validity[i as usize])
            .collect();
        Self {
            inner: self.inner.select(selection),
            validity,
        }
    }

    /// Get the inner column.
    pub fn inner(&self) -> &TypedColumn {
        &self.inner
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bool_column() {
        let col = BoolColumn::from_vec(vec![true, false, true, false, true]);
        assert_eq!(col.len(), 5);
        assert_eq!(col.get(0), true);
        assert_eq!(col.get(1), false);
        assert_eq!(col.count_true(), 3);
    }

    #[test]
    fn test_bool_column_logical_ops() {
        let a = BoolColumn::from_vec(vec![true, true, false, false]);
        let b = BoolColumn::from_vec(vec![true, false, true, false]);

        let and_result = a.and(&b);
        assert_eq!(and_result.as_slice(), &[true, false, false, false]);

        let or_result = a.or(&b);
        assert_eq!(or_result.as_slice(), &[true, true, true, false]);

        let not_result = a.not();
        assert_eq!(not_result.as_slice(), &[false, false, true, true]);
    }

    #[test]
    fn test_int32_column() {
        let col = Int32Column::from_vec(vec![1, 2, 3, 4, 5]);
        assert_eq!(col.len(), 5);
        assert_eq!(col.get(2), 3);
        assert_eq!(col.sum(), 15);
        assert_eq!(col.min(), Some(1));
        assert_eq!(col.max(), Some(5));
    }

    #[test]
    fn test_int32_column_comparisons() {
        let col = Int32Column::from_vec(vec![1, 2, 3, 4, 5]);

        let eq = col.compare_eq(3);
        assert_eq!(eq.as_slice(), &[false, false, true, false, false]);

        let lt = col.compare_lt(3);
        assert_eq!(lt.as_slice(), &[true, true, false, false, false]);

        let gt = col.compare_gt(3);
        assert_eq!(gt.as_slice(), &[false, false, false, true, true]);
    }

    #[test]
    fn test_int64_column() {
        let col = Int64Column::from_vec(vec![10, 20, 30, 40, 50]);
        assert_eq!(col.len(), 5);
        assert_eq!(col.sum(), 150);
        assert_eq!(col.avg(), Some(30.0));
    }

    #[test]
    fn test_int64_column_is_in() {
        let col = Int64Column::from_vec(vec![1, 2, 3, 4, 5]);
        let result = col.is_in(&[2, 4]);
        assert_eq!(result.as_slice(), &[false, true, false, true, false]);
    }

    #[test]
    fn test_int64_column_between() {
        let col = Int64Column::from_vec(vec![1, 2, 3, 4, 5]);
        let result = col.between(2, 4);
        assert_eq!(result.as_slice(), &[false, true, true, true, false]);
    }

    #[test]
    fn test_float64_column() {
        let col = Float64Column::from_vec(vec![1.0, 2.0, 3.0, 4.0, 5.0]);
        assert_eq!(col.len(), 5);
        assert_eq!(col.sum(), 15.0);
        assert_eq!(col.avg(), Some(3.0));
        assert_eq!(col.min(), Some(1.0));
        assert_eq!(col.max(), Some(5.0));
    }

    #[test]
    fn test_float64_column_comparisons() {
        let col = Float64Column::from_vec(vec![1.0, 2.0, 3.0, 4.0, 5.0]);

        let lt = col.compare_lt(3.0);
        assert_eq!(lt.as_slice(), &[true, true, false, false, false]);

        let between = col.between(2.0, 4.0);
        assert_eq!(between.as_slice(), &[false, true, true, true, false]);
    }

    #[test]
    fn test_string_column() {
        let col = StringColumn::from_vec(vec![
            "apple".to_string(),
            "banana".to_string(),
            "cherry".to_string(),
        ]);
        assert_eq!(col.len(), 3);
        assert_eq!(col.get(1), "banana");
    }

    #[test]
    fn test_string_column_comparisons() {
        let col = StringColumn::from_vec(vec![
            "apple".to_string(),
            "banana".to_string(),
            "apricot".to_string(),
        ]);

        let eq = col.compare_eq("banana");
        assert_eq!(eq.as_slice(), &[false, true, false]);

        let starts = col.starts_with("ap");
        assert_eq!(starts.as_slice(), &[true, false, true]);

        let contains = col.contains("an");
        assert_eq!(contains.as_slice(), &[false, true, false]);
    }

    #[test]
    fn test_string_column_is_in() {
        let col = StringColumn::from_vec(vec![
            "a".to_string(),
            "b".to_string(),
            "c".to_string(),
        ]);
        let result = col.is_in(&["a", "c"]);
        assert_eq!(result.as_slice(), &[true, false, true]);
    }

    #[test]
    fn test_binary_column() {
        let col = BinaryColumn::from_vec(vec![
            vec![1, 2, 3],
            vec![4, 5],
            vec![6, 7, 8, 9],
        ]);
        assert_eq!(col.len(), 3);
        assert_eq!(col.get(0), &[1, 2, 3]);

        let lengths = col.lengths();
        assert_eq!(lengths.as_slice(), &[3, 2, 4]);
    }

    #[test]
    fn test_nullable_column() {
        let inner = TypedColumn::Int64(Int64Column::from_vec(vec![1, 2, 3, 4, 5]));
        let validity = vec![true, false, true, false, true];
        let col = NullableColumn::new(inner, validity);

        assert_eq!(col.len(), 5);
        assert!(!col.is_null(0));
        assert!(col.is_null(1));
        assert_eq!(col.null_count(), 2);
        assert_eq!(col.non_null_count(), 3);
    }

    #[test]
    fn test_typed_column_select() {
        let col = TypedColumn::Int64(Int64Column::from_vec(vec![10, 20, 30, 40, 50]));
        let selection = SelectionVector::from_indices(vec![1, 3]);

        let selected = col.select(&selection);
        let int_col = selected.as_int64().unwrap();
        assert_eq!(int_col.as_slice(), &[20, 40]);
    }

    #[test]
    fn test_typed_column_type_name() {
        assert_eq!(TypedColumn::Bool(BoolColumn::new()).type_name(), "bool");
        assert_eq!(TypedColumn::Int32(Int32Column::new()).type_name(), "int32");
        assert_eq!(TypedColumn::Int64(Int64Column::new()).type_name(), "int64");
        assert_eq!(TypedColumn::Float32(Float32Column::new()).type_name(), "float32");
        assert_eq!(TypedColumn::Float64(Float64Column::new()).type_name(), "float64");
        assert_eq!(TypedColumn::String(StringColumn::new()).type_name(), "string");
        assert_eq!(TypedColumn::Binary(BinaryColumn::new()).type_name(), "binary");
    }

    #[test]
    fn test_bool_column_to_selection() {
        let col = BoolColumn::from_vec(vec![true, false, true, false, true]);
        let selection = col.to_selection();
        let indices: Vec<u32> = selection.iter().copied().collect();
        assert_eq!(indices, vec![0, 2, 4]);
    }
}
