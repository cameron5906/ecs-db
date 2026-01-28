//! Column batch and selection vector for vectorized processing.

use std::collections::HashMap;

use uuid::Uuid;

use super::column::TypedColumn;
use super::DEFAULT_BATCH_SIZE;

/// A column-oriented batch of entity data.
///
/// This is the core data structure for vectorized processing. It stores
/// entity IDs and optional component columns in a columnar format.
#[derive(Debug, Clone)]
pub struct ColumnBatch {
    /// Entity IDs for this batch.
    entity_ids: Vec<Uuid>,

    /// Component columns keyed by component type name.
    columns: HashMap<String, TypedColumn>,

    /// Selection vector (indices of active rows).
    selection: Option<SelectionVector>,

    /// Batch capacity.
    capacity: usize,
}

impl ColumnBatch {
    /// Create a new empty batch with the given capacity.
    pub fn new(capacity: usize) -> Self {
        Self {
            entity_ids: Vec::with_capacity(capacity),
            columns: HashMap::new(),
            selection: None,
            capacity,
        }
    }

    /// Create a batch with default capacity.
    pub fn with_default_capacity() -> Self {
        Self::new(DEFAULT_BATCH_SIZE)
    }

    /// Create a batch from entity IDs.
    pub fn from_entity_ids(entity_ids: Vec<Uuid>) -> Self {
        let capacity = entity_ids.len();
        Self {
            entity_ids,
            columns: HashMap::new(),
            selection: None,
            capacity,
        }
    }

    /// Push an entity ID to the batch.
    pub fn push_entity(&mut self, entity_id: Uuid) {
        self.entity_ids.push(entity_id);
    }

    /// Get entity ID at index.
    pub fn get_entity(&self, index: usize) -> Uuid {
        self.entity_ids[index]
    }

    /// Get all entity IDs.
    pub fn entity_ids(&self) -> &[Uuid] {
        &self.entity_ids
    }

    /// Get the number of rows in the batch (before selection).
    pub fn len(&self) -> usize {
        self.entity_ids.len()
    }

    /// Get the number of active rows (after selection).
    pub fn active_len(&self) -> usize {
        match &self.selection {
            Some(sel) => sel.len(),
            None => self.entity_ids.len(),
        }
    }

    /// Check if the batch is empty.
    pub fn is_empty(&self) -> bool {
        self.entity_ids.is_empty()
    }

    /// Get the batch capacity.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Add a component column to the batch.
    ///
    /// # Panics
    ///
    /// Panics if the column length doesn't match the batch length.
    pub fn add_column(&mut self, name: impl Into<String>, column: TypedColumn) {
        assert_eq!(
            column.len(),
            self.entity_ids.len(),
            "Column length must match batch length"
        );
        self.columns.insert(name.into(), column);
    }

    /// Get a column by name.
    pub fn get_column(&self, name: &str) -> Option<&TypedColumn> {
        self.columns.get(name)
    }

    /// Get a mutable column by name.
    pub fn get_column_mut(&mut self, name: &str) -> Option<&mut TypedColumn> {
        self.columns.get_mut(name)
    }

    /// Check if a column exists.
    pub fn has_column(&self, name: &str) -> bool {
        self.columns.contains_key(name)
    }

    /// Get all column names.
    pub fn column_names(&self) -> impl Iterator<Item = &str> {
        self.columns.keys().map(|s| s.as_str())
    }

    /// Get the number of columns.
    pub fn column_count(&self) -> usize {
        self.columns.len()
    }

    /// Get all columns.
    pub fn columns(&self) -> &HashMap<String, TypedColumn> {
        &self.columns
    }

    /// Get the current selection vector.
    pub fn selection(&self) -> Option<&SelectionVector> {
        self.selection.as_ref()
    }

    /// Apply a selection filter.
    pub fn apply_selection(&mut self, selection: SelectionVector) {
        self.selection = Some(selection);
    }

    /// Clear the selection (all rows become active).
    pub fn clear_selection(&mut self) {
        self.selection = None;
    }

    /// Check if a selection is active.
    pub fn has_selection(&self) -> bool {
        self.selection.is_some()
    }

    /// Get an iterator over active entity IDs.
    pub fn active_entity_iter(&self) -> impl Iterator<Item = Uuid> + '_ {
        match &self.selection {
            Some(sel) => {
                let entity_ids = &self.entity_ids;
                Box::new(sel.iter().map(move |&i| entity_ids[i as usize]))
                    as Box<dyn Iterator<Item = Uuid>>
            }
            None => Box::new(self.entity_ids.iter().copied()),
        }
    }

    /// Materialize selection into a new compact batch.
    ///
    /// Returns a new batch containing only the selected rows with no selection vector.
    pub fn compact(&self) -> Self {
        match &self.selection {
            None => self.clone(),
            Some(sel) => {
                let entity_ids: Vec<Uuid> = sel
                    .iter()
                    .map(|&i| self.entity_ids[i as usize])
                    .collect();

                let mut columns = HashMap::new();
                for (name, column) in &self.columns {
                    columns.insert(name.clone(), column.select(sel));
                }

                Self {
                    entity_ids,
                    columns,
                    selection: None,
                    capacity: sel.len(),
                }
            }
        }
    }

    /// Merge another batch into this one.
    ///
    /// Both batches must have the same columns. The other batch is compacted first.
    pub fn merge(&mut self, other: &ColumnBatch) {
        let other = other.compact();
        self.entity_ids.extend(other.entity_ids);

        for (name, column) in other.columns {
            if let Some(existing) = self.columns.get_mut(&name) {
                *existing = merge_columns(existing, &column);
            }
        }
    }

    /// Split the batch at the given index.
    pub fn split_at(&self, mid: usize) -> (ColumnBatch, ColumnBatch) {
        let mid = mid.min(self.entity_ids.len());

        let (left_ids, right_ids) = self.entity_ids.split_at(mid);

        let mut left_columns = HashMap::new();
        let mut right_columns = HashMap::new();

        for (name, column) in &self.columns {
            let (left_col, right_col) = split_column(column, mid);
            left_columns.insert(name.clone(), left_col);
            right_columns.insert(name.clone(), right_col);
        }

        (
            ColumnBatch {
                entity_ids: left_ids.to_vec(),
                columns: left_columns,
                selection: None,
                capacity: mid,
            },
            ColumnBatch {
                entity_ids: right_ids.to_vec(),
                columns: right_columns,
                selection: None,
                capacity: self.entity_ids.len() - mid,
            },
        )
    }

    /// Truncate the batch to the given length.
    pub fn truncate(&mut self, len: usize) {
        if len < self.entity_ids.len() {
            self.entity_ids.truncate(len);
            for column in self.columns.values_mut() {
                truncate_column(column, len);
            }
            self.selection = None;
        }
    }

    /// Create a batch with only the specified columns.
    pub fn project(&self, column_names: &[&str]) -> ColumnBatch {
        let mut columns = HashMap::new();
        for name in column_names {
            if let Some(column) = self.columns.get(*name) {
                columns.insert(name.to_string(), column.clone());
            }
        }

        ColumnBatch {
            entity_ids: self.entity_ids.clone(),
            columns,
            selection: self.selection.clone(),
            capacity: self.capacity,
        }
    }
}

impl Default for ColumnBatch {
    fn default() -> Self {
        Self::with_default_capacity()
    }
}

/// Selection vector for filtering rows.
///
/// Contains indices of active (selected) rows in a batch.
#[derive(Debug, Clone, Default)]
pub struct SelectionVector {
    indices: Vec<u32>,
}

impl SelectionVector {
    /// Create an empty selection vector.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create with capacity.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            indices: Vec::with_capacity(capacity),
        }
    }

    /// Create from indices.
    pub fn from_indices(indices: Vec<u32>) -> Self {
        Self { indices }
    }

    /// Create from a boolean vector.
    pub fn from_bools(bools: &[bool]) -> Self {
        let indices: Vec<u32> = bools
            .iter()
            .enumerate()
            .filter_map(|(i, &b)| if b { Some(i as u32) } else { None })
            .collect();
        Self { indices }
    }

    /// Create a selection vector including all indices up to len.
    pub fn all(len: usize) -> Self {
        Self {
            indices: (0..len as u32).collect(),
        }
    }

    /// Push an index.
    pub fn push(&mut self, index: u32) {
        self.indices.push(index);
    }

    /// Get the number of selected indices.
    pub fn len(&self) -> usize {
        self.indices.len()
    }

    /// Check if empty.
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    /// Get an iterator over indices.
    pub fn iter(&self) -> impl Iterator<Item = &u32> {
        self.indices.iter()
    }

    /// Get index at position.
    pub fn get(&self, pos: usize) -> u32 {
        self.indices[pos]
    }

    /// Get as slice.
    pub fn as_slice(&self) -> &[u32] {
        &self.indices
    }

    /// Intersect with another selection (AND operation).
    pub fn intersect(&self, other: &SelectionVector) -> SelectionVector {
        use std::collections::HashSet;
        let set: HashSet<u32> = other.indices.iter().copied().collect();
        let indices: Vec<u32> = self
            .indices
            .iter()
            .filter(|i| set.contains(i))
            .copied()
            .collect();
        SelectionVector { indices }
    }

    /// Union with another selection (OR operation).
    pub fn union(&self, other: &SelectionVector) -> SelectionVector {
        use std::collections::BTreeSet;
        let mut set: BTreeSet<u32> = self.indices.iter().copied().collect();
        set.extend(other.indices.iter());
        SelectionVector {
            indices: set.into_iter().collect(),
        }
    }

    /// Invert the selection (NOT operation).
    ///
    /// Returns indices NOT in this selection, up to total_len.
    pub fn invert(&self, total_len: usize) -> SelectionVector {
        use std::collections::HashSet;
        let set: HashSet<u32> = self.indices.iter().copied().collect();
        let indices: Vec<u32> = (0..total_len as u32)
            .filter(|i| !set.contains(i))
            .collect();
        SelectionVector { indices }
    }

    /// Check if an index is selected.
    pub fn contains(&self, index: u32) -> bool {
        self.indices.contains(&index)
    }

    /// Sort the indices.
    pub fn sort(&mut self) {
        self.indices.sort_unstable();
    }

    /// Remove duplicates (assumes sorted).
    pub fn dedup(&mut self) {
        self.indices.dedup();
    }
}

impl IntoIterator for SelectionVector {
    type Item = u32;
    type IntoIter = std::vec::IntoIter<u32>;

    fn into_iter(self) -> Self::IntoIter {
        self.indices.into_iter()
    }
}

impl<'a> IntoIterator for &'a SelectionVector {
    type Item = &'a u32;
    type IntoIter = std::slice::Iter<'a, u32>;

    fn into_iter(self) -> Self::IntoIter {
        self.indices.iter()
    }
}

impl FromIterator<u32> for SelectionVector {
    fn from_iter<T: IntoIterator<Item = u32>>(iter: T) -> Self {
        Self {
            indices: iter.into_iter().collect(),
        }
    }
}

fn merge_columns(existing: &TypedColumn, other: &TypedColumn) -> TypedColumn {
    use super::column::*;

    match (existing, other) {
        (TypedColumn::Bool(a), TypedColumn::Bool(b)) => {
            let mut data = a.as_slice().to_vec();
            data.extend(b.as_slice());
            TypedColumn::Bool(BoolColumn::from_vec(data))
        }
        (TypedColumn::Int32(a), TypedColumn::Int32(b)) => {
            let mut data = a.as_slice().to_vec();
            data.extend(b.as_slice());
            TypedColumn::Int32(Int32Column::from_vec(data))
        }
        (TypedColumn::Int64(a), TypedColumn::Int64(b)) => {
            let mut data = a.as_slice().to_vec();
            data.extend(b.as_slice());
            TypedColumn::Int64(Int64Column::from_vec(data))
        }
        (TypedColumn::Float32(a), TypedColumn::Float32(b)) => {
            let mut data = a.as_slice().to_vec();
            data.extend(b.as_slice());
            TypedColumn::Float32(Float32Column::from_vec(data))
        }
        (TypedColumn::Float64(a), TypedColumn::Float64(b)) => {
            let mut data = a.as_slice().to_vec();
            data.extend(b.as_slice());
            TypedColumn::Float64(Float64Column::from_vec(data))
        }
        (TypedColumn::String(a), TypedColumn::String(b)) => {
            let mut data = a.as_slice().to_vec();
            data.extend(b.as_slice().iter().cloned());
            TypedColumn::String(StringColumn::from_vec(data))
        }
        (TypedColumn::Binary(a), TypedColumn::Binary(b)) => {
            let mut data = a.as_slice().to_vec();
            data.extend(b.as_slice().iter().cloned());
            TypedColumn::Binary(BinaryColumn::from_vec(data))
        }
        _ => existing.clone(),
    }
}

fn split_column(column: &TypedColumn, mid: usize) -> (TypedColumn, TypedColumn) {
    use super::column::*;

    match column {
        TypedColumn::Bool(c) => {
            let (left, right) = c.as_slice().split_at(mid);
            (
                TypedColumn::Bool(BoolColumn::from_vec(left.to_vec())),
                TypedColumn::Bool(BoolColumn::from_vec(right.to_vec())),
            )
        }
        TypedColumn::Int32(c) => {
            let (left, right) = c.as_slice().split_at(mid);
            (
                TypedColumn::Int32(Int32Column::from_vec(left.to_vec())),
                TypedColumn::Int32(Int32Column::from_vec(right.to_vec())),
            )
        }
        TypedColumn::Int64(c) => {
            let (left, right) = c.as_slice().split_at(mid);
            (
                TypedColumn::Int64(Int64Column::from_vec(left.to_vec())),
                TypedColumn::Int64(Int64Column::from_vec(right.to_vec())),
            )
        }
        TypedColumn::Float32(c) => {
            let (left, right) = c.as_slice().split_at(mid);
            (
                TypedColumn::Float32(Float32Column::from_vec(left.to_vec())),
                TypedColumn::Float32(Float32Column::from_vec(right.to_vec())),
            )
        }
        TypedColumn::Float64(c) => {
            let (left, right) = c.as_slice().split_at(mid);
            (
                TypedColumn::Float64(Float64Column::from_vec(left.to_vec())),
                TypedColumn::Float64(Float64Column::from_vec(right.to_vec())),
            )
        }
        TypedColumn::String(c) => {
            let (left, right) = c.as_slice().split_at(mid);
            (
                TypedColumn::String(StringColumn::from_vec(left.to_vec())),
                TypedColumn::String(StringColumn::from_vec(right.to_vec())),
            )
        }
        TypedColumn::Binary(c) => {
            let (left, right) = c.as_slice().split_at(mid);
            (
                TypedColumn::Binary(BinaryColumn::from_vec(left.to_vec())),
                TypedColumn::Binary(BinaryColumn::from_vec(right.to_vec())),
            )
        }
        TypedColumn::Nullable(c) => {
            let (left_inner, right_inner) = split_column(&c.inner, mid);
            let (left_valid, right_valid) = c.validity.split_at(mid);
            (
                TypedColumn::Nullable(Box::new(NullableColumn::new(
                    left_inner,
                    left_valid.to_vec(),
                ))),
                TypedColumn::Nullable(Box::new(NullableColumn::new(
                    right_inner,
                    right_valid.to_vec(),
                ))),
            )
        }
    }
}

fn truncate_column(column: &mut TypedColumn, len: usize) {
    use super::column::*;

    match column {
        TypedColumn::Bool(c) => {
            let mut data = c.as_slice().to_vec();
            data.truncate(len);
            *c = BoolColumn::from_vec(data);
        }
        TypedColumn::Int32(c) => {
            let mut data = c.as_slice().to_vec();
            data.truncate(len);
            *c = Int32Column::from_vec(data);
        }
        TypedColumn::Int64(c) => {
            let mut data = c.as_slice().to_vec();
            data.truncate(len);
            *c = Int64Column::from_vec(data);
        }
        TypedColumn::Float32(c) => {
            let mut data = c.as_slice().to_vec();
            data.truncate(len);
            *c = Float32Column::from_vec(data);
        }
        TypedColumn::Float64(c) => {
            let mut data = c.as_slice().to_vec();
            data.truncate(len);
            *c = Float64Column::from_vec(data);
        }
        TypedColumn::String(c) => {
            let mut data = c.as_slice().to_vec();
            data.truncate(len);
            *c = StringColumn::from_vec(data);
        }
        TypedColumn::Binary(c) => {
            let mut data = c.as_slice().to_vec();
            data.truncate(len);
            *c = BinaryColumn::from_vec(data);
        }
        TypedColumn::Nullable(c) => {
            truncate_column(&mut c.inner, len);
            c.validity.truncate(len);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::vectorized::column::Int64Column;

    fn make_ids(count: usize) -> Vec<Uuid> {
        (0..count).map(|_| Uuid::new_v4()).collect()
    }

    #[test]
    fn test_column_batch_new() {
        let batch = ColumnBatch::new(100);
        assert!(batch.is_empty());
        assert_eq!(batch.capacity(), 100);
        assert_eq!(batch.column_count(), 0);
    }

    #[test]
    fn test_column_batch_from_entity_ids() {
        let ids = make_ids(5);
        let batch = ColumnBatch::from_entity_ids(ids.clone());

        assert_eq!(batch.len(), 5);
        assert_eq!(batch.entity_ids(), ids.as_slice());
    }

    #[test]
    fn test_column_batch_push_entity() {
        let mut batch = ColumnBatch::new(10);
        let id = Uuid::new_v4();
        batch.push_entity(id);

        assert_eq!(batch.len(), 1);
        assert_eq!(batch.get_entity(0), id);
    }

    #[test]
    fn test_column_batch_add_column() {
        let ids = make_ids(3);
        let mut batch = ColumnBatch::from_entity_ids(ids);

        let values = Int64Column::from_vec(vec![10, 20, 30]);
        batch.add_column("score", TypedColumn::Int64(values));

        assert!(batch.has_column("score"));
        assert_eq!(batch.column_count(), 1);

        let col = batch.get_column("score").unwrap();
        assert_eq!(col.as_int64().unwrap().as_slice(), &[10, 20, 30]);
    }

    #[test]
    fn test_column_batch_apply_selection() {
        let ids = make_ids(5);
        let mut batch = ColumnBatch::from_entity_ids(ids.clone());

        let selection = SelectionVector::from_indices(vec![1, 3]);
        batch.apply_selection(selection);

        assert!(batch.has_selection());
        assert_eq!(batch.len(), 5);
        assert_eq!(batch.active_len(), 2);

        let active: Vec<Uuid> = batch.active_entity_iter().collect();
        assert_eq!(active, vec![ids[1], ids[3]]);
    }

    #[test]
    fn test_column_batch_compact() {
        let ids = make_ids(5);
        let mut batch = ColumnBatch::from_entity_ids(ids.clone());

        let values = Int64Column::from_vec(vec![10, 20, 30, 40, 50]);
        batch.add_column("score", TypedColumn::Int64(values));

        let selection = SelectionVector::from_indices(vec![1, 3]);
        batch.apply_selection(selection);

        let compacted = batch.compact();
        assert_eq!(compacted.len(), 2);
        assert!(!compacted.has_selection());
        assert_eq!(compacted.entity_ids(), &[ids[1], ids[3]]);

        let col = compacted.get_column("score").unwrap();
        assert_eq!(col.as_int64().unwrap().as_slice(), &[20, 40]);
    }

    #[test]
    fn test_column_batch_split() {
        let ids = make_ids(10);
        let batch = ColumnBatch::from_entity_ids(ids);

        let (left, right) = batch.split_at(3);
        assert_eq!(left.len(), 3);
        assert_eq!(right.len(), 7);
    }

    #[test]
    fn test_column_batch_truncate() {
        let ids = make_ids(10);
        let mut batch = ColumnBatch::from_entity_ids(ids);

        let values = Int64Column::from_vec(vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
        batch.add_column("num", TypedColumn::Int64(values));

        batch.truncate(5);
        assert_eq!(batch.len(), 5);

        let col = batch.get_column("num").unwrap();
        assert_eq!(col.as_int64().unwrap().as_slice(), &[1, 2, 3, 4, 5]);
    }

    #[test]
    fn test_column_batch_project() {
        let ids = make_ids(3);
        let mut batch = ColumnBatch::from_entity_ids(ids);

        batch.add_column("a", TypedColumn::Int64(Int64Column::from_vec(vec![1, 2, 3])));
        batch.add_column("b", TypedColumn::Int64(Int64Column::from_vec(vec![4, 5, 6])));
        batch.add_column("c", TypedColumn::Int64(Int64Column::from_vec(vec![7, 8, 9])));

        let projected = batch.project(&["a", "c"]);
        assert_eq!(projected.column_count(), 2);
        assert!(projected.has_column("a"));
        assert!(!projected.has_column("b"));
        assert!(projected.has_column("c"));
    }

    #[test]
    fn test_selection_vector_from_bools() {
        let bools = vec![true, false, true, false, true];
        let selection = SelectionVector::from_bools(&bools);

        assert_eq!(selection.len(), 3);
        let indices: Vec<u32> = selection.iter().copied().collect();
        assert_eq!(indices, vec![0, 2, 4]);
    }

    #[test]
    fn test_selection_vector_all() {
        let selection = SelectionVector::all(5);
        assert_eq!(selection.len(), 5);
        let indices: Vec<u32> = selection.iter().copied().collect();
        assert_eq!(indices, vec![0, 1, 2, 3, 4]);
    }

    #[test]
    fn test_selection_vector_intersect() {
        let a = SelectionVector::from_indices(vec![0, 1, 2, 3]);
        let b = SelectionVector::from_indices(vec![2, 3, 4, 5]);

        let result = a.intersect(&b);
        let indices: Vec<u32> = result.iter().copied().collect();
        assert_eq!(indices, vec![2, 3]);
    }

    #[test]
    fn test_selection_vector_union() {
        let a = SelectionVector::from_indices(vec![0, 1, 2]);
        let b = SelectionVector::from_indices(vec![2, 3, 4]);

        let result = a.union(&b);
        let indices: Vec<u32> = result.iter().copied().collect();
        assert_eq!(indices, vec![0, 1, 2, 3, 4]);
    }

    #[test]
    fn test_selection_vector_invert() {
        let selection = SelectionVector::from_indices(vec![1, 3]);
        let inverted = selection.invert(5);

        let indices: Vec<u32> = inverted.iter().copied().collect();
        assert_eq!(indices, vec![0, 2, 4]);
    }

    #[test]
    fn test_selection_vector_contains() {
        let selection = SelectionVector::from_indices(vec![1, 3, 5]);
        assert!(selection.contains(3));
        assert!(!selection.contains(2));
    }

    #[test]
    fn test_selection_vector_into_iter() {
        let selection = SelectionVector::from_indices(vec![1, 2, 3]);
        let indices: Vec<u32> = selection.into_iter().collect();
        assert_eq!(indices, vec![1, 2, 3]);
    }

    #[test]
    fn test_selection_vector_from_iter() {
        let selection: SelectionVector = vec![1u32, 2, 3].into_iter().collect();
        assert_eq!(selection.len(), 3);
    }
}
