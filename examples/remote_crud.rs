use serde_json::json;
use voiddb_rust::{FilterOp, QuerySpec, SortDir, VoidClient};

#[tokio::main]
async fn main() -> voiddb_rust::Result<()> {
    let mut client = VoidClient::from_env()?;
    if client.token().is_none() {
        client.login_from_env().await?;
    }

    let db_name = std::env::var("VOIDDB_EXAMPLE_DB").unwrap_or_else(|_| "rust_example".into());
    let col = client.db(&db_name).collection("users");

    if !client.list_databases().await?.contains(&db_name) {
        client.create_database(&db_name).await?;
    }
    let collections = client.db(&db_name).list_collections().await?;
    if !collections.contains(&"users".to_string()) {
        client.db(&db_name).create_collection("users").await?;
    }

    let id = col
        .insert(&json!({
            "email": "rust@example.com",
            "name": "Rust Client",
            "active": true
        }))
        .await?;

    let query = QuerySpec::new()
        .r#where("active", FilterOp::Eq, true)?
        .order_by("email", SortDir::Asc)
        .limit(10);

    let rows: Vec<serde_json::Value> = col.query(Some(&query)).await?;
    println!("inserted={id} rows={}", rows.len());
    Ok(())
}
