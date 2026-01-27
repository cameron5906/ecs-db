//! Temporal query types and execution.
//!
//! This module provides the core temporal query types:
//! - `AsOfQuery`: Point-in-time state queries
//! - `DuringQuery`: Range-based version queries
//! - `ChangedQuery`: Property change detection
//!
//! These will be fully implemented in TICKET-12-006, TICKET-12-007, TICKET-12-008.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{TimeRange, Timestamp};

/// Query for entity state at a specific point in time.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AsOfQuery {
    /// Entity to query.
    pub entity_id: Uuid,
    /// Timestamp to query at.
    pub timestamp: Timestamp,
    /// Optional: specific components to retrieve.
    pub components: Option<Vec<String>>,
}

impl AsOfQuery {
    /// Create a new AsOf query.
    pub fn new(entity_id: Uuid, timestamp: Timestamp) -> Self {
        Self {
            entity_id,
            timestamp,
            components: None,
        }
    }

    /// Limit the query to specific components.
    pub fn with_components(mut self, components: Vec<String>) -> Self {
        self.components = Some(components);
        self
    }
}

/// Query for all entity versions within a time range.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DuringQuery {
    /// Entity to query.
    pub entity_id: Uuid,
    /// Time range to query.
    pub range: TimeRange,
    /// Optional: specific components to retrieve.
    pub components: Option<Vec<String>>,
    /// Maximum number of versions to return.
    pub limit: Option<usize>,
}

impl DuringQuery {
    /// Create a new During query.
    pub fn new(entity_id: Uuid, range: TimeRange) -> Self {
        Self {
            entity_id,
            range,
            components: None,
            limit: None,
        }
    }

    /// Limit the query to specific components.
    pub fn with_components(mut self, components: Vec<String>) -> Self {
        self.components = Some(components);
        self
    }

    /// Limit the number of results.
    pub fn with_limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }
}

/// Query for entities where specific properties changed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangedQuery {
    /// Entity to query (None = all entities).
    pub entity_id: Option<Uuid>,
    /// Time range to check for changes.
    pub range: TimeRange,
    /// Properties to check (e.g., "Position.x", "Health.current").
    pub properties: Vec<String>,
}

impl ChangedQuery {
    /// Create a new Changed query for a specific entity.
    pub fn for_entity(entity_id: Uuid, range: TimeRange, properties: Vec<String>) -> Self {
        Self {
            entity_id: Some(entity_id),
            range,
            properties,
        }
    }

    /// Create a new Changed query for all entities.
    pub fn for_all(range: TimeRange, properties: Vec<String>) -> Self {
        Self {
            entity_id: None,
            range,
            properties,
        }
    }
}

/// Result of an AsOf query.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AsOfResult {
    /// Entity ID.
    pub entity_id: Uuid,
    /// Timestamp the state was retrieved at.
    pub timestamp: Timestamp,
    /// The entity state as JSON.
    pub state: serde_json::Value,
}

/// A version of an entity at a specific time.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntityVersion {
    /// Entity ID.
    pub entity_id: Uuid,
    /// Timestamp of this version.
    pub timestamp: Timestamp,
    /// The entity state as JSON.
    pub state: serde_json::Value,
}

/// Result of a During query.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DuringResult {
    /// Entity ID.
    pub entity_id: Uuid,
    /// The time range queried.
    pub range: TimeRange,
    /// All versions within the range.
    pub versions: Vec<EntityVersion>,
}

/// A detected property change.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PropertyChange {
    /// Entity that changed.
    pub entity_id: Uuid,
    /// Property path that changed.
    pub property: String,
    /// Timestamp when the change was detected.
    pub timestamp: Timestamp,
    /// Previous value (if available).
    pub old_value: Option<serde_json::Value>,
    /// New value.
    pub new_value: serde_json::Value,
}

/// Result of a Changed query.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangedResult {
    /// The time range checked.
    pub range: TimeRange,
    /// All detected changes.
    pub changes: Vec<PropertyChange>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TemporalResult;

    #[test]
    fn test_as_of_query_new() {
        let entity_id = Uuid::new_v4();
        let timestamp = Timestamp::from_millis(1000);
        let query = AsOfQuery::new(entity_id, timestamp);

        assert_eq!(query.entity_id, entity_id);
        assert_eq!(query.timestamp, timestamp);
        assert!(query.components.is_none());
    }

    #[test]
    fn test_as_of_query_with_components() {
        let query = AsOfQuery::new(Uuid::new_v4(), Timestamp::from_millis(1000))
            .with_components(vec!["Position".to_string(), "Velocity".to_string()]);

        assert_eq!(query.components.unwrap().len(), 2);
    }

    #[test]
    fn test_during_query_new() -> TemporalResult<()> {
        let entity_id = Uuid::new_v4();
        let range = TimeRange::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
        )?;
        let query = DuringQuery::new(entity_id, range);

        assert_eq!(query.entity_id, entity_id);
        assert_eq!(query.range, range);
        assert!(query.components.is_none());
        assert!(query.limit.is_none());
        Ok(())
    }

    #[test]
    fn test_during_query_with_limit() -> TemporalResult<()> {
        let range = TimeRange::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
        )?;
        let query = DuringQuery::new(Uuid::new_v4(), range).with_limit(100);

        assert_eq!(query.limit, Some(100));
        Ok(())
    }

    #[test]
    fn test_changed_query_for_entity() -> TemporalResult<()> {
        let entity_id = Uuid::new_v4();
        let range = TimeRange::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
        )?;
        let query = ChangedQuery::for_entity(
            entity_id,
            range,
            vec!["Position.x".to_string()],
        );

        assert_eq!(query.entity_id, Some(entity_id));
        assert_eq!(query.properties.len(), 1);
        Ok(())
    }

    #[test]
    fn test_changed_query_for_all() -> TemporalResult<()> {
        let range = TimeRange::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
        )?;
        let query = ChangedQuery::for_all(range, vec!["Health.current".to_string()]);

        assert!(query.entity_id.is_none());
        Ok(())
    }
}
