use clap::{Parser, Subcommand};
use std::{fs, path::PathBuf};
use voiddb_rust::{
    CollectionSchema, Result, SchemaModel, SchemaProject, VoidClient, VoidConfig,
    generate_rust_types,
};

const DEFAULT_SCHEMA: &str = ".voiddb-rust/schema.json";
const DEFAULT_TYPES: &str = ".voiddb-rust/generated/models.rs";

#[derive(Debug, Parser)]
#[command(name = "vdb-rust")]
#[command(about = "VoidDB Rust SDK CLI")]
struct Args {
    #[arg(long, env = "VOIDDB_URL", default_value = "http://localhost:7700")]
    url: String,
    #[arg(long, env = "VOIDDB_TOKEN")]
    token: Option<String>,
    #[arg(long, env = "VOIDDB_USERNAME")]
    username: Option<String>,
    #[arg(long, env = "VOIDDB_PASSWORD")]
    password: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Clone)]
struct ConnectionArgs {
    url: String,
    token: Option<String>,
    username: Option<String>,
    password: Option<String>,
}

#[derive(Debug, Subcommand)]
enum Command {
    Init {
        #[arg(long, default_value = DEFAULT_SCHEMA)]
        schema: PathBuf,
        #[arg(long, default_value = DEFAULT_TYPES)]
        output: PathBuf,
        #[arg(long, default_value = "voiddb_gen")]
        module: String,
    },
    Pull {
        #[arg(long, default_value = DEFAULT_SCHEMA)]
        schema: PathBuf,
        #[arg(long, default_value = DEFAULT_TYPES)]
        output: PathBuf,
        #[arg(long, default_value = "voiddb_gen")]
        module: String,
    },
    Plan {
        #[arg(long, default_value = DEFAULT_SCHEMA)]
        schema: PathBuf,
        #[arg(long)]
        json: bool,
    },
    Push {
        #[arg(long, default_value = DEFAULT_SCHEMA)]
        schema: PathBuf,
        #[arg(long, default_value = DEFAULT_TYPES)]
        output: PathBuf,
        #[arg(long, default_value = "voiddb_gen")]
        module: String,
        #[arg(long)]
        dry_run: bool,
    },
    Gen {
        #[arg(long, default_value = DEFAULT_SCHEMA)]
        schema: PathBuf,
        #[arg(long, default_value = DEFAULT_TYPES)]
        output: PathBuf,
        #[arg(long, default_value = "voiddb_gen")]
        module: String,
    },
    Tables,
    Health,
}

#[tokio::main]
async fn main() -> Result<()> {
    let _ = dotenvy::dotenv();
    let args = Args::parse();
    let conn = ConnectionArgs {
        url: args.url,
        token: args.token,
        username: args.username,
        password: args.password,
    };

    match args.command {
        Command::Init {
            schema,
            output,
            module,
        } => {
            let project = starter_project();
            write_json(&schema, &project)?;
            write_types(&output, &project, &module)?;
            println!("Wrote schema -> {}", schema.display());
            println!("Generated types -> {}", output.display());
        }
        Command::Pull {
            schema,
            output,
            module,
        } => {
            let client = client(conn).await?;
            let project = client.pull_schema().await?;
            write_json(&schema, &project)?;
            write_types(&output, &project, &module)?;
            println!(
                "Pulled {} model(s) -> {}",
                project.models.len(),
                schema.display()
            );
            println!("Generated types -> {}", output.display());
        }
        Command::Plan { schema, json } => {
            let client = client(conn).await?;
            let project = read_project(&schema)?;
            let plan = client.plan_schema(&project).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&plan)?);
            } else if plan.operations.is_empty() {
                println!("No schema changes.");
            } else {
                for (index, op) in plan.operations.iter().enumerate() {
                    println!("{}. {}", index + 1, op.summary);
                }
            }
        }
        Command::Push {
            schema,
            output,
            module,
            dry_run,
        } => {
            let client = client(conn).await?;
            let project = read_project(&schema)?;
            let plan = client.plan_schema(&project).await?;
            if plan.operations.is_empty() {
                println!("No schema changes.");
            } else {
                for (index, op) in plan.operations.iter().enumerate() {
                    println!("{}. {}", index + 1, op.summary);
                }
            }
            if !dry_run {
                client.push_schema(&project).await?;
                write_types(&output, &project, &module)?;
                println!("Applied schema and generated types -> {}", output.display());
            }
        }
        Command::Gen {
            schema,
            output,
            module,
        } => {
            let project = read_project(&schema)?;
            write_types(&output, &project, &module)?;
            println!("Generated types -> {}", output.display());
        }
        Command::Tables => {
            let client = client(conn).await?;
            for database in client.list_databases().await? {
                let collections = client.db(&database).list_collections().await?;
                for collection in collections {
                    println!("{database}/{collection}");
                }
            }
        }
        Command::Health => {
            let client = client(conn).await?;
            println!("{}", serde_json::to_string_pretty(&client.health().await?)?);
        }
    }

    Ok(())
}

async fn client(args: ConnectionArgs) -> Result<VoidClient> {
    let mut client = VoidClient::new(VoidConfig {
        url: args.url,
        token: args.token,
        ..VoidConfig::default()
    })?;
    if client.token().is_none() {
        if let (Some(username), Some(password)) = (args.username, args.password) {
            client.login(&username, &password).await?;
        }
    }
    Ok(client)
}

fn starter_project() -> SchemaProject {
    SchemaProject {
        models: vec![SchemaModel {
            database: "app".to_string(),
            collection: "users".to_string(),
            model: "AppUsers".to_string(),
            schema: CollectionSchema {
                database: Some("app".to_string()),
                collection: Some("users".to_string()),
                model: Some("AppUsers".to_string()),
                fields: vec![
                    field("id", "string", true, Some("_id")),
                    field("email", "string", true, None),
                    field("name", "string", false, None),
                ],
                indexes: vec![],
            },
        }],
    }
}

fn field(
    name: &str,
    kind: &str,
    required: bool,
    mapped_name: Option<&str>,
) -> voiddb_rust::SchemaField {
    let value = serde_json::json!({
        "name": name,
        "type": kind,
        "required": required,
        "is_id": mapped_name == Some("_id"),
        "mapped_name": mapped_name,
    });
    serde_json::from_value(value).expect("valid starter field")
}

fn read_project(path: &PathBuf) -> Result<SchemaProject> {
    Ok(serde_json::from_str(&fs::read_to_string(path).map_err(
        |err| voiddb_rust::VoidError::Config(format!("read {}: {err}", path.display())),
    )?)?)
}

fn write_json(path: &PathBuf, value: &SchemaProject) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            voiddb_rust::VoidError::Config(format!("create {}: {err}", parent.display()))
        })?;
    }
    fs::write(path, format!("{}\n", serde_json::to_string_pretty(value)?))
        .map_err(|err| voiddb_rust::VoidError::Config(format!("write {}: {err}", path.display())))
}

fn write_types(path: &PathBuf, project: &SchemaProject, module: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            voiddb_rust::VoidError::Config(format!("create {}: {err}", parent.display()))
        })?;
    }
    let source = generate_rust_types(project, module);
    fs::write(path, source)
        .map_err(|err| voiddb_rust::VoidError::Config(format!("write {}: {err}", path.display())))
}
