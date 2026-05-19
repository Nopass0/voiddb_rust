# VoidDB Rust

Async Rust client and CLI for VoidDB.

Use it to connect to local or remote VoidDB servers, authenticate, work with databases and collections, run typed document queries, manage schemas, generate Rust structs, use the cache, upload Blob fields, manage S3-style objects, create backups, and import PostgreSQL databases.

## Install

```bash
cargo add voiddb_rust
```

CLI:

```bash
cargo install --git https://github.com/Nopass0/voiddb_rust vdb-rust
```

From a local checkout:

```bash
cargo install --path .
```

## Environment

```env
VOIDDB_URL=https://db.lowkey.su
VOIDDB_USERNAME=admin
VOIDDB_PASSWORD=your-password
```

Token auth:

```env
VOIDDB_URL=https://db.lowkey.su
VOIDDB_TOKEN=your-access-token
```

The CLI reads `.env` automatically.

## Client Usage

```rust
use serde_json::json;
use voiddb_rust::{FilterOp, QuerySpec, SortDir, VoidClient};

#[tokio::main]
async fn main() -> voiddb_rust::Result<()> {
    let mut client = VoidClient::from_env()?;
    client.login_from_env().await?;

    let users = client.db("app").collection("users");

    let id = users.insert(&json!({
        "email": "alice@example.com",
        "name": "Alice",
        "active": true
    })).await?;

    let query = QuerySpec::new()
        .r#where("active", FilterOp::Eq, true)?
        .order_by("email", SortDir::Asc)
        .limit(25);

    let rows: Vec<serde_json::Value> = users.query(Some(&query)).await?;
    println!("inserted={id} rows={}", rows.len());

    Ok(())
}
```

## CLI

Short workflow:

```bash
vdb-rust init
vdb-rust pull
vdb-rust plan
vdb-rust push
vdb-rust gen
vdb-rust tables
vdb-rust health
```

Defaults:

```text
.voiddb-rust/
  schema.json
  generated/
    models.rs
```

Remote server example:

```bash
vdb-rust --url https://db.lowkey.su --username admin --password "$VOIDDB_PASSWORD" pull
```

Use `plan` before `push`:

```bash
vdb-rust plan
vdb-rust push
```

Schema push is non-destructive: it creates missing databases and collections and updates schemas listed in `schema.json`. It does not delete databases that are absent from the local schema.

## Generated Types

After `vdb-rust pull`, include generated structs:

```rust
mod voiddb_generated {
    include!("../.voiddb-rust/generated/models.rs");
}

use voiddb_generated::AppUsers;

let rows: Vec<AppUsers> = client
    .db("app")
    .collection("users")
    .query(Some(&QuerySpec::new().limit(10)))
    .await?;
```

## Blob Fields

Document-owned file upload:

```rust
use bytes::Bytes;
use voiddb_rust::UploadFileOptions;

let blob = client
    .db("media")
    .collection("assets")
    .upload_file(
        "asset-123",
        "original",
        Bytes::from_static(b"hello voiddb"),
        UploadFileOptions {
            filename: Some("hello.txt".into()),
            content_type: Some("text/plain".into()),
            ..Default::default()
        },
    )
    .await?;

println!("{}", client.db("media").collection("assets").blob_url(&blob));
```

Raw S3-style object storage:

```rust
client.blobs().create_bucket("media").await?;
client
    .blobs()
    .put_object("media", "folder/hello.txt", "hello", Some("text/plain"))
    .await?;
```

## Cache

```rust
client.cache().set("session:1", &json!({"ok": true}), Some(3600)).await?;
let value: Option<serde_json::Value> = client.cache().get_json("session:1").await?;
```

## Backups And Import

```rust
let backups = client.backups().list_files().await?;
let archive = client.backups().create().await?;

let import = client
    .import_postgres(&voiddb_rust::PostgresImportRequest {
        url: std::env::var("DATABASE_URL").unwrap(),
        database: Some("imported".into()),
        schema: Some("public".into()),
    })
    .await?;
```

## Links

- VoidDB server: https://github.com/Nopass0/void
- TypeScript ORM: https://github.com/Nopass0/void_ts
- Go SDK: https://github.com/Nopass0/void_go

## License

MIT
