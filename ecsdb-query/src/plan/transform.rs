//! Transformer pattern for plan tree rewriting.
//!
//! This module provides the `PlanTransformer` trait for transforming plan trees,
//! enabling query optimization through plan rewriting.

use super::PlanSet;

/// Transformer trait for rewriting plan trees.
///
/// Implement this trait to transform plan nodes during optimization.
/// The transformer visits nodes bottom-up by default, allowing child
/// transformations to complete before parent transformations.
///
/// # Example
///
/// ```rust
/// use ecsdb_query::plan::{PlanTransformer, PlanSet, ComponentRef};
///
/// struct SimplifyEmptyUnion;
///
/// impl PlanTransformer for SimplifyEmptyUnion {
///     type Error = std::convert::Infallible;
///
///     fn transform(&mut self, plan: PlanSet) -> Result<PlanSet, Self::Error> {
///         // Simplify single-element unions to their child
///         match plan {
///             PlanSet::Union(sets) if sets.len() == 1 => {
///                 Ok(*sets.into_iter().next().unwrap())
///             }
///             other => Ok(other),
///         }
///     }
/// }
/// ```
pub trait PlanTransformer {
    /// The error type that can occur during transformation.
    type Error;

    /// Transform a plan node, returning the transformed node.
    ///
    /// This method is called for each node after its children have been transformed.
    fn transform(&mut self, plan: PlanSet) -> Result<PlanSet, Self::Error>;

    /// Transform a plan tree recursively (bottom-up).
    ///
    /// Children are transformed first, then the parent node is transformed.
    fn transform_recursive(&mut self, plan: PlanSet) -> Result<PlanSet, Self::Error> {
        let transformed_children = match plan {
            PlanSet::Base => PlanSet::Base,
            PlanSet::IdScan(ids) => PlanSet::IdScan(ids),
            PlanSet::ComponentFilter {
                component,
                predicates,
            } => PlanSet::ComponentFilter {
                component,
                predicates,
            },
            PlanSet::Union(sets) => {
                let transformed: Result<Vec<_>, _> = sets
                    .into_iter()
                    .map(|s| self.transform_recursive(*s).map(Box::new))
                    .collect();
                PlanSet::Union(transformed?)
            }
            PlanSet::Intersect(sets) => {
                let transformed: Result<Vec<_>, _> = sets
                    .into_iter()
                    .map(|s| self.transform_recursive(*s).map(Box::new))
                    .collect();
                PlanSet::Intersect(transformed?)
            }
            PlanSet::Except { left, right } => PlanSet::Except {
                left: Box::new(self.transform_recursive(*left)?),
                right: Box::new(self.transform_recursive(*right)?),
            },
            PlanSet::HasRelationship {
                direction,
                relationship_type,
                child_set,
            } => PlanSet::HasRelationship {
                direction,
                relationship_type,
                child_set: Box::new(self.transform_recursive(*child_set)?),
            },
            PlanSet::AsOf { timestamp, inner } => PlanSet::AsOf {
                timestamp,
                inner: Box::new(self.transform_recursive(*inner)?),
            },
            PlanSet::During { from, to, inner } => PlanSet::During {
                from,
                to,
                inner: Box::new(self.transform_recursive(*inner)?),
            },
            PlanSet::Aggregate {
                source,
                selections,
                group_by,
            } => PlanSet::Aggregate {
                source: Box::new(self.transform_recursive(*source)?),
                selections,
                group_by,
            },
            PlanSet::OwnedBy { user_id, inner } => PlanSet::OwnedBy {
                user_id,
                inner: Box::new(self.transform_recursive(*inner)?),
            },
            PlanSet::CreatedBy { user_id, inner } => PlanSet::CreatedBy {
                user_id,
                inner: Box::new(self.transform_recursive(*inner)?),
            },
            PlanSet::Changed {
                from,
                to,
                components,
            } => PlanSet::Changed {
                from,
                to,
                components,
            },
            PlanSet::Filter { source, condition } => PlanSet::Filter {
                source: Box::new(self.transform_recursive(*source)?),
                condition,
            },
            PlanSet::IndexScan {
                component,
                index,
                index_predicates,
                residual_predicates,
                estimated_cost,
            } => PlanSet::IndexScan {
                component,
                index,
                index_predicates,
                residual_predicates,
                estimated_cost,
            },
        };

        self.transform(transformed_children)
    }
}

/// Identity transformer that returns plans unchanged.
///
/// Useful as a base for composition or testing.
pub struct IdentityTransformer;

impl PlanTransformer for IdentityTransformer {
    type Error = std::convert::Infallible;

    fn transform(&mut self, plan: PlanSet) -> Result<PlanSet, Self::Error> {
        Ok(plan)
    }
}

/// Transformer that simplifies single-element unions and intersects.
pub struct SimplifySingleElement;

impl PlanTransformer for SimplifySingleElement {
    type Error = std::convert::Infallible;

    fn transform(&mut self, plan: PlanSet) -> Result<PlanSet, Self::Error> {
        match plan {
            PlanSet::Union(mut sets) if sets.len() == 1 => Ok(*sets.remove(0)),
            PlanSet::Intersect(mut sets) if sets.len() == 1 => Ok(*sets.remove(0)),
            other => Ok(other),
        }
    }
}

/// Transformer that flattens nested unions and intersects.
///
/// For example, `Union([Union([A, B]), C])` becomes `Union([A, B, C])`.
pub struct FlattenSetOps;

impl PlanTransformer for FlattenSetOps {
    type Error = std::convert::Infallible;

    fn transform(&mut self, plan: PlanSet) -> Result<PlanSet, Self::Error> {
        match plan {
            PlanSet::Union(sets) => {
                let mut flattened = Vec::new();
                for set in sets {
                    match *set {
                        PlanSet::Union(inner_sets) => {
                            flattened.extend(inner_sets);
                        }
                        other => flattened.push(Box::new(other)),
                    }
                }
                Ok(PlanSet::Union(flattened))
            }
            PlanSet::Intersect(sets) => {
                let mut flattened = Vec::new();
                for set in sets {
                    match *set {
                        PlanSet::Intersect(inner_sets) => {
                            flattened.extend(inner_sets);
                        }
                        other => flattened.push(Box::new(other)),
                    }
                }
                Ok(PlanSet::Intersect(flattened))
            }
            other => Ok(other),
        }
    }
}

/// Compose multiple transformers into a single transformer.
///
/// Transformers are applied in order.
pub struct ComposedTransformer<T1, T2> {
    first: T1,
    second: T2,
}

impl<T1, T2> ComposedTransformer<T1, T2>
where
    T1: PlanTransformer,
    T2: PlanTransformer<Error = T1::Error>,
{
    /// Create a new composed transformer.
    pub fn new(first: T1, second: T2) -> Self {
        Self { first, second }
    }
}

impl<T1, T2> PlanTransformer for ComposedTransformer<T1, T2>
where
    T1: PlanTransformer,
    T2: PlanTransformer<Error = T1::Error>,
{
    type Error = T1::Error;

    fn transform(&mut self, plan: PlanSet) -> Result<PlanSet, Self::Error> {
        let intermediate = self.first.transform(plan)?;
        self.second.transform(intermediate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::ComponentRef;

    #[test]
    fn test_identity_transformer() {
        let plan = PlanSet::component_filter(ComponentRef::new("Position"), vec![]);
        let mut transformer = IdentityTransformer;
        let result = transformer.transform_recursive(plan.clone()).unwrap();
        assert_eq!(result, plan);
    }

    #[test]
    fn test_simplify_single_union() {
        let inner = PlanSet::component_filter(ComponentRef::new("Position"), vec![]);
        let plan = PlanSet::Union(vec![Box::new(inner.clone())]);

        let mut transformer = SimplifySingleElement;
        let result = transformer.transform_recursive(plan).unwrap();

        assert_eq!(result, inner);
    }

    #[test]
    fn test_simplify_single_intersect() {
        let inner = PlanSet::component_filter(ComponentRef::new("Position"), vec![]);
        let plan = PlanSet::Intersect(vec![Box::new(inner.clone())]);

        let mut transformer = SimplifySingleElement;
        let result = transformer.transform_recursive(plan).unwrap();

        assert_eq!(result, inner);
    }

    #[test]
    fn test_flatten_nested_union() {
        let a = PlanSet::component_filter(ComponentRef::new("A"), vec![]);
        let b = PlanSet::component_filter(ComponentRef::new("B"), vec![]);
        let c = PlanSet::component_filter(ComponentRef::new("C"), vec![]);

        let inner_union = PlanSet::Union(vec![Box::new(a.clone()), Box::new(b.clone())]);
        let outer_union = PlanSet::Union(vec![Box::new(inner_union), Box::new(c.clone())]);

        let mut transformer = FlattenSetOps;
        let result = transformer.transform_recursive(outer_union).unwrap();

        match result {
            PlanSet::Union(sets) => {
                assert_eq!(sets.len(), 3);
            }
            _ => panic!("Expected Union"),
        }
    }

    #[test]
    fn test_flatten_nested_intersect() {
        let a = PlanSet::component_filter(ComponentRef::new("A"), vec![]);
        let b = PlanSet::component_filter(ComponentRef::new("B"), vec![]);
        let c = PlanSet::component_filter(ComponentRef::new("C"), vec![]);

        let inner = PlanSet::Intersect(vec![Box::new(a.clone()), Box::new(b.clone())]);
        let outer = PlanSet::Intersect(vec![Box::new(inner), Box::new(c.clone())]);

        let mut transformer = FlattenSetOps;
        let result = transformer.transform_recursive(outer).unwrap();

        match result {
            PlanSet::Intersect(sets) => {
                assert_eq!(sets.len(), 3);
            }
            _ => panic!("Expected Intersect"),
        }
    }

    #[test]
    fn test_composed_transformer() {
        let a = PlanSet::component_filter(ComponentRef::new("A"), vec![]);
        let b = PlanSet::component_filter(ComponentRef::new("B"), vec![]);

        let inner_union = PlanSet::Union(vec![Box::new(a.clone()), Box::new(b.clone())]);
        let outer_union = PlanSet::Union(vec![Box::new(inner_union)]);

        let mut transformer = ComposedTransformer::new(FlattenSetOps, SimplifySingleElement);
        let result = transformer.transform_recursive(outer_union).unwrap();

        match result {
            PlanSet::Union(sets) => {
                assert_eq!(sets.len(), 2);
            }
            _ => panic!("Expected Union"),
        }
    }

    #[test]
    fn test_transform_nested_as_of() {
        let plan = PlanSet::as_of(
            1000,
            PlanSet::Union(vec![Box::new(PlanSet::component_filter(
                ComponentRef::new("A"),
                vec![],
            ))]),
        );

        let mut transformer = SimplifySingleElement;
        let result = transformer.transform_recursive(plan).unwrap();

        match result {
            PlanSet::AsOf { inner, .. } => {
                assert!(matches!(*inner, PlanSet::ComponentFilter { .. }));
            }
            _ => panic!("Expected AsOf"),
        }
    }
}
