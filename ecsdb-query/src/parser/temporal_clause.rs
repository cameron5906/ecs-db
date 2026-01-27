//! SQL-like temporal clause parser using nom.
//!
//! This module provides parsing for SQL-like temporal query clauses:
//! - `AS OF <timestamp>` - Point-in-time queries
//! - `DURING (<from>, <to>)` - Time range queries
//! - `VERSIONS [LIMIT n]` - Return multiple versions
//!
//! # Example
//!
//! ```rust
//! use ecsdb_query::parser::temporal_clause::parse_temporal_clause;
//! use ecsdb_query::ast::temporal::{TemporalClause, Timestamp};
//!
//! // Parse AS OF with epoch timestamp
//! let (remaining, clause) = parse_temporal_clause("AS OF 1706284800000").unwrap();
//! assert!(matches!(clause, TemporalClause::AsOf(Timestamp::Epoch(1706284800000))));
//!
//! // Parse AS OF NOW
//! let (remaining, clause) = parse_temporal_clause("AS OF NOW").unwrap();
//! assert!(matches!(clause, TemporalClause::AsOf(Timestamp::Now)));
//!
//! // Parse relative time
//! let (remaining, clause) = parse_temporal_clause("AS OF NOW - 1 HOURS").unwrap();
//!
//! // Parse DURING range
//! let (remaining, clause) = parse_temporal_clause("DURING (1000, 2000)").unwrap();
//!
//! // Parse VERSIONS with limit
//! let (remaining, clause) = parse_temporal_clause("VERSIONS LIMIT 10").unwrap();
//! ```

use chrono::{DateTime, Utc};
use nom::{
    branch::alt,
    bytes::complete::{tag, tag_no_case, take_until},
    character::complete::{char, digit1, multispace0, multispace1},
    combinator::{map_res, opt, value},
    sequence::{delimited, preceded, tuple},
    IResult,
};

use crate::ast::temporal::{
    OffsetDirection, TemporalClause, TimeInterval, TimeOffset, TimeUnit, Timestamp,
};

/// Parse a temporal clause.
///
/// Supports:
/// - `AS OF <timestamp>`
/// - `DURING (<from>, <to>)`
/// - `VERSIONS [LIMIT n]`
///
/// # Example
///
/// ```rust
/// use ecsdb_query::parser::temporal_clause::parse_temporal_clause;
/// use ecsdb_query::ast::temporal::{TemporalClause, Timestamp};
///
/// let (_, clause) = parse_temporal_clause("AS OF NOW").unwrap();
/// assert!(matches!(clause, TemporalClause::AsOf(Timestamp::Now)));
/// ```
pub fn parse_temporal_clause(input: &str) -> IResult<&str, TemporalClause> {
    alt((parse_as_of, parse_during, parse_versions))(input)
}

/// Parse an AS OF clause.
///
/// Syntax: `AS OF <timestamp>`
fn parse_as_of(input: &str) -> IResult<&str, TemporalClause> {
    let (input, _) = tuple((
        tag_no_case("AS"),
        multispace1,
        tag_no_case("OF"),
        multispace1,
    ))(input)?;

    let (input, ts) = parse_timestamp(input)?;
    Ok((input, TemporalClause::AsOf(ts)))
}

/// Parse a DURING clause.
///
/// Syntax: `DURING (<from>, <to>)`
fn parse_during(input: &str) -> IResult<&str, TemporalClause> {
    let (input, _) = tag_no_case("DURING")(input)?;
    let (input, _) = multispace0(input)?;
    let (input, _) = char('(')(input)?;
    let (input, _) = multispace0(input)?;

    let (input, from) = parse_timestamp(input)?;
    let (input, _) = multispace0(input)?;
    let (input, _) = char(',')(input)?;
    let (input, _) = multispace0(input)?;
    let (input, to) = parse_timestamp(input)?;
    let (input, _) = multispace0(input)?;
    let (input, _) = char(')')(input)?;

    Ok((input, TemporalClause::During { from, to }))
}

/// Parse a VERSIONS clause.
///
/// Syntax: `VERSIONS [LIMIT n]`
fn parse_versions(input: &str) -> IResult<&str, TemporalClause> {
    let (input, _) = tag_no_case("VERSIONS")(input)?;

    let (input, limit) = opt(preceded(
        tuple((multispace1, tag_no_case("LIMIT"), multispace1)),
        map_res(digit1, |s: &str| s.parse::<usize>()),
    ))(input)?;

    Ok((input, TemporalClause::Versions { limit }))
}

/// Parse a timestamp.
///
/// Supports:
/// - `NOW [+/- interval]`
/// - Epoch milliseconds (integer)
/// - ISO 8601 string in quotes
fn parse_timestamp(input: &str) -> IResult<&str, Timestamp> {
    alt((
        parse_now_expression,
        parse_iso_timestamp,
        parse_epoch_timestamp,
    ))(input)
}

/// Parse NOW with optional offset.
///
/// Syntax: `NOW [+/- <interval>]`
fn parse_now_expression(input: &str) -> IResult<&str, Timestamp> {
    let (input, _) = tag_no_case("NOW")(input)?;

    let (input, offset) = opt(preceded(multispace0, parse_time_offset))(input)?;

    match offset {
        Some(off) => Ok((
            input,
            Timestamp::Relative {
                base: Box::new(Timestamp::Now),
                offset: off,
            },
        )),
        None => Ok((input, Timestamp::Now)),
    }
}

/// Parse a time offset.
///
/// Syntax: `+/- <value> <unit>`
fn parse_time_offset(input: &str) -> IResult<&str, TimeOffset> {
    let (input, direction) = alt((
        value(OffsetDirection::Subtract, char('-')),
        value(OffsetDirection::Add, char('+')),
    ))(input)?;

    let (input, _) = multispace0(input)?;
    let (input, interval) = parse_interval(input)?;

    Ok((input, TimeOffset { direction, interval }))
}

/// Parse a time interval.
///
/// Syntax: `<value> <unit>`
fn parse_interval(input: &str) -> IResult<&str, TimeInterval> {
    let (input, value) = map_res(digit1, |s: &str| s.parse::<i64>())(input)?;
    let (input, _) = multispace1(input)?;
    let (input, unit) = parse_time_unit(input)?;

    Ok((input, TimeInterval { value, unit }))
}

/// Parse a time unit.
///
/// Supports singular and plural forms (case-insensitive):
/// - SECOND/SECONDS
/// - MINUTE/MINUTES
/// - HOUR/HOURS
/// - DAY/DAYS
/// - WEEK/WEEKS
fn parse_time_unit(input: &str) -> IResult<&str, TimeUnit> {
    alt((
        value(
            TimeUnit::Seconds,
            alt((tag_no_case("SECONDS"), tag_no_case("SECOND"))),
        ),
        value(
            TimeUnit::Minutes,
            alt((tag_no_case("MINUTES"), tag_no_case("MINUTE"))),
        ),
        value(
            TimeUnit::Hours,
            alt((tag_no_case("HOURS"), tag_no_case("HOUR"))),
        ),
        value(
            TimeUnit::Days,
            alt((tag_no_case("DAYS"), tag_no_case("DAY"))),
        ),
        value(
            TimeUnit::Weeks,
            alt((tag_no_case("WEEKS"), tag_no_case("WEEK"))),
        ),
    ))(input)
}

/// Parse an epoch timestamp (integer).
fn parse_epoch_timestamp(input: &str) -> IResult<&str, Timestamp> {
    let (input, value) = map_res(digit1, |s: &str| s.parse::<i64>())(input)?;
    Ok((input, Timestamp::Epoch(value)))
}

/// Parse an ISO 8601 timestamp in single quotes.
///
/// Syntax: `'2024-01-26T12:00:00Z'`
fn parse_iso_timestamp(input: &str) -> IResult<&str, Timestamp> {
    let (input, datetime_str) = delimited(tag("'"), take_until("'"), tag("'"))(input)?;

    let dt = datetime_str
        .parse::<DateTime<Utc>>()
        .map_err(|_| nom::Err::Error(nom::error::Error::new(input, nom::error::ErrorKind::Verify)))?;

    Ok((input, Timestamp::DateTime(dt)))
}

/// Error type for temporal clause parsing with better error messages.
#[derive(Debug, Clone, PartialEq)]
pub struct TemporalParseError {
    /// Error message.
    pub message: String,
    /// Position in input where error occurred.
    pub position: usize,
}

impl std::fmt::Display for TemporalParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} at position {}", self.message, self.position)
    }
}

impl std::error::Error for TemporalParseError {}

/// Parse a temporal clause with better error messages.
///
/// Returns a `Result` with a descriptive error instead of nom's error type.
pub fn parse_temporal_clause_with_error(
    input: &str,
) -> Result<TemporalClause, TemporalParseError> {
    match parse_temporal_clause(input.trim()) {
        Ok((remaining, clause)) => {
            if remaining.trim().is_empty() {
                Ok(clause)
            } else {
                Err(TemporalParseError {
                    message: format!("unexpected input after temporal clause: '{}'", remaining),
                    position: input.len() - remaining.len(),
                })
            }
        }
        Err(e) => {
            let message = match e {
                nom::Err::Error(e) | nom::Err::Failure(e) => {
                    format!("parse error: {:?}", e.code)
                }
                nom::Err::Incomplete(_) => "incomplete input".to_string(),
            };
            Err(TemporalParseError {
                message,
                position: 0,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_as_of_epoch() {
        let (remaining, clause) = parse_temporal_clause("AS OF 1706284800000").unwrap();
        assert!(remaining.is_empty());
        assert!(matches!(
            clause,
            TemporalClause::AsOf(Timestamp::Epoch(1706284800000))
        ));
    }

    #[test]
    fn test_as_of_now() {
        let (remaining, clause) = parse_temporal_clause("AS OF NOW").unwrap();
        assert!(remaining.is_empty());
        assert!(matches!(clause, TemporalClause::AsOf(Timestamp::Now)));
    }

    #[test]
    fn test_as_of_now_case_insensitive() {
        let (_, clause) = parse_temporal_clause("as of now").unwrap();
        assert!(matches!(clause, TemporalClause::AsOf(Timestamp::Now)));

        let (_, clause) = parse_temporal_clause("As Of Now").unwrap();
        assert!(matches!(clause, TemporalClause::AsOf(Timestamp::Now)));
    }

    #[test]
    fn test_as_of_relative_subtract() {
        let (remaining, clause) = parse_temporal_clause("AS OF NOW - 1 HOURS").unwrap();
        assert!(remaining.is_empty());
        if let TemporalClause::AsOf(Timestamp::Relative { base, offset }) = clause {
            assert!(matches!(*base, Timestamp::Now));
            assert_eq!(offset.direction, OffsetDirection::Subtract);
            assert_eq!(offset.interval.value, 1);
            assert_eq!(offset.interval.unit, TimeUnit::Hours);
        } else {
            panic!("Expected relative timestamp");
        }
    }

    #[test]
    fn test_as_of_relative_add() {
        let (_, clause) = parse_temporal_clause("AS OF NOW + 30 MINUTES").unwrap();
        if let TemporalClause::AsOf(Timestamp::Relative { base, offset }) = clause {
            assert!(matches!(*base, Timestamp::Now));
            assert_eq!(offset.direction, OffsetDirection::Add);
            assert_eq!(offset.interval.value, 30);
            assert_eq!(offset.interval.unit, TimeUnit::Minutes);
        } else {
            panic!("Expected relative timestamp");
        }
    }

    #[test]
    fn test_as_of_iso_timestamp() {
        let (_, clause) = parse_temporal_clause("AS OF '2024-01-26T12:00:00Z'").unwrap();
        if let TemporalClause::AsOf(Timestamp::DateTime(dt)) = clause {
            assert_eq!(dt.timestamp_millis(), 1706270400000);
        } else {
            panic!("Expected datetime timestamp");
        }
    }

    #[test]
    fn test_during_epoch() {
        let (remaining, clause) = parse_temporal_clause("DURING (1000, 2000)").unwrap();
        assert!(remaining.is_empty());
        if let TemporalClause::During { from, to } = clause {
            assert!(matches!(from, Timestamp::Epoch(1000)));
            assert!(matches!(to, Timestamp::Epoch(2000)));
        } else {
            panic!("Expected during clause");
        }
    }

    #[test]
    fn test_during_with_spaces() {
        let (_, clause) = parse_temporal_clause("DURING ( 1000 , 2000 )").unwrap();
        if let TemporalClause::During { from, to } = clause {
            assert!(matches!(from, Timestamp::Epoch(1000)));
            assert!(matches!(to, Timestamp::Epoch(2000)));
        } else {
            panic!("Expected during clause");
        }
    }

    #[test]
    fn test_during_iso_timestamps() {
        let (_, clause) =
            parse_temporal_clause("DURING ('2024-01-01T00:00:00Z', '2024-01-31T23:59:59Z')")
                .unwrap();
        if let TemporalClause::During { from, to } = clause {
            assert!(matches!(from, Timestamp::DateTime(_)));
            assert!(matches!(to, Timestamp::DateTime(_)));
        } else {
            panic!("Expected during clause");
        }
    }

    #[test]
    fn test_during_mixed_timestamps() {
        let (_, clause) = parse_temporal_clause("DURING (NOW - 1 DAYS, NOW)").unwrap();
        if let TemporalClause::During { from, to } = clause {
            assert!(matches!(from, Timestamp::Relative { .. }));
            assert!(matches!(to, Timestamp::Now));
        } else {
            panic!("Expected during clause");
        }
    }

    #[test]
    fn test_versions_no_limit() {
        let (remaining, clause) = parse_temporal_clause("VERSIONS").unwrap();
        assert!(remaining.is_empty());
        assert!(matches!(
            clause,
            TemporalClause::Versions { limit: None }
        ));
    }

    #[test]
    fn test_versions_with_limit() {
        let (remaining, clause) = parse_temporal_clause("VERSIONS LIMIT 10").unwrap();
        assert!(remaining.is_empty());
        assert!(matches!(
            clause,
            TemporalClause::Versions { limit: Some(10) }
        ));
    }

    #[test]
    fn test_versions_case_insensitive() {
        let (_, clause) = parse_temporal_clause("versions limit 5").unwrap();
        assert!(matches!(
            clause,
            TemporalClause::Versions { limit: Some(5) }
        ));
    }

    #[test]
    fn test_time_unit_singular() {
        let (_, clause) = parse_temporal_clause("AS OF NOW - 1 SECOND").unwrap();
        if let TemporalClause::AsOf(Timestamp::Relative { offset, .. }) = clause {
            assert_eq!(offset.interval.unit, TimeUnit::Seconds);
        } else {
            panic!("Expected relative timestamp");
        }
    }

    #[test]
    fn test_time_unit_plural() {
        let (_, clause) = parse_temporal_clause("AS OF NOW - 5 SECONDS").unwrap();
        if let TemporalClause::AsOf(Timestamp::Relative { offset, .. }) = clause {
            assert_eq!(offset.interval.unit, TimeUnit::Seconds);
            assert_eq!(offset.interval.value, 5);
        } else {
            panic!("Expected relative timestamp");
        }
    }

    #[test]
    fn test_all_time_units() {
        for (input, expected_unit) in [
            ("AS OF NOW - 1 SECOND", TimeUnit::Seconds),
            ("AS OF NOW - 1 MINUTE", TimeUnit::Minutes),
            ("AS OF NOW - 1 HOUR", TimeUnit::Hours),
            ("AS OF NOW - 1 DAY", TimeUnit::Days),
            ("AS OF NOW - 1 WEEK", TimeUnit::Weeks),
        ] {
            let (_, clause) = parse_temporal_clause(input).unwrap();
            if let TemporalClause::AsOf(Timestamp::Relative { offset, .. }) = clause {
                assert_eq!(offset.interval.unit, expected_unit, "Failed for input: {}", input);
            } else {
                panic!("Expected relative timestamp for input: {}", input);
            }
        }
    }

    #[test]
    fn test_parse_with_error_success() {
        let result = parse_temporal_clause_with_error("AS OF NOW");
        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_with_error_trailing_input() {
        let result = parse_temporal_clause_with_error("AS OF NOW extra stuff");
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(err.message.contains("unexpected input"));
    }

    #[test]
    fn test_parse_with_error_invalid_input() {
        let result = parse_temporal_clause_with_error("INVALID CLAUSE");
        assert!(result.is_err());
    }

    #[test]
    fn test_timestamp_resolution() {
        let ts = Timestamp::Relative {
            base: Box::new(Timestamp::Epoch(1000000)),
            offset: TimeOffset {
                direction: OffsetDirection::Add,
                interval: TimeInterval::hours(1),
            },
        };
        assert_eq!(ts.resolve().unwrap(), 1000000 + 3600000);
    }

    #[test]
    fn test_remaining_input() {
        let (remaining, _) = parse_temporal_clause("AS OF NOW WHERE x > 0").unwrap();
        assert_eq!(remaining, " WHERE x > 0");
    }
}
