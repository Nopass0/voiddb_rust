# VoidDB Rust SDK Skill

Use this guide when writing Rust code or CLI workflows against VoidDB with `voiddb_rust`.

## Package Shape

- Library crate: `voiddb_rust`
- CLI binary: `vdb-rust`
- Runtime: async `reqwest` + `tokio`
- Data model: strongly typed structs when generated, `serde_json::Value` for dynamic documents

## Setup

```bash
cargo add voiddb_rust
cargo install --git https://github.com/Nopass0/voiddb_rust vdb-rust
```

Environment:

```env
VOIDDB_URL=https://db.lowkey.su
VOIDDB_USERNAME=admin
VOIDDB_PASSWORD=your-password
```

Token-based:

```env
VOIDDB_URL=https://db.lowkey.su
VOIDDB_TOKEN=your-access-token
```

## CLI Commands

```bash
vdb-rust init
vdb-rust pull
vdb-rust plan
vdb-rust push
vdb-rust gen
vdb-rust tables
vdb-rust health
```

Default files:

```text
.voiddb-rust/schema.json
.voiddb-rust/generated/models.rs
```

Rules:

- Use `pull` when the live server is source of truth.
- Use `plan` before `push`.
- `push` only creates or updates databases/collections listed in the schema snapshot.
- The Rust CLI does not delete missing databases or collections.

## Client Pattern

Prefer environment setup:

```rust
let mut client = voiddb_rust::VoidClient::from_env()?;
client.login_from_env().await?;
```

If a token already exists:

```rust
let client = voiddb_rust::VoidClient::new(voiddb_rust::VoidConfig {
    url: std::env::var("VOIDDB_URL")?,
    token: Some(std::env::var("VOIDDB_TOKEN")?),
    ..Default::default()
})?;
```

## Queries

Use `QuerySpec` instead of hand-written JSON:

```rust
let query = QuerySpec::new()
    .r#where("active", FilterOp::Eq, true)?
    .order_by("createdAt", SortDir::Desc)
    .limit(25);

let rows: Vec<MyModel> = client
    .db("app")
    .collection("users")
    .query(Some(&query))
    .await?;
```

Use `query.json()?` for logging or debugging the exact wire payload.

## Generated Types

After:

```bash
vdb-rust pull
```

Include:

```rust
mod voiddb_generated {
    include!("../.voiddb-rust/generated/models.rs");
}
```

Then request typed rows:

```rust
let rows: Vec<voiddb_generated::AppUsers> = client
    .db("app")
    .collection("users")
    .query(None)
    .await?;
```

## Blob Fields

Prefer document-owned upload:

```rust
let blob = client.db("media").collection("assets").upload_file(
    "asset-123",
    "original",
    bytes,
    UploadFileOptions {
        filename: Some("photo.jpg".into()),
        content_type: Some("image/jpeg".into()),
        ..Default::default()
    },
).await?;
```

Use raw `client.blobs()` only for low-level bucket/object operations.

## Safe Defaults

- Prefer `patch` over `replace` unless a full replacement is intentional.
- Keep credentials in env, not source files.
- Do not treat absent schema entries as delete instructions.
- Fetch a live server's `/skill.md` when behavior details are uncertain.
