//! Location tracking for parse errors.
//!
//! Provides both JSON path notation and line/column positions for
//! pinpointing error locations in queries.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Location in the query where an error occurred.
///
/// # Examples
///
/// ```rust
/// use ecsdb_query::error::Location;
///
/// // JSON path location
/// let loc = Location::json_path("Position.x.$gt");
/// assert_eq!(format!("{}", loc), "Position.x.$gt");
///
/// // Line/column position
/// let loc = Location::position(5, 12);
/// assert_eq!(format!("{}", loc), "line 5, column 12");
///
/// // Unknown location
/// let loc = Location::Unknown;
/// assert!(!loc.is_known());
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Location {
    /// JSON path notation (e.g., "Position.x.$gt").
    JsonPath {
        /// The JSON path.
        path: String,
    },

    /// Line and column position in source.
    Position {
        /// Line number (1-indexed).
        line: usize,
        /// Column number (1-indexed).
        column: usize,
    },

    /// Unknown location.
    #[default]
    Unknown,
}

impl Location {
    /// Create a JSON path location.
    pub fn json_path(path: impl Into<String>) -> Self {
        Location::JsonPath { path: path.into() }
    }

    /// Create a line/column position.
    pub fn position(line: usize, column: usize) -> Self {
        Location::Position { line, column }
    }

    /// Create a location at the root of a JSON document.
    pub fn root() -> Self {
        Location::JsonPath {
            path: String::new(),
        }
    }

    /// Check if the location is known.
    pub fn is_known(&self) -> bool {
        !matches!(self, Location::Unknown)
    }

    /// Append a path segment to a JSON path location.
    ///
    /// Returns a new location with the segment appended.
    /// If this is not a JsonPath, returns self unchanged.
    pub fn push(&self, segment: impl AsRef<str>) -> Self {
        match self {
            Location::JsonPath { path } if path.is_empty() => Location::JsonPath {
                path: segment.as_ref().to_string(),
            },
            Location::JsonPath { path } => Location::JsonPath {
                path: format!("{}.{}", path, segment.as_ref()),
            },
            other => other.clone(),
        }
    }

    /// Append an array index to a JSON path location.
    pub fn push_index(&self, index: usize) -> Self {
        match self {
            Location::JsonPath { path } if path.is_empty() => Location::JsonPath {
                path: format!("[{}]", index),
            },
            Location::JsonPath { path } => Location::JsonPath {
                path: format!("{}[{}]", path, index),
            },
            other => other.clone(),
        }
    }

    /// Get the path string if this is a JsonPath location.
    pub fn as_path(&self) -> Option<&str> {
        match self {
            Location::JsonPath { path } => Some(path),
            _ => None,
        }
    }

    /// Get line and column if this is a Position location.
    pub fn as_position(&self) -> Option<(usize, usize)> {
        match self {
            Location::Position { line, column } => Some((*line, *column)),
            _ => None,
        }
    }
}


impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Location::JsonPath { path } => {
                if path.is_empty() {
                    write!(f, "<root>")
                } else {
                    write!(f, "{}", path)
                }
            }
            Location::Position { line, column } => {
                write!(f, "line {}, column {}", line, column)
            }
            Location::Unknown => write!(f, "<unknown location>"),
        }
    }
}

impl From<&str> for Location {
    fn from(path: &str) -> Self {
        Location::JsonPath {
            path: path.to_string(),
        }
    }
}

impl From<String> for Location {
    fn from(path: String) -> Self {
        Location::JsonPath { path }
    }
}

impl From<(usize, usize)> for Location {
    fn from((line, column): (usize, usize)) -> Self {
        Location::Position { line, column }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_json_path_creation() {
        let loc = Location::json_path("Position.x");
        assert_eq!(format!("{}", loc), "Position.x");
    }

    #[test]
    fn test_position_creation() {
        let loc = Location::position(10, 25);
        assert_eq!(format!("{}", loc), "line 10, column 25");
    }

    #[test]
    fn test_root_location() {
        let loc = Location::root();
        assert_eq!(format!("{}", loc), "<root>");
    }

    #[test]
    fn test_unknown_location() {
        let loc = Location::Unknown;
        assert_eq!(format!("{}", loc), "<unknown location>");
        assert!(!loc.is_known());
    }

    #[test]
    fn test_is_known() {
        assert!(Location::json_path("x").is_known());
        assert!(Location::position(1, 1).is_known());
        assert!(!Location::Unknown.is_known());
    }

    #[test]
    fn test_push_path_segment() {
        let loc = Location::root();
        let loc = loc.push("Position");
        assert_eq!(format!("{}", loc), "Position");

        let loc = loc.push("x");
        assert_eq!(format!("{}", loc), "Position.x");

        let loc = loc.push("$gt");
        assert_eq!(format!("{}", loc), "Position.x.$gt");
    }

    #[test]
    fn test_push_index() {
        let loc = Location::json_path("items");
        let loc = loc.push_index(0);
        assert_eq!(format!("{}", loc), "items[0]");

        let loc = loc.push("name");
        assert_eq!(format!("{}", loc), "items[0].name");
    }

    #[test]
    fn test_push_on_non_path() {
        let loc = Location::position(1, 1);
        let loc2 = loc.push("x");
        assert_eq!(loc, loc2); // unchanged
    }

    #[test]
    fn test_as_path() {
        let loc = Location::json_path("Position.x");
        assert_eq!(loc.as_path(), Some("Position.x"));

        let loc = Location::position(1, 1);
        assert_eq!(loc.as_path(), None);
    }

    #[test]
    fn test_as_position() {
        let loc = Location::position(5, 10);
        assert_eq!(loc.as_position(), Some((5, 10)));

        let loc = Location::json_path("x");
        assert_eq!(loc.as_position(), None);
    }

    #[test]
    fn test_from_str() {
        let loc: Location = "Position.x".into();
        assert_eq!(
            loc,
            Location::JsonPath {
                path: "Position.x".to_string()
            }
        );
    }

    #[test]
    fn test_from_tuple() {
        let loc: Location = (5, 10).into();
        assert_eq!(loc, Location::Position { line: 5, column: 10 });
    }

    #[test]
    fn test_serialization_round_trip() {
        let locations = vec![
            Location::json_path("Position.x.$gt"),
            Location::position(10, 25),
            Location::Unknown,
        ];

        for loc in locations {
            let json = serde_json::to_string(&loc).unwrap();
            let restored: Location = serde_json::from_str(&json).unwrap();
            assert_eq!(loc, restored);
        }
    }

    #[test]
    fn test_default() {
        assert_eq!(Location::default(), Location::Unknown);
    }
}
