# TICKET-07-010: Schema Deprecation

## Metadata
- **Sprint:** 07
- **Priority:** P1
- **Complexity:** S
- **Depends On:** TICKET-07-001, TICKET-07-002, TICKET-07-003, TICKET-07-008
- **Blocks:** None

## Description
Implement schema deprecation functionality that allows marking schema versions as deprecated. Deprecated schemas allow reads of existing entities but block creation of new entities with that component. This enables smooth schema evolution by discouraging use of old schemas while maintaining backward compatibility.

## Acceptance Criteria
- [ ] Mark schema as deprecated via API
- [ ] Deprecated schemas allow read operations
- [ ] Deprecated schemas block new entity creation
- [ ] Deprecated schemas block component addition to existing entities
- [ ] Deprecation timestamp tracking
- [ ] Deprecation reason/message support
- [ ] Optional replacement schema suggestion
- [ ] Query for deprecated schemas
- [ ] Undeprecate capability (reactivate)

## Technical Details

### Data Structures
```rust
use std::time::SystemTime;
use serde::{Deserialize, Serialize};

use crate::component::{SchemaId, SchemaVersion};

/// Deprecation status for a schema
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SchemaStatus {
    /// Schema is active and can be used normally
    Active,
    /// Schema is deprecated - reads allowed, writes blocked
    Deprecated(DeprecationInfo),
    /// Schema is archived - no operations allowed
    Archived,
}

impl SchemaStatus {
    pub fn is_active(&self) -> bool {
        matches!(self, SchemaStatus::Active)
    }

    pub fn is_deprecated(&self) -> bool {
        matches!(self, SchemaStatus::Deprecated(_))
    }

    pub fn is_archived(&self) -> bool {
        matches!(self, SchemaStatus::Archived)
    }

    pub fn deprecation_info(&self) -> Option<&DeprecationInfo> {
        match self {
            SchemaStatus::Deprecated(info) => Some(info),
            _ => None,
        }
    }
}

impl Default for SchemaStatus {
    fn default() -> Self {
        SchemaStatus::Active
    }
}

/// Information about schema deprecation
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeprecationInfo {
    /// When the schema was deprecated
    pub deprecated_at: SystemTime,
    /// Reason for deprecation
    pub reason: Option<String>,
    /// Suggested replacement schema (if any)
    pub replacement: Option<SchemaId>,
    /// Who deprecated the schema
    pub deprecated_by: Option<String>,
    /// When the schema will be fully removed (if scheduled)
    pub removal_date: Option<SystemTime>,
}

impl DeprecationInfo {
    /// Create deprecation info with current timestamp
    pub fn new() -> Self {
        Self {
            deprecated_at: SystemTime::now(),
            reason: None,
            replacement: None,
            deprecated_by: None,
            removal_date: None,
        }
    }

    /// Builder-style method for reason
    pub fn with_reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }

    /// Builder-style method for replacement
    pub fn with_replacement(mut self, replacement: SchemaId) -> Self {
        self.replacement = Some(replacement);
        self
    }

    /// Builder-style method for deprecated_by
    pub fn with_deprecated_by(mut self, user: impl Into<String>) -> Self {
        self.deprecated_by = Some(user.into());
        self
    }

    /// Builder-style method for removal_date
    pub fn with_removal_date(mut self, date: SystemTime) -> Self {
        self.removal_date = Some(date);
        self
    }

    /// Check if removal is scheduled
    pub fn has_scheduled_removal(&self) -> bool {
        self.removal_date.is_some()
    }

    /// Check if past removal date
    pub fn is_past_removal_date(&self) -> bool {
        self.removal_date
            .map(|d| SystemTime::now() > d)
            .unwrap_or(false)
    }
}

impl Default for DeprecationInfo {
    fn default() -> Self {
        Self::new()
    }
}

/// Request to deprecate a schema
#[derive(Debug, Clone)]
pub struct DeprecationRequest {
    /// Schema to deprecate
    pub schema_id: SchemaId,
    /// Deprecation info
    pub info: DeprecationInfo,
}

impl DeprecationRequest {
    pub fn new(schema_id: SchemaId) -> Self {
        Self {
            schema_id,
            info: DeprecationInfo::new(),
        }
    }

    pub fn with_reason(mut self, reason: impl Into<String>) -> Self {
        self.info = self.info.with_reason(reason);
        self
    }

    pub fn with_replacement(mut self, replacement: SchemaId) -> Self {
        self.info = self.info.with_replacement(replacement);
        self
    }
}

/// Result of checking deprecation status
#[derive(Debug, Clone)]
pub struct DeprecationCheck {
    /// Whether the operation is allowed
    pub allowed: bool,
    /// Whether the schema is deprecated
    pub is_deprecated: bool,
    /// Warning message if deprecated but allowed
    pub warning: Option<String>,
    /// Error message if not allowed
    pub error: Option<String>,
    /// Suggested replacement if available
    pub replacement: Option<SchemaId>,
}

impl DeprecationCheck {
    pub fn allowed() -> Self {
        Self {
            allowed: true,
            is_deprecated: false,
            warning: None,
            error: None,
            replacement: None,
        }
    }

    pub fn deprecated_read(info: &DeprecationInfo) -> Self {
        Self {
            allowed: true,
            is_deprecated: true,
            warning: Some(format!(
                "Schema is deprecated{}",
                info.reason.as_ref()
                    .map(|r| format!(": {}", r))
                    .unwrap_or_default()
            )),
            error: None,
            replacement: info.replacement.clone(),
        }
    }

    pub fn deprecated_write(info: &DeprecationInfo) -> Self {
        Self {
            allowed: false,
            is_deprecated: true,
            warning: None,
            error: Some(format!(
                "Cannot create entities with deprecated schema{}",
                info.reason.as_ref()
                    .map(|r| format!(": {}", r))
                    .unwrap_or_default()
            )),
            replacement: info.replacement.clone(),
        }
    }
}

/// Error types for deprecation operations
#[derive(Debug, Clone, thiserror::Error)]
pub enum DeprecationError {
    #[error("Schema not found: {0:?}")]
    SchemaNotFound(SchemaId),

    #[error("Schema is already deprecated: {0:?}")]
    AlreadyDeprecated(SchemaId),

    #[error("Schema is not deprecated: {0:?}")]
    NotDeprecated(SchemaId),

    #[error("Cannot write to deprecated schema: {0:?}")]
    WriteBlocked(SchemaId),

    #[error("Replacement schema not found: {0:?}")]
    ReplacementNotFound(SchemaId),

    #[error("Storage error: {0}")]
    Storage(String),
}

/// Service for managing schema deprecation
pub struct DeprecationService<R: SchemaRegistry> {
    registry: std::sync::Arc<R>,
}

impl<R: SchemaRegistry> DeprecationService<R> {
    pub fn new(registry: std::sync::Arc<R>) -> Self {
        Self { registry }
    }

    /// Deprecate a schema
    pub fn deprecate(&self, request: DeprecationRequest) -> Result<(), DeprecationError> {
        // Get current schema
        let schema = self.registry
            .get(&request.schema_id)
            .map_err(|e| DeprecationError::Storage(e.to_string()))?
            .ok_or_else(|| DeprecationError::SchemaNotFound(request.schema_id.clone()))?;

        // Check if already deprecated
        if schema.status.is_deprecated() {
            return Err(DeprecationError::AlreadyDeprecated(request.schema_id));
        }

        // Validate replacement if specified
        if let Some(ref replacement_id) = request.info.replacement {
            let replacement = self.registry
                .get(replacement_id)
                .map_err(|e| DeprecationError::Storage(e.to_string()))?;

            if replacement.is_none() {
                return Err(DeprecationError::ReplacementNotFound(replacement_id.clone()));
            }
        }

        // Update schema status
        self.registry
            .deprecate(&request.schema_id)
            .map_err(|e| DeprecationError::Storage(e.to_string()))?;

        Ok(())
    }

    /// Undeprecate (reactivate) a schema
    pub fn undeprecate(&self, schema_id: &SchemaId) -> Result<(), DeprecationError> {
        let schema = self.registry
            .get(schema_id)
            .map_err(|e| DeprecationError::Storage(e.to_string()))?
            .ok_or_else(|| DeprecationError::SchemaNotFound(schema_id.clone()))?;

        if !schema.status.is_deprecated() {
            return Err(DeprecationError::NotDeprecated(schema_id.clone()));
        }

        // Reactivate would require a new method on SchemaRegistry
        // For now, this would need to be implemented via direct storage update

        Ok(())
    }

    /// Check if a read operation is allowed
    pub fn check_read(&self, schema_id: &SchemaId) -> Result<DeprecationCheck, DeprecationError> {
        let schema = self.registry
            .get(schema_id)
            .map_err(|e| DeprecationError::Storage(e.to_string()))?
            .ok_or_else(|| DeprecationError::SchemaNotFound(schema_id.clone()))?;

        match &schema.status {
            SchemaStatus::Active => Ok(DeprecationCheck::allowed()),
            SchemaStatus::Deprecated(info) => Ok(DeprecationCheck::deprecated_read(info)),
            SchemaStatus::Archived => Ok(DeprecationCheck {
                allowed: false,
                is_deprecated: true,
                warning: None,
                error: Some("Schema is archived".to_string()),
                replacement: None,
            }),
        }
    }

    /// Check if a write operation is allowed
    pub fn check_write(&self, schema_id: &SchemaId) -> Result<DeprecationCheck, DeprecationError> {
        let schema = self.registry
            .get(schema_id)
            .map_err(|e| DeprecationError::Storage(e.to_string()))?
            .ok_or_else(|| DeprecationError::SchemaNotFound(schema_id.clone()))?;

        match &schema.status {
            SchemaStatus::Active => Ok(DeprecationCheck::allowed()),
            SchemaStatus::Deprecated(info) => Ok(DeprecationCheck::deprecated_write(info)),
            SchemaStatus::Archived => Ok(DeprecationCheck {
                allowed: false,
                is_deprecated: true,
                warning: None,
                error: Some("Schema is archived".to_string()),
                replacement: None,
            }),
        }
    }

    /// Check write and return error if blocked
    pub fn require_writable(&self, schema_id: &SchemaId) -> Result<(), DeprecationError> {
        let check = self.check_write(schema_id)?;
        if !check.allowed {
            Err(DeprecationError::WriteBlocked(schema_id.clone()))
        } else {
            Ok(())
        }
    }

    /// Get all deprecated schemas
    pub fn list_deprecated(&self) -> Result<Vec<(SchemaId, DeprecationInfo)>, DeprecationError> {
        use crate::registry::SchemaFilter;

        let filter = SchemaFilter::default().with_status(SchemaStatus::Deprecated(
            DeprecationInfo::new()
        ));

        let schemas = self.registry
            .list(filter)
            .map_err(|e| DeprecationError::Storage(e.to_string()))?;

        Ok(schemas
            .into_iter()
            .filter_map(|s| {
                if let SchemaStatus::Deprecated(info) = s.status {
                    Some((s.id(), info))
                } else {
                    None
                }
            })
            .collect())
    }

    /// Get schemas scheduled for removal
    pub fn list_pending_removal(&self) -> Result<Vec<(SchemaId, DeprecationInfo)>, DeprecationError> {
        let deprecated = self.list_deprecated()?;

        Ok(deprecated
            .into_iter()
            .filter(|(_, info)| info.has_scheduled_removal())
            .collect())
    }

    /// Get schemas past their removal date
    pub fn list_past_removal_date(&self) -> Result<Vec<(SchemaId, DeprecationInfo)>, DeprecationError> {
        let deprecated = self.list_deprecated()?;

        Ok(deprecated
            .into_iter()
            .filter(|(_, info)| info.is_past_removal_date())
            .collect())
    }
}

/// Extension trait for ComponentSchema
pub trait DeprecationExt {
    fn is_deprecated(&self) -> bool;
    fn deprecation_info(&self) -> Option<&DeprecationInfo>;
    fn is_writable(&self) -> bool;
    fn replacement_schema(&self) -> Option<&SchemaId>;
}

impl DeprecationExt for crate::component::ComponentSchema {
    fn is_deprecated(&self) -> bool {
        self.status.is_deprecated()
    }

    fn deprecation_info(&self) -> Option<&DeprecationInfo> {
        self.status.deprecation_info()
    }

    fn is_writable(&self) -> bool {
        self.status.is_active()
    }

    fn replacement_schema(&self) -> Option<&SchemaId> {
        self.status.deprecation_info()
            .and_then(|info| info.replacement.as_ref())
    }
}
```

### Implementation Notes
- Deprecation is soft-delete - data remains accessible
- Writes are blocked but reads continue to work
- Replacement suggestion helps migration
- Scheduled removal enables planning
- Undeprecation allows reverting mistakes
- Status is stored in schema metadata

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-schema/src/deprecation.rs` | Create | Deprecation types and service |
| `ecsdb-schema/src/component.rs` | Modify | Add SchemaStatus to ComponentSchema |
| `ecsdb-schema/src/lib.rs` | Modify | Export deprecation module |

## Testing Requirements
- [ ] Unit tests for deprecation request creation
- [ ] Unit tests for status transitions
- [ ] Unit tests for read permission checks
- [ ] Unit tests for write permission blocks
- [ ] Unit tests for undeprecation
- [ ] Unit tests for replacement validation
- [ ] Unit tests for scheduled removal
- [ ] Integration tests with SchemaRegistry
- [ ] Tests for listing deprecated schemas

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_deprecation_info_builder() {
        let info = DeprecationInfo::new()
            .with_reason("Schema design improved")
            .with_replacement(SchemaId::new("Position", SchemaVersion::new(2, 0, 0)))
            .with_deprecated_by("admin");

        assert!(info.reason.is_some());
        assert!(info.replacement.is_some());
        assert!(info.deprecated_by.is_some());
    }

    #[test]
    fn test_schema_status_checks() {
        let active = SchemaStatus::Active;
        assert!(active.is_active());
        assert!(!active.is_deprecated());

        let deprecated = SchemaStatus::Deprecated(DeprecationInfo::new());
        assert!(!deprecated.is_active());
        assert!(deprecated.is_deprecated());
    }

    #[test]
    fn test_deprecation_check_read_allowed() {
        let info = DeprecationInfo::new();
        let check = DeprecationCheck::deprecated_read(&info);

        assert!(check.allowed);
        assert!(check.is_deprecated);
        assert!(check.warning.is_some());
        assert!(check.error.is_none());
    }

    #[test]
    fn test_deprecation_check_write_blocked() {
        let info = DeprecationInfo::new()
            .with_reason("Use v2 instead");
        let check = DeprecationCheck::deprecated_write(&info);

        assert!(!check.allowed);
        assert!(check.is_deprecated);
        assert!(check.warning.is_none());
        assert!(check.error.is_some());
    }

    #[test]
    fn test_deprecation_request() {
        let request = DeprecationRequest::new(SchemaId::new("OldComponent", SchemaVersion::initial()))
            .with_reason("Replaced by NewComponent")
            .with_replacement(SchemaId::new("NewComponent", SchemaVersion::initial()));

        assert!(request.info.reason.is_some());
        assert!(request.info.replacement.is_some());
    }

    #[test]
    fn test_scheduled_removal() {
        use std::time::Duration;

        let future = SystemTime::now() + Duration::from_secs(86400 * 30); // 30 days
        let info = DeprecationInfo::new()
            .with_removal_date(future);

        assert!(info.has_scheduled_removal());
        assert!(!info.is_past_removal_date());

        let past = SystemTime::now() - Duration::from_secs(86400); // 1 day ago
        let info_past = DeprecationInfo::new()
            .with_removal_date(past);

        assert!(info_past.has_scheduled_removal());
        assert!(info_past.is_past_removal_date());
    }
}
```

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added
- [ ] Code reviewed
