# TICKET-18-020: Operational CLI Tool

## Metadata
- **Sprint:** 18
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-15-015, TICKET-16-001, TICKET-18-015
- **Blocks:** None

## Description
Implement a command-line tool for database operations and administration. This tool provides operators with the ability to manage, monitor, and troubleshoot ECSdb instances without writing custom code. Essential for production operations.

## Acceptance Criteria
- [ ] Server status and health checks
- [ ] Database statistics and metrics
- [ ] Entity inspection and manipulation
- [ ] Query execution from CLI
- [ ] Backup and restore commands
- [ ] Configuration validation
- [ ] Log level adjustment
- [ ] Connection testing
- [ ] Output in JSON and human-readable formats

## Technical Details

### CLI Structure

```rust
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "ecsdb-cli", version, about = "ECSdb command-line tool")]
pub struct Cli {
    #[arg(short, long, env = "ECSDB_URL", default_value = "http://localhost:9420")]
    pub url: String,

    #[arg(short, long, env = "ECSDB_TOKEN")]
    pub token: Option<String>,

    #[arg(long, default_value = "text")]
    pub format: OutputFormat,

    #[arg(short, long)]
    pub verbose: bool,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Clone, Copy)]
pub enum OutputFormat {
    Text,
    Json,
    Table,
}

#[derive(Subcommand)]
pub enum Commands {
    Server(ServerCommands),
    Entity(EntityCommands),
    Query(QueryCommands),
    Schema(SchemaCommands),
    Backup(BackupCommands),
    Admin(AdminCommands),
}
```

### Server Commands

```rust
#[derive(Subcommand)]
pub enum ServerCommands {
    #[command(about = "Check server health")]
    Health,

    #[command(about = "Show server status")]
    Status,

    #[command(about = "Show server statistics")]
    Stats,

    #[command(about = "Show server configuration")]
    Config,

    #[command(about = "Test connection to server")]
    Ping,
}

async fn handle_server_command(client: &EcsDbClient, cmd: ServerCommands, format: OutputFormat) -> Result<(), CliError> {
    match cmd {
        ServerCommands::Health => {
            let health = client.health().check().await?;
            output_health(&health, format);
        }
        ServerCommands::Status => {
            let status = client.admin().status().await?;
            output_status(&status, format);
        }
        ServerCommands::Stats => {
            let stats = client.admin().statistics().await?;
            output_stats(&stats, format);
        }
        ServerCommands::Config => {
            let config = client.admin().config().await?;
            output_config(&config, format);
        }
        ServerCommands::Ping => {
            let start = std::time::Instant::now();
            client.health().check().await?;
            let latency = start.elapsed();
            println!("Server is reachable (latency: {:?})", latency);
        }
    }
    Ok(())
}
```

### Entity Commands

```rust
#[derive(Subcommand)]
pub enum EntityCommands {
    #[command(about = "Get entity by ID")]
    Get {
        id: String,
        #[arg(long)]
        at_time: Option<String>,
    },

    #[command(about = "Create new entity")]
    Create {
        #[arg(short, long)]
        state: String,  // JSON state
    },

    #[command(about = "Update entity")]
    Update {
        id: String,
        #[arg(short, long)]
        state: String,
    },

    #[command(about = "Delete entity")]
    Delete {
        id: String,
        #[arg(long)]
        force: bool,
    },

    #[command(about = "Show entity history")]
    History {
        id: String,
        #[arg(long, default_value = "10")]
        limit: usize,
    },

    #[command(about = "List entity components")]
    Components {
        id: String,
    },
}

async fn handle_entity_command(client: &EcsDbClient, cmd: EntityCommands, format: OutputFormat) -> Result<(), CliError> {
    match cmd {
        EntityCommands::Get { id, at_time } => {
            let entity_id = parse_entity_id(&id)?;

            let entity = if let Some(time_str) = at_time {
                let time = parse_datetime(&time_str)?;
                client.temporal().get_entity_at(entity_id, time).await?
            } else {
                client.entity().get(entity_id).await?
            };

            match entity {
                Some(e) => output_entity(&e, format),
                None => println!("Entity not found"),
            }
        }
        EntityCommands::Create { state } => {
            let state: serde_json::Value = serde_json::from_str(&state)?;
            let entity = client.entity().create(state).await?;
            output_entity(&entity, format);
        }
        EntityCommands::Update { id, state } => {
            let entity_id = parse_entity_id(&id)?;
            let state: serde_json::Value = serde_json::from_str(&state)?;
            let entity = client.entity().update(entity_id, state).await?;
            output_entity(&entity, format);
        }
        EntityCommands::Delete { id, force } => {
            let entity_id = parse_entity_id(&id)?;

            if !force {
                print!("Are you sure you want to delete entity {}? [y/N] ", id);
                std::io::stdout().flush()?;

                let mut input = String::new();
                std::io::stdin().read_line(&mut input)?;

                if !input.trim().eq_ignore_ascii_case("y") {
                    println!("Cancelled");
                    return Ok(());
                }
            }

            client.entity().delete(entity_id).await?;
            println!("Entity {} deleted", id);
        }
        EntityCommands::History { id, limit } => {
            let entity_id = parse_entity_id(&id)?;
            let history = client.temporal().get_entity_history(entity_id, limit).await?;
            output_history(&history, format);
        }
        EntityCommands::Components { id } => {
            let entity_id = parse_entity_id(&id)?;
            let entity = client.entity().get(entity_id).await?
                .ok_or(CliError::EntityNotFound(id))?;
            output_components(&entity, format);
        }
    }
    Ok(())
}
```

### Query Commands

```rust
#[derive(Subcommand)]
pub enum QueryCommands {
    #[command(about = "Execute a query")]
    Run {
        #[arg(short, long)]
        filter: String,

        #[arg(long)]
        limit: Option<usize>,

        #[arg(long)]
        offset: Option<usize>,

        #[arg(long)]
        count_only: bool,
    },

    #[command(about = "Count matching entities")]
    Count {
        #[arg(short, long)]
        filter: String,
    },

    #[command(about = "Check if any entities match")]
    Exists {
        #[arg(short, long)]
        filter: String,
    },
}

async fn handle_query_command(client: &EcsDbClient, cmd: QueryCommands, format: OutputFormat) -> Result<(), CliError> {
    match cmd {
        QueryCommands::Run { filter, limit, offset, count_only } => {
            let filter: serde_json::Value = serde_json::from_str(&filter)?;

            let mut query = client.query()
                .filter(filter);

            if let Some(l) = limit {
                query = query.limit(l);
            }
            if let Some(o) = offset {
                query = query.offset(o);
            }

            if count_only {
                let count = query.count().await?;
                println!("{}", count);
            } else {
                let results = query.execute().await?;
                output_query_results(&results, format);
            }
        }
        QueryCommands::Count { filter } => {
            let filter: serde_json::Value = serde_json::from_str(&filter)?;
            let count = client.query().filter(filter).count().await?;
            println!("{}", count);
        }
        QueryCommands::Exists { filter } => {
            let filter: serde_json::Value = serde_json::from_str(&filter)?;
            let exists = client.query().filter(filter).exists().await?;
            println!("{}", exists);
        }
    }
    Ok(())
}
```

### Backup Commands

```rust
#[derive(Subcommand)]
pub enum BackupCommands {
    #[command(about = "Create a new backup")]
    Create {
        #[arg(long)]
        output: PathBuf,

        #[arg(long)]
        incremental: bool,

        #[arg(long)]
        compress: bool,
    },

    #[command(about = "List available backups")]
    List,

    #[command(about = "Verify backup integrity")]
    Verify {
        path: PathBuf,
    },

    #[command(about = "Restore from backup")]
    Restore {
        path: PathBuf,

        #[arg(long)]
        target_dir: PathBuf,

        #[arg(long)]
        point_in_time: Option<String>,
    },

    #[command(about = "Show backup info")]
    Info {
        path: PathBuf,
    },
}

async fn handle_backup_command(client: &EcsDbClient, cmd: BackupCommands, format: OutputFormat) -> Result<(), CliError> {
    match cmd {
        BackupCommands::Create { output, incremental, compress } => {
            println!("Creating backup...");

            let result = if incremental {
                client.admin().create_incremental_backup(&output, compress).await?
            } else {
                client.admin().create_full_backup(&output, compress).await?
            };

            println!("Backup created: {:?}", output);
            println!("  Entities: {}", result.entity_count);
            println!("  Size: {} bytes", result.size_bytes);
        }
        BackupCommands::List => {
            let backups = client.admin().list_backups().await?;
            output_backups(&backups, format);
        }
        BackupCommands::Verify { path } => {
            println!("Verifying backup {:?}...", path);
            let result = client.admin().verify_backup(&path).await?;

            if result.valid {
                println!("Backup is valid");
                println!("  Entities: {}", result.entity_count);
                println!("  Checksum: {}", result.checksum);
            } else {
                println!("Backup is INVALID: {}", result.error.unwrap_or_default());
            }
        }
        BackupCommands::Restore { path, target_dir, point_in_time } => {
            println!("Restoring backup {:?} to {:?}...", path, target_dir);

            let pit = point_in_time.map(|s| parse_datetime(&s)).transpose()?;

            let result = client.admin().restore_backup(&path, &target_dir, pit).await?;

            println!("Restore completed");
            println!("  Entities restored: {}", result.entity_count);
        }
        BackupCommands::Info { path } => {
            let info = BackupReader::read_metadata(&path).await?;
            output_backup_info(&info, format);
        }
    }
    Ok(())
}
```

### Admin Commands

```rust
#[derive(Subcommand)]
pub enum AdminCommands {
    #[command(about = "Set server log level")]
    LogLevel {
        level: String,
    },

    #[command(about = "Force compaction")]
    Compact {
        #[arg(long)]
        full: bool,
    },

    #[command(about = "Create checkpoint")]
    Checkpoint,

    #[command(about = "Show active transactions")]
    Transactions,

    #[command(about = "Kill a transaction")]
    KillTransaction {
        id: u64,
    },

    #[command(about = "Drain connections (for maintenance)")]
    Drain {
        #[arg(long, default_value = "30")]
        timeout_secs: u64,
    },
}
```

### Output Formatting

```rust
fn output_entity(entity: &Entity, format: OutputFormat) {
    match format {
        OutputFormat::Json => {
            println!("{}", serde_json::to_string_pretty(entity).unwrap());
        }
        OutputFormat::Text => {
            println!("Entity ID: {}", entity.id);
            println!("Created:   {}", entity.created_at);
            println!("Updated:   {}", entity.updated_at);
            println!("State:");
            for (component, data) in &entity.state {
                println!("  {}:", component);
                println!("    {}", serde_json::to_string_pretty(data).unwrap());
            }
        }
        OutputFormat::Table => {
            // Use prettytable for tabular output
            let mut table = Table::new();
            table.add_row(row!["Field", "Value"]);
            table.add_row(row!["ID", entity.id]);
            table.add_row(row!["Created", entity.created_at]);
            table.add_row(row!["Updated", entity.updated_at]);
            table.printstd();
        }
    }
}
```

### Usage Examples

```bash
# Check server health
ecsdb-cli server health

# Get entity by ID
ecsdb-cli entity get 12345

# Get entity at specific time
ecsdb-cli entity get 12345 --at-time "2024-01-15T10:30:00Z"

# Create entity
ecsdb-cli entity create --state '{"Player": {"name": "Alice", "level": 1}}'

# Run query
ecsdb-cli query run --filter '{"Player": {"level": {"$gt": 10}}}' --limit 10

# Count entities
ecsdb-cli query count --filter '{"Enemy": {}}'

# Create backup
ecsdb-cli backup create --output /backups/full.backup --compress

# Restore backup
ecsdb-cli backup restore /backups/full.backup --target-dir /var/ecsdb/data

# JSON output
ecsdb-cli --format json server stats
```

### Implementation Notes
- All commands support --format for output control
- Authentication via token or environment variable
- Verbose mode shows request/response details
- Interactive prompts for destructive operations
- Exit codes indicate success/failure
- Pipes and redirects work correctly

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-cli/Cargo.toml` | Create | CLI crate |
| `ecsdb-cli/src/main.rs` | Create | Entry point |
| `ecsdb-cli/src/commands/mod.rs` | Create | Command modules |
| `ecsdb-cli/src/commands/server.rs` | Create | Server commands |
| `ecsdb-cli/src/commands/entity.rs` | Create | Entity commands |
| `ecsdb-cli/src/commands/query.rs` | Create | Query commands |
| `ecsdb-cli/src/commands/backup.rs` | Create | Backup commands |
| `ecsdb-cli/src/commands/admin.rs` | Create | Admin commands |
| `ecsdb-cli/src/output.rs` | Create | Output formatting |

## Testing Requirements
- [ ] Unit tests for argument parsing
- [ ] Tests for output formatting
- [ ] Integration tests with mock server
- [ ] Manual testing of all commands
- [ ] Error handling tests

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Commands work correctly
- [ ] Help text is clear
- [ ] Documentation added
- [ ] Code reviewed
