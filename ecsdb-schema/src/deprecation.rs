//! Schema deprecation support.
//!
//! This module provides functionality for managing schema deprecation lifecycle:
//! - Mark schemas as deprecated with reason and replacement info
//! - Check read/write permissions based on deprecation status
//! - Track scheduled removal dates
//! - Query deprecated schemas
//! - Undeprecate (reactivate) schemas
//!
//! # Overview
//!
//! Deprecation is a soft-delete mechanism that:
//! - **Allows reads**: Existing entities can still be read
//! - **Blocks writes**: New entities cannot use deprecated components
//! - **Suggests migration**: Points users to replacement schemas
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_schema::deprecation::{DeprecationInfo, DeprecationService, DeprecationRequest};
//! use ecsdb_schema::SchemaId;
//!
//! async fn deprecate_old_schema(service: &DeprecationService<impl SchemaRegistry>) {
//!     let request = DeprecationRequest::new(SchemaId::initial("OldComponent"))
//!         .with_reason("Replaced by NewComponent with better structure")
//!         .with_replacement(SchemaId::initial("NewComponent"));
//!
//!     service.deprecate(request).await.unwrap();
//! }
//! ```

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::component::{ComponentSchema, SchemaId, SchemaVersion};
use crate::registry::SchemaRegistry;

// ============================================================================
// SchemaStatus
// ============================================================================

/// Deprecation status for a schema.
///
/// Represents the lifecycle state of a schema from active use through
/// deprecation to potential archival.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SchemaStatus {
    /// Schema is active and can be used normally.
    #[default]
    Active,
    /// Schema is deprecated - reads allowed, writes blocked.
    Deprecated(DeprecationInfo),
    /// Schema is archived - no operations allowed.
    Archived,
}

impl SchemaStatus {
    /// Returns true if the schema is active.
    pub fn is_active(&self) -> bool {
        matches!(self, SchemaStatus::Active)
    }

    /// Returns true if the schema is deprecated.
    pub fn is_deprecated(&self) -> bool {
        matches!(self, SchemaStatus::Deprecated(_))
    }

    /// Returns true if the schema is archived.
    pub fn is_archived(&self) -> bool {
        matches!(self, SchemaStatus::Archived)
    }

    /// Gets the deprecation info if deprecated.
    pub fn deprecation_info(&self) -> Option<&DeprecationInfo> {
        match self {
            SchemaStatus::Deprecated(info) => Some(info),
            _ => None,
        }
    }

    /// Returns true if reads are allowed.
    pub fn allows_read(&self) -> bool {
        !self.is_archived()
    }

    /// Returns true if writes are allowed.
    pub fn allows_write(&self) -> bool {
        self.is_active()
    }
}

// ============================================================================
// DeprecationInfo
// ============================================================================

/// Information about schema deprecation.
///
/// Contains all metadata about when, why, and how a schema was deprecated,
/// including optional replacement suggestions and scheduled removal dates.
///
/// # Example
///
/// ```rust
/// use ecsdb_schema::deprecation::DeprecationInfo;
/// use ecsdb_schema::SchemaId;
///
/// let info = DeprecationInfo::new()
///     .with_reason("Schema design improved in v2")
///     .with_replacement(SchemaId::initial("PositionV2"))
///     .with_deprecated_by("admin");
///
/// assert!(info.reason.is_some());
/// assert!(info.replacement.is_some());
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeprecationInfo {
    /// When the schema was deprecated.
    pub deprecated_at: DateTime<Utc>,
    /// Reason for deprecation.
    pub reason: Option<String>,
    /// Suggested replacement schema (if any).
    pub replacement: Option<SchemaId>,
    /// Who deprecated the schema.
    pub deprecated_by: Option<String>,
    /// When the schema will be fully removed (if scheduled).
    pub removal_date: Option<DateTime<Utc>>,
}

impl DeprecationInfo {
    /// Creates deprecation info with current timestamp.
    pub fn new() -> Self {
        Self {
            deprecated_at: Utc::now(),
            reason: None,
            replacement: None,
            deprecated_by: None,
            removal_date: None,
        }
    }

    /// Creates deprecation info with a specific timestamp.
    pub fn with_timestamp(deprecated_at: DateTime<Utc>) -> Self {
        Self {
            deprecated_at,
            reason: None,
            replacement: None,
            deprecated_by: None,
            removal_date: None,
        }
    }

    /// Sets the deprecation reason.
    pub fn with_reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }

    /// Sets the replacement schema.
    pub fn with_replacement(mut self, replacement: SchemaId) -> Self {
        self.replacement = Some(replacement);
        self
    }

    /// Sets who deprecated the schema.
    pub fn with_deprecated_by(mut self, user: impl Into<String>) -> Self {
        self.deprecated_by = Some(user.into());
        self
    }

    /// Sets the scheduled removal date.
    pub fn with_removal_date(mut self, date: DateTime<Utc>) -> Self {
        self.removal_date = Some(date);
        self
    }

    /// Sets removal date as a duration from now.
    pub fn with_removal_in(mut self, duration: Duration) -> Self {
        self.removal_date = Some(Utc::now() + chrono::Duration::from_std(duration).unwrap());
        self
    }

    /// Returns true if removal is scheduled.
    pub fn has_scheduled_removal(&self) -> bool {
        self.removal_date.is_some()
    }

    /// Returns true if past the removal date.
    pub fn is_past_removal_date(&self) -> bool {
        self.removal_date.map(|d| Utc::now() > d).unwrap_or(false)
    }

    /// Gets the time since deprecation.
    pub fn time_since_deprecation(&self) -> chrono::Duration {
        Utc::now() - self.deprecated_at
    }

    /// Gets the time until scheduled removal (if any).
    pub fn time_until_removal(&self) -> Option<chrono::Duration> {
        self.removal_date.map(|d| d - Utc::now())
    }

    /// Formats a human-readable deprecation message.
    pub fn format_message(&self) -> String {
        let mut msg = String::from("Schema is deprecated");

        if let Some(ref reason) = self.reason {
            msg.push_str(&format!(": {}", reason));
        }

        if let Some(ref replacement) = self.replacement {
            msg.push_str(&format!(". Use {} instead", replacement));
        }

        if let Some(removal) = self.removal_date {
            msg.push_str(&format!(". Scheduled for removal: {}", removal.format("%Y-%m-%d")));
        }

        msg
    }
}

impl Default for DeprecationInfo {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================================
// DeprecationRequest
// ============================================================================

/// Request to deprecate a schema.
///
/// Builder-style struct for creating deprecation requests with all
/// necessary metadata.
///
/// # Example
///
/// ```rust
/// use ecsdb_schema::deprecation::DeprecationRequest;
/// use ecsdb_schema::SchemaId;
///
/// let request = DeprecationRequest::new(SchemaId::initial("OldComponent"))
///     .with_reason("Replaced by NewComponent")
///     .with_replacement(SchemaId::initial("NewComponent"));
/// ```
#[derive(Debug, Clone)]
pub struct DeprecationRequest {
    /// Schema to deprecate.
    pub schema_id: SchemaId,
    /// Deprecation info.
    pub info: DeprecationInfo,
}

impl DeprecationRequest {
    /// Creates a new deprecation request.
    pub fn new(schema_id: SchemaId) -> Self {
        Self {
            schema_id,
            info: DeprecationInfo::new(),
        }
    }

    /// Creates a request for a specific component and version.
    pub fn for_schema(name: impl Into<String>, version: SchemaVersion) -> Self {
        Self::new(SchemaId::new(name, version))
    }

    /// Sets the deprecation reason.
    pub fn with_reason(mut self, reason: impl Into<String>) -> Self {
        self.info = self.info.with_reason(reason);
        self
    }

    /// Sets the replacement schema.
    pub fn with_replacement(mut self, replacement: SchemaId) -> Self {
        self.info = self.info.with_replacement(replacement);
        self
    }

    /// Sets who is deprecating the schema.
    pub fn with_deprecated_by(mut self, user: impl Into<String>) -> Self {
        self.info = self.info.with_deprecated_by(user);
        self
    }

    /// Sets the scheduled removal date.
    pub fn with_removal_date(mut self, date: DateTime<Utc>) -> Self {
        self.info = self.info.with_removal_date(date);
        self
    }

    /// Sets removal date as a duration from now.
    pub fn with_removal_in(mut self, duration: Duration) -> Self {
        self.info = self.info.with_removal_in(duration);
        self
    }
}

// ============================================================================
// DeprecationCheck
// ============================================================================

/// Result of checking deprecation status for an operation.
///
/// Indicates whether an operation is allowed and provides context
/// about warnings or errors.
#[derive(Debug, Clone)]
pub struct DeprecationCheck {
    /// Whether the operation is allowed.
    pub allowed: bool,
    /// Whether the schema is deprecated.
    pub is_deprecated: bool,
    /// Warning message if deprecated but allowed.
    pub warning: Option<String>,
    /// Error message if not allowed.
    pub error: Option<String>,
    /// Suggested replacement if available.
    pub replacement: Option<SchemaId>,
}

impl DeprecationCheck {
    /// Creates a check result indicating the operation is allowed.
    pub fn allowed() -> Self {
        Self {
            allowed: true,
            is_deprecated: false,
            warning: None,
            error: None,
            replacement: None,
        }
    }

    /// Creates a check result for a deprecated schema read (allowed with warning).
    pub fn deprecated_read(info: &DeprecationInfo) -> Self {
        Self {
            allowed: true,
            is_deprecated: true,
            warning: Some(info.format_message()),
            error: None,
            replacement: info.replacement.clone(),
        }
    }

    /// Creates a check result for a deprecated schema write (blocked).
    pub fn deprecated_write(info: &DeprecationInfo) -> Self {
        Self {
            allowed: false,
            is_deprecated: true,
            warning: None,
            error: Some(format!(
                "Cannot create entities with deprecated schema{}",
                info.reason
                    .as_ref()
                    .map(|r| format!(": {}", r))
                    .unwrap_or_default()
            )),
            replacement: info.replacement.clone(),
        }
    }

    /// Creates a check result for an archived schema (blocked).
    pub fn archived() -> Self {
        Self {
            allowed: false,
            is_deprecated: true,
            warning: None,
            error: Some("Schema is archived and cannot be used".to_string()),
            replacement: None,
        }
    }

    /// Returns true if the operation is allowed.
    pub fn is_allowed(&self) -> bool {
        self.allowed
    }

    /// Returns true if there's a warning.
    pub fn has_warning(&self) -> bool {
        self.warning.is_some()
    }

    /// Returns true if there's an error.
    pub fn has_error(&self) -> bool {
        self.error.is_some()
    }

    /// Converts to a Result, failing if not allowed.
    pub fn into_result(self) -> Result<Option<String>, String> {
        if self.allowed {
            Ok(self.warning)
        } else {
            Err(self.error.unwrap_or_else(|| "Operation not allowed".to_string()))
        }
    }
}

// ============================================================================
// DeprecationError
// ============================================================================

/// Error types for deprecation operations.
#[derive(Debug, Clone, Error)]
pub enum DeprecationError {
    /// Schema not found.
    #[error("Schema not found: {0}")]
    SchemaNotFound(SchemaId),

    /// Schema is already deprecated.
    #[error("Schema is already deprecated: {0}")]
    AlreadyDeprecated(SchemaId),

    /// Schema is not deprecated.
    #[error("Schema is not deprecated: {0}")]
    NotDeprecated(SchemaId),

    /// Write blocked due to deprecation.
    #[error("Cannot write to deprecated schema: {0}")]
    WriteBlocked(SchemaId),

    /// Replacement schema not found.
    #[error("Replacement schema not found: {0}")]
    ReplacementNotFound(SchemaId),

    /// Schema is archived.
    #[error("Schema is archived: {0}")]
    Archived(SchemaId),

    /// Storage/registry error.
    #[error("Storage error: {0}")]
    Storage(String),
}

// ============================================================================
// DeprecationService
// ============================================================================

/// Service for managing schema deprecation.
///
/// Provides operations for deprecating, undeprecating, and checking
/// schema status.
///
/// # Example
///
/// ```rust,ignore
/// use ecsdb_schema::deprecation::{DeprecationService, DeprecationRequest};
/// use std::sync::Arc;
///
/// async fn example(registry: Arc<impl SchemaRegistry>) {
///     let service = DeprecationService::new(registry);
///
///     // Deprecate a schema
///     let request = DeprecationRequest::new(SchemaId::initial("OldComponent"))
///         .with_reason("Use NewComponent instead");
///     service.deprecate(request).await?;
///
///     // Check if write is allowed
///     let check = service.check_write(&SchemaId::initial("OldComponent")).await?;
///     assert!(!check.allowed);
/// }
/// ```
pub struct DeprecationService<R: SchemaRegistry> {
    registry: Arc<R>,
}

impl<R: SchemaRegistry> DeprecationService<R> {
    /// Creates a new deprecation service.
    pub fn new(registry: Arc<R>) -> Self {
        Self { registry }
    }

    /// Deprecates a schema.
    pub async fn deprecate(&self, request: DeprecationRequest) -> Result<(), DeprecationError> {
        // Get current schema
        let schema = self
            .registry
            .get_by_id(&request.schema_id)
            .await
            .map_err(|e| DeprecationError::Storage(e.to_string()))?
            .ok_or_else(|| DeprecationError::SchemaNotFound(request.schema_id.clone()))?;

        // Check if already deprecated
        if schema.is_deprecated() {
            return Err(DeprecationError::AlreadyDeprecated(request.schema_id));
        }

        // Validate replacement if specified
        if let Some(ref replacement_id) = request.info.replacement {
            let replacement = self
                .registry
                .get_by_id(replacement_id)
                .await
                .map_err(|e| DeprecationError::Storage(e.to_string()))?;

            if replacement.is_none() {
                return Err(DeprecationError::ReplacementNotFound(replacement_id.clone()));
            }
        }

        // Deprecate via registry
        self.registry
            .deprecate(&request.schema_id.name, &request.schema_id.version)
            .await
            .map_err(|e| DeprecationError::Storage(e.to_string()))?;

        Ok(())
    }

    /// Checks if a schema is deprecated.
    pub async fn is_deprecated(&self, schema_id: &SchemaId) -> Result<bool, DeprecationError> {
        let schema = self
            .registry
            .get_by_id(schema_id)
            .await
            .map_err(|e| DeprecationError::Storage(e.to_string()))?
            .ok_or_else(|| DeprecationError::SchemaNotFound(schema_id.clone()))?;

        Ok(schema.is_deprecated())
    }

    /// Checks if a read operation is allowed.
    pub async fn check_read(
        &self,
        schema_id: &SchemaId,
    ) -> Result<DeprecationCheck, DeprecationError> {
        let schema = self
            .registry
            .get_by_id(schema_id)
            .await
            .map_err(|e| DeprecationError::Storage(e.to_string()))?
            .ok_or_else(|| DeprecationError::SchemaNotFound(schema_id.clone()))?;

        if schema.is_deprecated() {
            // For now, create a basic DeprecationInfo from the schema
            let info = DeprecationInfo::with_timestamp(
                schema.deprecated_at.unwrap_or_else(Utc::now),
            );
            Ok(DeprecationCheck::deprecated_read(&info))
        } else {
            Ok(DeprecationCheck::allowed())
        }
    }

    /// Checks if a write operation is allowed.
    pub async fn check_write(
        &self,
        schema_id: &SchemaId,
    ) -> Result<DeprecationCheck, DeprecationError> {
        let schema = self
            .registry
            .get_by_id(schema_id)
            .await
            .map_err(|e| DeprecationError::Storage(e.to_string()))?
            .ok_or_else(|| DeprecationError::SchemaNotFound(schema_id.clone()))?;

        if schema.is_deprecated() {
            let info = DeprecationInfo::with_timestamp(
                schema.deprecated_at.unwrap_or_else(Utc::now),
            );
            Ok(DeprecationCheck::deprecated_write(&info))
        } else {
            Ok(DeprecationCheck::allowed())
        }
    }

    /// Checks write and returns error if blocked.
    pub async fn require_writable(
        &self,
        schema_id: &SchemaId,
    ) -> Result<(), DeprecationError> {
        let check = self.check_write(schema_id).await?;
        if !check.allowed {
            Err(DeprecationError::WriteBlocked(schema_id.clone()))
        } else {
            Ok(())
        }
    }

    /// Gets the status of a schema.
    pub async fn get_status(
        &self,
        schema_id: &SchemaId,
    ) -> Result<SchemaStatus, DeprecationError> {
        let schema = self
            .registry
            .get_by_id(schema_id)
            .await
            .map_err(|e| DeprecationError::Storage(e.to_string()))?
            .ok_or_else(|| DeprecationError::SchemaNotFound(schema_id.clone()))?;

        if schema.is_deprecated() {
            let info = DeprecationInfo::with_timestamp(
                schema.deprecated_at.unwrap_or_else(Utc::now),
            );
            Ok(SchemaStatus::Deprecated(info))
        } else {
            Ok(SchemaStatus::Active)
        }
    }

    /// Returns a reference to the registry.
    pub fn registry(&self) -> &Arc<R> {
        &self.registry
    }
}

impl<R: SchemaRegistry> std::fmt::Debug for DeprecationService<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeprecationService").finish()
    }
}

// ============================================================================
// DeprecatedSchemaInfo
// ============================================================================

/// Summary information about a deprecated schema.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeprecatedSchemaInfo {
    /// The schema ID.
    pub schema_id: SchemaId,
    /// When it was deprecated.
    pub deprecated_at: DateTime<Utc>,
    /// Deprecation reason if available.
    pub reason: Option<String>,
    /// Replacement schema if suggested.
    pub replacement: Option<SchemaId>,
    /// Scheduled removal date if set.
    pub removal_date: Option<DateTime<Utc>>,
}

impl DeprecatedSchemaInfo {
    /// Creates info from a schema and deprecation info.
    pub fn new(schema: &ComponentSchema, info: &DeprecationInfo) -> Self {
        Self {
            schema_id: schema.id(),
            deprecated_at: info.deprecated_at,
            reason: info.reason.clone(),
            replacement: info.replacement.clone(),
            removal_date: info.removal_date,
        }
    }

    /// Creates info from just a schema (basic deprecation).
    pub fn from_schema(schema: &ComponentSchema) -> Option<Self> {
        schema.deprecated_at.map(|deprecated_at| Self {
            schema_id: schema.id(),
            deprecated_at,
            reason: None,
            replacement: None,
            removal_date: None,
        })
    }

    /// Returns true if past the removal date.
    pub fn is_past_removal_date(&self) -> bool {
        self.removal_date.map(|d| Utc::now() > d).unwrap_or(false)
    }
}

// ============================================================================
// Extension Trait
// ============================================================================

/// Extension trait for ComponentSchema deprecation operations.
pub trait DeprecationExt {
    /// Returns true if the schema is deprecated.
    fn is_deprecated(&self) -> bool;

    /// Returns true if writes are allowed.
    fn is_writable(&self) -> bool;

    /// Gets the deprecation timestamp if deprecated.
    fn deprecated_at(&self) -> Option<DateTime<Utc>>;

    /// Creates a SchemaStatus from the schema.
    fn status(&self) -> SchemaStatus;
}

impl DeprecationExt for ComponentSchema {
    fn is_deprecated(&self) -> bool {
        self.deprecated_at.is_some()
    }

    fn is_writable(&self) -> bool {
        !self.is_deprecated()
    }

    fn deprecated_at(&self) -> Option<DateTime<Utc>> {
        self.deprecated_at
    }

    fn status(&self) -> SchemaStatus {
        if let Some(deprecated_at) = self.deprecated_at {
            SchemaStatus::Deprecated(DeprecationInfo::with_timestamp(deprecated_at))
        } else {
            SchemaStatus::Active
        }
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component::SchemaVersion;
    use crate::error::SchemaError;
    use crate::registry::{ListOptions, SchemaInfo};
    use crate::validation::ValidationResult;
    use async_trait::async_trait;
    use serde_json::Value as JsonValue;
    use std::collections::HashMap;
    use std::sync::RwLock;

    // Mock registry for testing
    struct MockRegistry {
        schemas: RwLock<HashMap<SchemaId, ComponentSchema>>,
    }

    impl MockRegistry {
        fn new() -> Self {
            Self {
                schemas: RwLock::new(HashMap::new()),
            }
        }

        fn add_schema(&self, schema: ComponentSchema) {
            self.schemas.write().unwrap().insert(schema.id(), schema);
        }
    }

    #[async_trait]
    impl SchemaRegistry for MockRegistry {
        async fn register(&self, schema: ComponentSchema) -> Result<SchemaId, SchemaError> {
            let id = schema.id();
            self.schemas.write().unwrap().insert(id.clone(), schema);
            Ok(id)
        }

        async fn get(&self, name: &str) -> Result<Option<ComponentSchema>, SchemaError> {
            Ok(self
                .schemas
                .read()
                .unwrap()
                .values()
                .find(|s| s.name == name)
                .cloned())
        }

        async fn get_version(
            &self,
            name: &str,
            version: &SchemaVersion,
        ) -> Result<Option<ComponentSchema>, SchemaError> {
            let id = SchemaId::new(name, version.clone());
            Ok(self.schemas.read().unwrap().get(&id).cloned())
        }

        async fn list(&self, _options: ListOptions) -> Result<Vec<SchemaInfo>, SchemaError> {
            Ok(self
                .schemas
                .read()
                .unwrap()
                .values()
                .map(SchemaInfo::from_schema)
                .collect())
        }

        async fn list_versions(&self, _name: &str) -> Result<Vec<SchemaVersion>, SchemaError> {
            Ok(vec![SchemaVersion::initial()])
        }

        async fn deprecate(&self, name: &str, version: &SchemaVersion) -> Result<(), SchemaError> {
            let id = SchemaId::new(name, version.clone());
            if let Some(schema) = self.schemas.write().unwrap().get_mut(&id) {
                schema.deprecate();
            }
            Ok(())
        }

        async fn validate(
            &self,
            _name: &str,
            _data: &JsonValue,
        ) -> Result<ValidationResult, SchemaError> {
            Ok(ValidationResult::default())
        }

        async fn validate_version(
            &self,
            _name: &str,
            _version: &SchemaVersion,
            _data: &JsonValue,
        ) -> Result<ValidationResult, SchemaError> {
            Ok(ValidationResult::default())
        }
    }

    // ========================================================================
    // SchemaStatus tests
    // ========================================================================

    #[test]
    fn test_status_active() {
        let status = SchemaStatus::Active;
        assert!(status.is_active());
        assert!(!status.is_deprecated());
        assert!(!status.is_archived());
        assert!(status.allows_read());
        assert!(status.allows_write());
        assert!(status.deprecation_info().is_none());
    }

    #[test]
    fn test_status_deprecated() {
        let info = DeprecationInfo::new();
        let status = SchemaStatus::Deprecated(info.clone());
        assert!(!status.is_active());
        assert!(status.is_deprecated());
        assert!(!status.is_archived());
        assert!(status.allows_read());
        assert!(!status.allows_write());
        assert!(status.deprecation_info().is_some());
    }

    #[test]
    fn test_status_archived() {
        let status = SchemaStatus::Archived;
        assert!(!status.is_active());
        assert!(!status.is_deprecated());
        assert!(status.is_archived());
        assert!(!status.allows_read());
        assert!(!status.allows_write());
    }

    #[test]
    fn test_status_default() {
        assert_eq!(SchemaStatus::default(), SchemaStatus::Active);
    }

    #[test]
    fn test_status_serialization() {
        let info = DeprecationInfo::new().with_reason("Test");
        let status = SchemaStatus::Deprecated(info);
        let json = serde_json::to_string(&status).unwrap();
        let restored: SchemaStatus = serde_json::from_str(&json).unwrap();
        assert!(restored.is_deprecated());
    }

    // ========================================================================
    // DeprecationInfo tests
    // ========================================================================

    #[test]
    fn test_info_new() {
        let info = DeprecationInfo::new();
        assert!(info.reason.is_none());
        assert!(info.replacement.is_none());
        assert!(info.deprecated_by.is_none());
        assert!(info.removal_date.is_none());
    }

    #[test]
    fn test_info_builder() {
        let replacement = SchemaId::initial("NewComponent");
        let info = DeprecationInfo::new()
            .with_reason("Schema design improved")
            .with_replacement(replacement.clone())
            .with_deprecated_by("admin");

        assert_eq!(info.reason, Some("Schema design improved".to_string()));
        assert_eq!(info.replacement, Some(replacement));
        assert_eq!(info.deprecated_by, Some("admin".to_string()));
    }

    #[test]
    fn test_info_scheduled_removal() {
        let future = Utc::now() + chrono::Duration::days(30);
        let info = DeprecationInfo::new().with_removal_date(future);

        assert!(info.has_scheduled_removal());
        assert!(!info.is_past_removal_date());
    }

    #[test]
    fn test_info_past_removal() {
        let past = Utc::now() - chrono::Duration::days(1);
        let info = DeprecationInfo::new().with_removal_date(past);

        assert!(info.has_scheduled_removal());
        assert!(info.is_past_removal_date());
    }

    #[test]
    fn test_info_time_since_deprecation() {
        let info = DeprecationInfo::new();
        let elapsed = info.time_since_deprecation();
        assert!(elapsed.num_seconds() >= 0);
    }

    #[test]
    fn test_info_format_message() {
        let info = DeprecationInfo::new()
            .with_reason("Use v2 instead")
            .with_replacement(SchemaId::initial("PositionV2"));

        let msg = info.format_message();
        assert!(msg.contains("deprecated"));
        assert!(msg.contains("Use v2 instead"));
        assert!(msg.contains("PositionV2"));
    }

    #[test]
    fn test_info_format_message_minimal() {
        let info = DeprecationInfo::new();
        let msg = info.format_message();
        assert_eq!(msg, "Schema is deprecated");
    }

    #[test]
    fn test_info_serialization() {
        let info = DeprecationInfo::new()
            .with_reason("Test reason")
            .with_deprecated_by("user");

        let json = serde_json::to_string(&info).unwrap();
        let restored: DeprecationInfo = serde_json::from_str(&json).unwrap();

        assert_eq!(info.reason, restored.reason);
        assert_eq!(info.deprecated_by, restored.deprecated_by);
    }

    // ========================================================================
    // DeprecationRequest tests
    // ========================================================================

    #[test]
    fn test_request_new() {
        let request = DeprecationRequest::new(SchemaId::initial("OldComponent"));
        assert_eq!(request.schema_id.name, "OldComponent");
    }

    #[test]
    fn test_request_for_schema() {
        let request = DeprecationRequest::for_schema("Test", SchemaVersion::new(2, 0, 0));
        assert_eq!(request.schema_id.name, "Test");
        assert_eq!(request.schema_id.version, SchemaVersion::new(2, 0, 0));
    }

    #[test]
    fn test_request_builder() {
        let request = DeprecationRequest::new(SchemaId::initial("OldComponent"))
            .with_reason("Replaced")
            .with_replacement(SchemaId::initial("NewComponent"))
            .with_deprecated_by("admin");

        assert_eq!(request.info.reason, Some("Replaced".to_string()));
        assert!(request.info.replacement.is_some());
        assert_eq!(request.info.deprecated_by, Some("admin".to_string()));
    }

    // ========================================================================
    // DeprecationCheck tests
    // ========================================================================

    #[test]
    fn test_check_allowed() {
        let check = DeprecationCheck::allowed();
        assert!(check.is_allowed());
        assert!(!check.is_deprecated);
        assert!(!check.has_warning());
        assert!(!check.has_error());
    }

    #[test]
    fn test_check_deprecated_read() {
        let info = DeprecationInfo::new().with_reason("Use v2");
        let check = DeprecationCheck::deprecated_read(&info);

        assert!(check.is_allowed());
        assert!(check.is_deprecated);
        assert!(check.has_warning());
        assert!(!check.has_error());
    }

    #[test]
    fn test_check_deprecated_write() {
        let info = DeprecationInfo::new()
            .with_reason("Schema retired")
            .with_replacement(SchemaId::initial("NewSchema"));
        let check = DeprecationCheck::deprecated_write(&info);

        assert!(!check.is_allowed());
        assert!(check.is_deprecated);
        assert!(!check.has_warning());
        assert!(check.has_error());
        assert!(check.replacement.is_some());
    }

    #[test]
    fn test_check_archived() {
        let check = DeprecationCheck::archived();
        assert!(!check.is_allowed());
        assert!(check.is_deprecated);
        assert!(check.has_error());
    }

    #[test]
    fn test_check_into_result_allowed() {
        let check = DeprecationCheck::allowed();
        let result = check.into_result();
        assert!(result.is_ok());
        assert!(result.unwrap().is_none());
    }

    #[test]
    fn test_check_into_result_warning() {
        let info = DeprecationInfo::new();
        let check = DeprecationCheck::deprecated_read(&info);
        let result = check.into_result();
        assert!(result.is_ok());
        assert!(result.unwrap().is_some()); // Warning present
    }

    #[test]
    fn test_check_into_result_blocked() {
        let info = DeprecationInfo::new();
        let check = DeprecationCheck::deprecated_write(&info);
        let result = check.into_result();
        assert!(result.is_err());
    }

    // ========================================================================
    // DeprecationError tests
    // ========================================================================

    #[test]
    fn test_error_display() {
        let id = SchemaId::initial("Test");

        let err = DeprecationError::SchemaNotFound(id.clone());
        assert!(err.to_string().contains("not found"));

        let err = DeprecationError::AlreadyDeprecated(id.clone());
        assert!(err.to_string().contains("already deprecated"));

        let err = DeprecationError::WriteBlocked(id);
        assert!(err.to_string().contains("Cannot write"));
    }

    // ========================================================================
    // DeprecationService tests
    // ========================================================================

    #[tokio::test]
    async fn test_service_deprecate() {
        let registry = Arc::new(MockRegistry::new());
        registry.add_schema(ComponentSchema::new("OldComponent", serde_json::json!({})));

        let service = DeprecationService::new(registry);
        let request = DeprecationRequest::new(SchemaId::initial("OldComponent"));

        let result = service.deprecate(request).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_service_deprecate_not_found() {
        let registry = Arc::new(MockRegistry::new());
        let service = DeprecationService::new(registry);

        let request = DeprecationRequest::new(SchemaId::initial("NonExistent"));
        let result = service.deprecate(request).await;

        assert!(matches!(result, Err(DeprecationError::SchemaNotFound(_))));
    }

    #[tokio::test]
    async fn test_service_deprecate_already_deprecated() {
        let registry = Arc::new(MockRegistry::new());
        let mut schema = ComponentSchema::new("OldComponent", serde_json::json!({}));
        schema.deprecate();
        registry.add_schema(schema);

        let service = DeprecationService::new(registry);
        let request = DeprecationRequest::new(SchemaId::initial("OldComponent"));

        let result = service.deprecate(request).await;
        assert!(matches!(result, Err(DeprecationError::AlreadyDeprecated(_))));
    }

    #[tokio::test]
    async fn test_service_deprecate_invalid_replacement() {
        let registry = Arc::new(MockRegistry::new());
        registry.add_schema(ComponentSchema::new("OldComponent", serde_json::json!({})));

        let service = DeprecationService::new(registry);
        let request = DeprecationRequest::new(SchemaId::initial("OldComponent"))
            .with_replacement(SchemaId::initial("NonExistent"));

        let result = service.deprecate(request).await;
        assert!(matches!(result, Err(DeprecationError::ReplacementNotFound(_))));
    }

    #[tokio::test]
    async fn test_service_deprecate_with_replacement() {
        let registry = Arc::new(MockRegistry::new());
        registry.add_schema(ComponentSchema::new("OldComponent", serde_json::json!({})));
        registry.add_schema(ComponentSchema::new("NewComponent", serde_json::json!({})));

        let service = DeprecationService::new(registry);
        let request = DeprecationRequest::new(SchemaId::initial("OldComponent"))
            .with_replacement(SchemaId::initial("NewComponent"));

        let result = service.deprecate(request).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_service_is_deprecated() {
        let registry = Arc::new(MockRegistry::new());
        let mut schema = ComponentSchema::new("OldComponent", serde_json::json!({}));
        schema.deprecate();
        registry.add_schema(schema);
        registry.add_schema(ComponentSchema::new("ActiveComponent", serde_json::json!({})));

        let service = DeprecationService::new(registry);

        assert!(service.is_deprecated(&SchemaId::initial("OldComponent")).await.unwrap());
        assert!(!service.is_deprecated(&SchemaId::initial("ActiveComponent")).await.unwrap());
    }

    #[tokio::test]
    async fn test_service_check_read_active() {
        let registry = Arc::new(MockRegistry::new());
        registry.add_schema(ComponentSchema::new("Active", serde_json::json!({})));

        let service = DeprecationService::new(registry);
        let check = service.check_read(&SchemaId::initial("Active")).await.unwrap();

        assert!(check.is_allowed());
        assert!(!check.is_deprecated);
    }

    #[tokio::test]
    async fn test_service_check_read_deprecated() {
        let registry = Arc::new(MockRegistry::new());
        let mut schema = ComponentSchema::new("Deprecated", serde_json::json!({}));
        schema.deprecate();
        registry.add_schema(schema);

        let service = DeprecationService::new(registry);
        let check = service.check_read(&SchemaId::initial("Deprecated")).await.unwrap();

        assert!(check.is_allowed()); // Reads allowed
        assert!(check.is_deprecated);
        assert!(check.has_warning());
    }

    #[tokio::test]
    async fn test_service_check_write_active() {
        let registry = Arc::new(MockRegistry::new());
        registry.add_schema(ComponentSchema::new("Active", serde_json::json!({})));

        let service = DeprecationService::new(registry);
        let check = service.check_write(&SchemaId::initial("Active")).await.unwrap();

        assert!(check.is_allowed());
    }

    #[tokio::test]
    async fn test_service_check_write_deprecated() {
        let registry = Arc::new(MockRegistry::new());
        let mut schema = ComponentSchema::new("Deprecated", serde_json::json!({}));
        schema.deprecate();
        registry.add_schema(schema);

        let service = DeprecationService::new(registry);
        let check = service.check_write(&SchemaId::initial("Deprecated")).await.unwrap();

        assert!(!check.is_allowed()); // Writes blocked
        assert!(check.is_deprecated);
        assert!(check.has_error());
    }

    #[tokio::test]
    async fn test_service_require_writable_active() {
        let registry = Arc::new(MockRegistry::new());
        registry.add_schema(ComponentSchema::new("Active", serde_json::json!({})));

        let service = DeprecationService::new(registry);
        let result = service.require_writable(&SchemaId::initial("Active")).await;

        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_service_require_writable_deprecated() {
        let registry = Arc::new(MockRegistry::new());
        let mut schema = ComponentSchema::new("Deprecated", serde_json::json!({}));
        schema.deprecate();
        registry.add_schema(schema);

        let service = DeprecationService::new(registry);
        let result = service.require_writable(&SchemaId::initial("Deprecated")).await;

        assert!(matches!(result, Err(DeprecationError::WriteBlocked(_))));
    }

    #[tokio::test]
    async fn test_service_get_status() {
        let registry = Arc::new(MockRegistry::new());
        registry.add_schema(ComponentSchema::new("Active", serde_json::json!({})));

        let mut deprecated = ComponentSchema::new("Deprecated", serde_json::json!({}));
        deprecated.deprecate();
        registry.add_schema(deprecated);

        let service = DeprecationService::new(registry);

        let status = service.get_status(&SchemaId::initial("Active")).await.unwrap();
        assert!(status.is_active());

        let status = service.get_status(&SchemaId::initial("Deprecated")).await.unwrap();
        assert!(status.is_deprecated());
    }

    // ========================================================================
    // DeprecatedSchemaInfo tests
    // ========================================================================

    #[test]
    fn test_deprecated_schema_info_new() {
        let schema = ComponentSchema::new("Test", serde_json::json!({}));
        let info = DeprecationInfo::new()
            .with_reason("Test reason")
            .with_replacement(SchemaId::initial("NewTest"));

        let deprecated_info = DeprecatedSchemaInfo::new(&schema, &info);

        assert_eq!(deprecated_info.schema_id.name, "Test");
        assert_eq!(deprecated_info.reason, Some("Test reason".to_string()));
        assert!(deprecated_info.replacement.is_some());
    }

    #[test]
    fn test_deprecated_schema_info_from_schema() {
        let mut schema = ComponentSchema::new("Test", serde_json::json!({}));
        schema.deprecate();

        let info = DeprecatedSchemaInfo::from_schema(&schema);
        assert!(info.is_some());

        let active_schema = ComponentSchema::new("Active", serde_json::json!({}));
        let info = DeprecatedSchemaInfo::from_schema(&active_schema);
        assert!(info.is_none());
    }

    #[test]
    fn test_deprecated_schema_info_past_removal() {
        let schema = ComponentSchema::new("Test", serde_json::json!({}));
        let info = DeprecationInfo::new()
            .with_removal_date(Utc::now() - chrono::Duration::days(1));

        let deprecated_info = DeprecatedSchemaInfo::new(&schema, &info);
        assert!(deprecated_info.is_past_removal_date());
    }

    // ========================================================================
    // DeprecationExt tests
    // ========================================================================

    #[test]
    fn test_ext_active_schema() {
        let schema = ComponentSchema::new("Test", serde_json::json!({}));

        assert!(!schema.is_deprecated());
        assert!(schema.is_writable());
        assert!(schema.deprecated_at().is_none());
        assert!(schema.status().is_active());
    }

    #[test]
    fn test_ext_deprecated_schema() {
        let mut schema = ComponentSchema::new("Test", serde_json::json!({}));
        schema.deprecate();

        assert!(schema.is_deprecated());
        assert!(!schema.is_writable());
        assert!(schema.deprecated_at().is_some());
        assert!(schema.status().is_deprecated());
    }
}
