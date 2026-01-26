# TICKET-08-013: Temporal Clause Parser

## Metadata
- **Sprint:** 08
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-08-001, TICKET-08-002, TICKET-08-004
- **Blocks:** Sprint 09 (Query Planner - temporal plan nodes), Sprint 12 (Temporal queries)

## Description
Implement parsing for temporal query clauses including AS OF, DURING, and VERSIONS. These clauses allow querying historical entity states and are fundamental to the temporal capabilities of ECSdb.

The architecture plan specifies temporal queries as a core feature, and the query planner (Sprint 09) expects temporal clauses to be parsed into AST nodes.

## Acceptance Criteria
- [ ] Parse AS OF timestamp clause
- [ ] Parse DURING (from, to) range clause
- [ ] Parse VERSIONS LIMIT n clause
- [ ] Support multiple timestamp formats (epoch, ISO 8601)
- [ ] Support relative time expressions (NOW - INTERVAL)
- [ ] Error messages for invalid temporal syntax
- [ ] Temporal clause position validation in query

## Technical Details

### Grammar
```
temporal_clause =
    | "AS" "OF" timestamp
    | "DURING" "(" timestamp "," timestamp ")"
    | "VERSIONS" ["LIMIT" integer]
    ;

timestamp =
    | integer_literal           // epoch milliseconds
    | string_literal            // ISO 8601 format
    | "NOW"
    | time_expression
    ;

time_expression =
    | "NOW" "-" interval
    | timestamp "-" interval
    | timestamp "+" interval
    ;

interval =
    | integer "SECONDS"
    | integer "MINUTES"
    | integer "HOURS"
    | integer "DAYS"
    | integer "WEEKS"
    ;
```

### AST Types
```rust
use chrono::{DateTime, Duration, Utc};

/// Temporal clause in a query
#[derive(Debug, Clone, PartialEq)]
pub enum TemporalClause {
    /// Query at a specific point in time
    AsOf(Timestamp),
    /// Query over a time range
    During {
        from: Timestamp,
        to: Timestamp,
    },
    /// Return multiple versions of entities
    Versions {
        limit: Option<usize>,
    },
}

/// Timestamp specification in temporal queries
#[derive(Debug, Clone, PartialEq)]
pub enum Timestamp {
    /// Epoch milliseconds
    Epoch(i64),
    /// ISO 8601 datetime
    DateTime(DateTime<Utc>),
    /// Current time
    Now,
    /// Relative time expression
    Relative {
        base: Box<Timestamp>,
        offset: TimeOffset,
    },
}

/// Time offset for relative timestamps
#[derive(Debug, Clone, PartialEq)]
pub struct TimeOffset {
    pub direction: OffsetDirection,
    pub interval: TimeInterval,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OffsetDirection {
    Add,
    Subtract,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TimeInterval {
    pub value: i64,
    pub unit: TimeUnit,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TimeUnit {
    Seconds,
    Minutes,
    Hours,
    Days,
    Weeks,
}

impl TimeInterval {
    pub fn to_duration(&self) -> Duration {
        match self.unit {
            TimeUnit::Seconds => Duration::seconds(self.value),
            TimeUnit::Minutes => Duration::minutes(self.value),
            TimeUnit::Hours => Duration::hours(self.value),
            TimeUnit::Days => Duration::days(self.value),
            TimeUnit::Weeks => Duration::weeks(self.value),
        }
    }
}

impl Timestamp {
    /// Resolve to an epoch milliseconds value
    pub fn resolve(&self) -> Result<i64, TemporalError> {
        match self {
            Timestamp::Epoch(ms) => Ok(*ms),
            Timestamp::DateTime(dt) => Ok(dt.timestamp_millis()),
            Timestamp::Now => Ok(Utc::now().timestamp_millis()),
            Timestamp::Relative { base, offset } => {
                let base_ms = base.resolve()?;
                let duration_ms = offset.interval.to_duration().num_milliseconds();
                match offset.direction {
                    OffsetDirection::Add => Ok(base_ms + duration_ms),
                    OffsetDirection::Subtract => Ok(base_ms - duration_ms),
                }
            }
        }
    }
}
```

### Parser Implementation
```rust
use nom::{
    branch::alt,
    bytes::complete::{tag, tag_no_case},
    character::complete::{digit1, multispace0, multispace1},
    combinator::{map, map_res, opt, value},
    sequence::{delimited, preceded, tuple},
    IResult,
};

/// Parse temporal clause
pub fn parse_temporal_clause(input: &str) -> IResult<&str, TemporalClause> {
    alt((
        parse_as_of,
        parse_during,
        parse_versions,
    ))(input)
}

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

fn parse_during(input: &str) -> IResult<&str, TemporalClause> {
    let (input, _) = tuple((
        tag_no_case("DURING"),
        multispace0,
        tag("("),
        multispace0,
    ))(input)?;

    let (input, from) = parse_timestamp(input)?;
    let (input, _) = tuple((multispace0, tag(","), multispace0))(input)?;
    let (input, to) = parse_timestamp(input)?;
    let (input, _) = tuple((multispace0, tag(")")))(input)?;

    Ok((input, TemporalClause::During { from, to }))
}

fn parse_versions(input: &str) -> IResult<&str, TemporalClause> {
    let (input, _) = tag_no_case("VERSIONS")(input)?;

    let (input, limit) = opt(preceded(
        tuple((multispace1, tag_no_case("LIMIT"), multispace1)),
        map_res(digit1, |s: &str| s.parse::<usize>()),
    ))(input)?;

    Ok((input, TemporalClause::Versions { limit }))
}

fn parse_timestamp(input: &str) -> IResult<&str, Timestamp> {
    alt((
        parse_now_expression,
        parse_epoch_timestamp,
        parse_iso_timestamp,
    ))(input)
}

fn parse_now_expression(input: &str) -> IResult<&str, Timestamp> {
    let (input, _) = tag_no_case("NOW")(input)?;

    let (input, offset) = opt(preceded(
        multispace0,
        parse_time_offset,
    ))(input)?;

    match offset {
        Some(off) => Ok((input, Timestamp::Relative {
            base: Box::new(Timestamp::Now),
            offset: off,
        })),
        None => Ok((input, Timestamp::Now)),
    }
}

fn parse_time_offset(input: &str) -> IResult<&str, TimeOffset> {
    let (input, direction) = alt((
        value(OffsetDirection::Subtract, tag("-")),
        value(OffsetDirection::Add, tag("+")),
    ))(input)?;

    let (input, _) = multispace0(input)?;
    let (input, interval) = parse_interval(input)?;

    Ok((input, TimeOffset { direction, interval }))
}

fn parse_interval(input: &str) -> IResult<&str, TimeInterval> {
    let (input, value) = map_res(digit1, |s: &str| s.parse::<i64>())(input)?;
    let (input, _) = multispace1(input)?;
    let (input, unit) = parse_time_unit(input)?;

    Ok((input, TimeInterval { value, unit }))
}

fn parse_time_unit(input: &str) -> IResult<&str, TimeUnit> {
    alt((
        value(TimeUnit::Seconds, alt((tag_no_case("SECONDS"), tag_no_case("SECOND")))),
        value(TimeUnit::Minutes, alt((tag_no_case("MINUTES"), tag_no_case("MINUTE")))),
        value(TimeUnit::Hours, alt((tag_no_case("HOURS"), tag_no_case("HOUR")))),
        value(TimeUnit::Days, alt((tag_no_case("DAYS"), tag_no_case("DAY")))),
        value(TimeUnit::Weeks, alt((tag_no_case("WEEKS"), tag_no_case("WEEK")))),
    ))(input)
}

fn parse_epoch_timestamp(input: &str) -> IResult<&str, Timestamp> {
    let (input, value) = map_res(digit1, |s: &str| s.parse::<i64>())(input)?;
    Ok((input, Timestamp::Epoch(value)))
}

fn parse_iso_timestamp(input: &str) -> IResult<&str, Timestamp> {
    let (input, _) = tag("'")(input)?;
    let (input, datetime_str) = nom::bytes::complete::take_until("'")(input)?;
    let (input, _) = tag("'")(input)?;

    let dt = datetime_str.parse::<DateTime<Utc>>()
        .map_err(|_| nom::Err::Error(nom::error::Error::new(input, nom::error::ErrorKind::Verify)))?;

    Ok((input, Timestamp::DateTime(dt)))
}
```

### Query Examples
```sql
-- Point-in-time query with epoch
SELECT * FROM Position AS OF 1706284800000

-- Point-in-time with ISO timestamp
SELECT * FROM Position AS OF '2024-01-26T12:00:00Z'

-- Relative time query
SELECT * FROM Position AS OF NOW - 1 HOURS

-- Time range query
SELECT * FROM Position DURING (1706284800000, 1706371200000)

-- Get last 5 versions
SELECT * FROM Position WHERE entity_id = '...' VERSIONS LIMIT 5

-- Combined with filters
SELECT * FROM Position, Velocity
WHERE Position.x > 100
AS OF NOW - 30 MINUTES
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-query/src/parser/temporal.rs` | Create | Temporal clause parser |
| `ecsdb-query/src/ast/temporal.rs` | Create | Temporal AST types |
| `ecsdb-query/src/parser/mod.rs` | Modify | Export temporal parser |
| `ecsdb-query/src/ast/mod.rs` | Modify | Export temporal types |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_as_of_epoch() {
        let (_, clause) = parse_temporal_clause("AS OF 1706284800000").unwrap();
        assert!(matches!(clause, TemporalClause::AsOf(Timestamp::Epoch(1706284800000))));
    }

    #[test]
    fn test_as_of_now() {
        let (_, clause) = parse_temporal_clause("AS OF NOW").unwrap();
        assert!(matches!(clause, TemporalClause::AsOf(Timestamp::Now)));
    }

    #[test]
    fn test_as_of_relative() {
        let (_, clause) = parse_temporal_clause("AS OF NOW - 1 HOURS").unwrap();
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
    fn test_during() {
        let (_, clause) = parse_temporal_clause("DURING (1000, 2000)").unwrap();
        if let TemporalClause::During { from, to } = clause {
            assert!(matches!(from, Timestamp::Epoch(1000)));
            assert!(matches!(to, Timestamp::Epoch(2000)));
        } else {
            panic!("Expected during clause");
        }
    }

    #[test]
    fn test_versions() {
        let (_, clause) = parse_temporal_clause("VERSIONS LIMIT 10").unwrap();
        assert!(matches!(clause, TemporalClause::Versions { limit: Some(10) }));
    }

    #[test]
    fn test_timestamp_resolution() {
        let ts = Timestamp::Relative {
            base: Box::new(Timestamp::Epoch(1000000)),
            offset: TimeOffset {
                direction: OffsetDirection::Add,
                interval: TimeInterval { value: 1, unit: TimeUnit::Hours },
            },
        };
        assert_eq!(ts.resolve().unwrap(), 1000000 + 3600000);
    }
}
```

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] All timestamp formats supported
- [ ] Relative time expressions working
- [ ] Documentation added for public types
- [ ] Error messages are descriptive
