//! Async Rust client for VoidDB.
//!
//! The crate is intentionally thin over the public HTTP API. It supports
//! remote VoidDB instances, JWT auth, document CRUD, query DSL, schema
//! metadata, cache, S3-style blobs, backups, and PostgreSQL import.

use bytes::Bytes;
use reqwest::{Method, StatusCode, multipart};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{env, fmt, time::Duration};

/// Convenient crate result type.
pub type Result<T> = std::result::Result<T, VoidError>;

/// Errors returned by the VoidDB Rust client.
#[derive(Debug, thiserror::Error)]
pub enum VoidError {
    #[error("configuration error: {0}")]
    Config(String),
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("voiddb api error {status}: {message}")]
    Api { status: StatusCode, message: String },
    #[error("resource not found")]
    NotFound,
}

/// Root client configuration.
#[derive(Debug, Clone)]
pub struct VoidConfig {
    pub url: String,
    pub token: Option<String>,
    pub timeout: Duration,
}

impl VoidConfig {
    /// Builds config from `VOIDDB_URL`, `VOIDDB_TOKEN`, and `VOIDDB_TIMEOUT_SECONDS`.
    pub fn from_env() -> Result<Self> {
        let url = first_env(&["VOIDDB_URL", "VOID_URL"])
            .ok_or_else(|| VoidError::Config("VOIDDB_URL is required".to_string()))?;
        let token = first_env(&["VOIDDB_TOKEN", "VOID_TOKEN"]);
        let timeout = first_env(&["VOIDDB_TIMEOUT_SECONDS", "VOID_TIMEOUT_SECONDS"])
            .and_then(|raw| raw.parse::<u64>().ok())
            .map(Duration::from_secs)
            .unwrap_or_else(|| Duration::from_secs(30));

        Ok(Self {
            url,
            token,
            timeout,
        })
    }
}

impl Default for VoidConfig {
    fn default() -> Self {
        Self {
            url: "http://localhost:7700".to_string(),
            token: None,
            timeout: Duration::from_secs(30),
        }
    }
}

/// Auth token pair returned by VoidDB.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenPair {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: i64,
}

/// Authenticated user returned by `/v1/auth/me`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub role: String,
    pub created_at: i64,
    #[serde(default)]
    pub databases: Vec<String>,
}

/// Engine health response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Health {
    pub status: String,
    pub version: String,
}

/// Engine stats response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineStats {
    pub memtable_size: i64,
    pub memtable_count: i64,
    pub segments: i64,
    pub cache_len: i64,
    pub cache_used: i64,
    pub wal_seq: i64,
}

/// Raw document type for dynamic code.
pub type Document = Value;

/// Query comparison operator.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterOp {
    Eq,
    Ne,
    Gt,
    Gte,
    Lt,
    Lte,
    Contains,
    StartsWith,
    In,
}

impl fmt::Display for FilterOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let value = match self {
            Self::Eq => "eq",
            Self::Ne => "ne",
            Self::Gt => "gt",
            Self::Gte => "gte",
            Self::Lt => "lt",
            Self::Lte => "lte",
            Self::Contains => "contains",
            Self::StartsWith => "starts_with",
            Self::In => "in",
        };
        f.write_str(value)
    }
}

/// Sort direction.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SortDir {
    Asc,
    Desc,
}

/// A query predicate or logical group.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum QueryNode {
    Predicate {
        field: String,
        op: FilterOp,
        value: Value,
    },
    And {
        #[serde(rename = "AND")]
        and: Vec<QueryNode>,
    },
    Or {
        #[serde(rename = "OR")]
        or: Vec<QueryNode>,
    },
}

/// Query sort entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuerySort {
    pub field: String,
    pub dir: SortDir,
}

/// Full query payload.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QuerySpec {
    #[serde(rename = "where")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub where_clause: Option<QueryNode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub order_by: Vec<QuerySort>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skip: Option<u64>,
}

impl QuerySpec {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn where_eq(mut self, field: impl Into<String>, value: impl Serialize) -> Result<Self> {
        self = self.r#where(field, FilterOp::Eq, value)?;
        Ok(self)
    }

    pub fn r#where(
        mut self,
        field: impl Into<String>,
        op: FilterOp,
        value: impl Serialize,
    ) -> Result<Self> {
        let node = QueryNode::Predicate {
            field: field.into(),
            op,
            value: serde_json::to_value(value)?,
        };
        self.where_clause = match self.where_clause.take() {
            None => Some(node),
            Some(QueryNode::And { mut and }) => {
                and.push(node);
                Some(QueryNode::And { and })
            }
            Some(existing) => Some(QueryNode::And {
                and: vec![existing, node],
            }),
        };
        Ok(self)
    }

    pub fn order_by(mut self, field: impl Into<String>, dir: SortDir) -> Self {
        self.order_by.push(QuerySort {
            field: field.into(),
            dir,
        });
        self
    }

    pub fn limit(mut self, limit: u64) -> Self {
        self.limit = Some(limit);
        self
    }

    pub fn skip(mut self, skip: u64) -> Self {
        self.skip = Some(skip);
        self
    }

    pub fn json(&self) -> Result<Value> {
        Ok(serde_json::to_value(self)?)
    }
}

/// Query response envelope.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryResult<T = Value> {
    pub results: Vec<T>,
    pub count: i64,
}

/// Schema field type.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SchemaFieldType {
    String,
    Number,
    Boolean,
    Datetime,
    Array,
    Object,
    Blob,
    Relation,
}

/// Relation metadata for schema fields.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SchemaRelation {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_delete: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_update: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Collection index metadata.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SchemaIndex {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub fields: Vec<String>,
    #[serde(default)]
    pub unique: bool,
    #[serde(default)]
    pub primary: bool,
}

/// Collection schema field.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SchemaField {
    pub name: String,
    #[serde(rename = "type")]
    pub field_type: SchemaFieldType,
    #[serde(default)]
    pub required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_expr: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prisma_type: Option<String>,
    #[serde(default)]
    pub unique: bool,
    #[serde(default)]
    pub is_id: bool,
    #[serde(default)]
    pub list: bool,
    #[serde(rename = "virtual")]
    #[serde(default)]
    pub virtual_field: bool,
    #[serde(default)]
    pub auto_updated_at: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mapped_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relation: Option<SchemaRelation>,
}

/// Collection schema metadata.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CollectionSchema {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub database: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collection: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default)]
    pub fields: Vec<SchemaField>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub indexes: Vec<SchemaIndex>,
}

/// Blob reference stored inside documents.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlobRef {
    #[serde(rename = "_blob_bucket")]
    pub bucket: String,
    #[serde(rename = "_blob_key")]
    pub key: String,
    #[serde(rename = "_blob_url", default)]
    pub url: Option<String>,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub etag: Option<String>,
    #[serde(default)]
    pub size: Option<i64>,
    #[serde(default)]
    pub last_modified: Option<String>,
    #[serde(default)]
    pub metadata: Option<Value>,
}

/// Blob object metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObjectMeta {
    pub bucket: String,
    pub key: String,
    pub size: i64,
    pub content_type: String,
    pub etag: String,
    pub last_modified: String,
    #[serde(default)]
    pub metadata: Option<Value>,
}

/// Upload options for document Blob fields.
#[derive(Debug, Clone, Default)]
pub struct UploadFileOptions {
    pub bucket: Option<String>,
    pub key: Option<String>,
    pub filename: Option<String>,
    pub content_type: Option<String>,
}

/// Backup settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupSettings {
    pub dir: String,
    pub retain: i64,
    #[serde(default)]
    pub schedule_cron: String,
    #[serde(default)]
    pub next_run: Option<String>,
}

/// Backup archive metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupFileInfo {
    pub name: String,
    pub size: i64,
    pub modified_at: String,
}

/// PostgreSQL import request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostgresImportRequest {
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub database: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
}

/// PostgreSQL import result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostgresImportResult {
    pub database: String,
    pub source: String,
    pub schema: String,
    pub total_rows: i64,
    pub total_tables: i64,
    pub tables: Vec<PostgresImportTable>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostgresImportTable {
    pub name: String,
    pub rows: i64,
}

/// One collection entry inside a pulled schema snapshot.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SchemaModel {
    pub database: String,
    pub collection: String,
    pub model: String,
    pub schema: CollectionSchema,
}

/// A database-wide schema snapshot used by the CLI.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SchemaProject {
    pub models: Vec<SchemaModel>,
}

/// Root VoidDB client. Clone it freely; reqwest handles pooling internally.
#[derive(Debug, Clone)]
pub struct VoidClient {
    base_url: String,
    token: Option<String>,
    http: reqwest::Client,
}

impl VoidClient {
    /// Creates a client from explicit config.
    pub fn new(config: VoidConfig) -> Result<Self> {
        let base_url = config.url.trim_end_matches('/').to_string();
        if base_url.is_empty() {
            return Err(VoidError::Config("url must not be empty".to_string()));
        }
        let http = reqwest::Client::builder().timeout(config.timeout).build()?;
        Ok(Self {
            base_url,
            token: config.token,
            http,
        })
    }

    /// Creates a client from environment variables.
    pub fn from_env() -> Result<Self> {
        Self::new(VoidConfig::from_env()?)
    }

    /// Returns the configured API URL.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Returns the current access token, if any.
    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    /// Sets or replaces the access token.
    pub fn set_token(&mut self, token: impl Into<String>) {
        self.token = Some(token.into());
    }

    /// Checks `/health`.
    pub async fn health(&self) -> Result<Health> {
        self.get("/health").await
    }

    /// Logs in and stores the returned access token on this client.
    pub async fn login(&mut self, username: &str, password: &str) -> Result<TokenPair> {
        let pair: TokenPair = self
            .post(
                "/v1/auth/login",
                &json!({ "username": username, "password": password }),
            )
            .await?;
        self.token = Some(pair.access_token.clone());
        Ok(pair)
    }

    /// Logs in with `VOIDDB_USERNAME` / `VOIDDB_PASSWORD`.
    pub async fn login_from_env(&mut self) -> Result<TokenPair> {
        let username = first_env(&["VOIDDB_USERNAME", "VOID_USERNAME"])
            .ok_or_else(|| VoidError::Config("VOIDDB_USERNAME is required".to_string()))?;
        let password = first_env(&["VOIDDB_PASSWORD", "VOID_PASSWORD"])
            .ok_or_else(|| VoidError::Config("VOIDDB_PASSWORD is required".to_string()))?;
        self.login(&username, &password).await
    }

    pub async fn me(&self) -> Result<User> {
        self.get("/v1/auth/me").await
    }

    pub async fn refresh(&mut self, refresh_token: &str) -> Result<TokenPair> {
        let pair: TokenPair = self
            .post(
                "/v1/auth/refresh",
                &json!({ "refresh_token": refresh_token }),
            )
            .await?;
        self.token = Some(pair.access_token.clone());
        Ok(pair)
    }

    pub async fn stats(&self) -> Result<EngineStats> {
        self.get("/v1/stats").await
    }

    pub fn db(&self, name: impl Into<String>) -> Database {
        Database {
            client: self.clone(),
            name: name.into(),
        }
    }

    pub fn cache(&self) -> Cache {
        Cache {
            client: self.clone(),
        }
    }

    pub fn blobs(&self) -> BlobStore {
        BlobStore {
            client: self.clone(),
        }
    }

    pub fn backups(&self) -> Backups {
        Backups {
            client: self.clone(),
        }
    }

    pub async fn list_databases(&self) -> Result<Vec<String>> {
        #[derive(Deserialize)]
        struct Response {
            databases: Vec<String>,
        }
        Ok(self.get::<Response>("/v1/databases").await?.databases)
    }

    pub async fn create_database(&self, name: &str) -> Result<()> {
        self.post_empty("/v1/databases", &json!({ "name": name }))
            .await
    }

    pub async fn delete_database(&self, name: &str) -> Result<()> {
        self.delete_empty(&format!("/v1/databases/{}", enc(name)))
            .await
    }

    pub async fn import_postgres(
        &self,
        request: &PostgresImportRequest,
    ) -> Result<PostgresImportResult> {
        self.post("/v1/import/postgres", request).await
    }

    /// Pulls all collection schemas from the server.
    pub async fn pull_schema(&self) -> Result<SchemaProject> {
        let mut models = Vec::new();
        for database in self.list_databases().await? {
            if database == "__void" {
                continue;
            }
            let db = self.db(&database);
            for collection in db.list_collections().await? {
                let mut schema = db.collection(&collection).schema().await?;
                schema.database = Some(database.clone());
                schema.collection = Some(collection.clone());
                let model = schema
                    .model
                    .clone()
                    .unwrap_or_else(|| default_model_name(&database, &collection));
                schema.model = Some(model.clone());
                models.push(SchemaModel {
                    database: database.clone(),
                    collection,
                    model,
                    schema,
                });
            }
        }
        models.sort_by(|left, right| {
            (left.database.as_str(), left.collection.as_str())
                .cmp(&(right.database.as_str(), right.collection.as_str()))
        });
        Ok(SchemaProject { models })
    }

    /// Applies schemas from a snapshot. Only listed databases/collections are touched.
    pub async fn push_schema(&self, project: &SchemaProject) -> Result<SchemaPlan> {
        let plan = self.plan_schema(project).await?;
        for op in &plan.operations {
            match op.kind {
                SchemaOperationKind::CreateDatabase => self.create_database(&op.database).await?,
                SchemaOperationKind::CreateCollection => {
                    self.db(&op.database)
                        .create_collection(op.collection.as_deref().unwrap_or(""))
                        .await?
                }
                SchemaOperationKind::SetSchema => {
                    let schema = op.schema.as_ref().ok_or_else(|| {
                        VoidError::Config("set_schema operation missing schema".to_string())
                    })?;
                    self.db(&op.database)
                        .collection(op.collection.as_deref().unwrap_or(""))
                        .set_schema(schema)
                        .await?;
                }
            }
        }
        Ok(plan)
    }

    /// Builds a non-destructive schema plan. Missing databases not in `project` are ignored.
    pub async fn plan_schema(&self, project: &SchemaProject) -> Result<SchemaPlan> {
        let live = self.pull_schema().await?;
        Ok(plan_schema_diff(&live, project))
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        self.request_json(Method::GET, path, Option::<&()>::None)
            .await
    }

    async fn post<B: Serialize + ?Sized, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T> {
        self.request_json(Method::POST, path, Some(body)).await
    }

    async fn put<B: Serialize + ?Sized, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T> {
        self.request_json(Method::PUT, path, Some(body)).await
    }

    async fn patch<B: Serialize + ?Sized, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T> {
        self.request_json(Method::PATCH, path, Some(body)).await
    }

    async fn post_empty<B: Serialize + ?Sized>(&self, path: &str, body: &B) -> Result<()> {
        self.request_empty(Method::POST, path, Some(body)).await
    }

    async fn put_empty<B: Serialize + ?Sized>(&self, path: &str, body: &B) -> Result<()> {
        self.request_empty(Method::PUT, path, Some(body)).await
    }

    async fn delete_empty(&self, path: &str) -> Result<()> {
        self.request_empty(Method::DELETE, path, Option::<&()>::None)
            .await
    }

    async fn request_json<B: Serialize + ?Sized, T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
    ) -> Result<T> {
        let res = self.send(method, path, body).await?;
        Ok(res.json::<T>().await?)
    }

    async fn request_empty<B: Serialize + ?Sized>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
    ) -> Result<()> {
        self.send(method, path, body).await?;
        Ok(())
    }

    async fn send<B: Serialize + ?Sized>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
    ) -> Result<reqwest::Response> {
        let url = format!("{}{}", self.base_url, path);
        let mut req = self.http.request(method, url);
        if let Some(token) = &self.token {
            req = req.bearer_auth(token);
        }
        if let Some(body) = body {
            req = req.json(body);
        }
        let res = req.send().await?;
        handle_response(res).await
    }
}

/// Schema operation type produced by `plan_schema`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SchemaOperationKind {
    CreateDatabase,
    CreateCollection,
    SetSchema,
}

/// One schema plan operation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SchemaOperation {
    pub kind: SchemaOperationKind,
    pub database: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collection: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schema: Option<CollectionSchema>,
    pub summary: String,
}

/// Schema diff plan.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SchemaPlan {
    pub operations: Vec<SchemaOperation>,
}

/// Generates Rust structs from a schema snapshot.
pub fn generate_rust_types(project: &SchemaProject, module_name: &str) -> String {
    let mut out = String::new();
    out.push_str("// @generated by vdb-rust. Do not edit manually.\n");
    out.push_str("use serde::{Deserialize, Serialize};\nuse serde_json::Value;\n\n");
    out.push_str("#[derive(Debug, Clone, Serialize, Deserialize)]\n");
    out.push_str("pub struct VoidDbBlobRef {\n");
    out.push_str("    #[serde(rename = \"_blob_bucket\")]\n    pub bucket: String,\n");
    out.push_str("    #[serde(rename = \"_blob_key\")]\n    pub key: String,\n");
    out.push_str("    #[serde(rename = \"_blob_url\", default)]\n    pub url: Option<String>,\n");
    out.push_str("}\n\n");

    for model in &project.models {
        let name = sanitize_type_name(&model.model);
        out.push_str("#[derive(Debug, Clone, Serialize, Deserialize)]\n");
        out.push_str(&format!("pub struct {name} {{\n"));
        if !model
            .schema
            .fields
            .iter()
            .any(|field| storage_name(field) == "_id")
        {
            out.push_str("    #[serde(rename = \"_id\")]\n    pub id: String,\n");
        }
        for field in &model.schema.fields {
            let rust_name = sanitize_field_name(&field.name);
            let storage = storage_name(field);
            let rust_type = rust_type_for(field);
            if storage != field.name {
                out.push_str(&format!("    #[serde(rename = \"{}\")]\n", storage));
            }
            out.push_str(&format!("    pub {rust_name}: {rust_type},\n"));
        }
        out.push_str("}\n\n");
    }

    out.push_str(&format!(
        "pub const VOIDDB_MODULE: &str = {:?};\n",
        module_name
    ));
    out
}

fn plan_schema_diff(live: &SchemaProject, desired: &SchemaProject) -> SchemaPlan {
    use std::collections::{BTreeMap, BTreeSet};

    let live_dbs = live
        .models
        .iter()
        .map(|model| model.database.clone())
        .collect::<BTreeSet<_>>();
    let live_models = live
        .models
        .iter()
        .map(|model| ((model.database.clone(), model.collection.clone()), model))
        .collect::<BTreeMap<_, _>>();

    let mut created_dbs = BTreeSet::new();
    let mut operations = Vec::new();
    let mut desired_models = desired.models.clone();
    desired_models.sort_by(|left, right| {
        (left.database.as_str(), left.collection.as_str())
            .cmp(&(right.database.as_str(), right.collection.as_str()))
    });

    for model in desired_models {
        if !live_dbs.contains(&model.database) && created_dbs.insert(model.database.clone()) {
            operations.push(SchemaOperation {
                kind: SchemaOperationKind::CreateDatabase,
                database: model.database.clone(),
                collection: None,
                schema: None,
                summary: format!("create database {}", model.database),
            });
        }

        let key = (model.database.clone(), model.collection.clone());
        match live_models.get(&key) {
            None => {
                operations.push(SchemaOperation {
                    kind: SchemaOperationKind::CreateCollection,
                    database: model.database.clone(),
                    collection: Some(model.collection.clone()),
                    schema: None,
                    summary: format!("create collection {}/{}", model.database, model.collection),
                });
                operations.push(SchemaOperation {
                    kind: SchemaOperationKind::SetSchema,
                    database: model.database.clone(),
                    collection: Some(model.collection.clone()),
                    schema: Some(model.schema.clone()),
                    summary: format!("set schema {}/{}", model.database, model.collection),
                });
            }
            Some(existing)
                if canonical_schema(&existing.schema) != canonical_schema(&model.schema) =>
            {
                operations.push(SchemaOperation {
                    kind: SchemaOperationKind::SetSchema,
                    database: model.database.clone(),
                    collection: Some(model.collection.clone()),
                    schema: Some(model.schema.clone()),
                    summary: format!("update schema {}/{}", model.database, model.collection),
                });
            }
            Some(_) => {}
        }
    }

    SchemaPlan { operations }
}

/// A database handle.
#[derive(Debug, Clone)]
pub struct Database {
    client: VoidClient,
    name: String,
}

impl Database {
    pub fn collection(&self, name: impl Into<String>) -> Collection {
        Collection {
            client: self.client.clone(),
            db: self.name.clone(),
            name: name.into(),
        }
    }

    pub async fn list_collections(&self) -> Result<Vec<String>> {
        #[derive(Deserialize)]
        struct Response {
            collections: Vec<String>,
        }
        Ok(self
            .client
            .get::<Response>(&format!("/v1/databases/{}/collections", enc(&self.name)))
            .await?
            .collections)
    }

    pub async fn create_collection(&self, name: &str) -> Result<()> {
        self.client
            .post_empty(
                &format!("/v1/databases/{}/collections", enc(&self.name)),
                &json!({ "name": name }),
            )
            .await
    }

    pub async fn delete_collection(&self, name: &str) -> Result<()> {
        self.client
            .delete_empty(&format!(
                "/v1/databases/{}/collections/{}",
                enc(&self.name),
                enc(name)
            ))
            .await
    }
}

/// A collection handle.
#[derive(Debug, Clone)]
pub struct Collection {
    client: VoidClient,
    db: String,
    name: String,
}

impl Collection {
    fn path(&self, suffix: impl AsRef<str>) -> String {
        let suffix = suffix.as_ref();
        let base = format!("/v1/databases/{}/{}", enc(&self.db), enc(&self.name));
        if suffix.is_empty() {
            base
        } else {
            format!("{}/{}", base, suffix)
        }
    }

    pub async fn insert<T: Serialize + ?Sized>(&self, doc: &T) -> Result<String> {
        #[derive(Deserialize)]
        struct Response {
            #[serde(rename = "_id")]
            id: String,
        }
        Ok(self
            .client
            .post::<T, Response>(&self.path(""), doc)
            .await?
            .id)
    }

    pub async fn get<T: DeserializeOwned>(&self, id: &str) -> Result<T> {
        self.client.get(&self.path(enc(id))).await
    }

    pub async fn find_by_id<T: DeserializeOwned>(&self, id: &str) -> Result<T> {
        self.get(id).await
    }

    pub async fn find<T: DeserializeOwned>(&self, query: Option<&QuerySpec>) -> Result<Vec<T>> {
        Ok(self.find_with_count(query).await?.results)
    }

    pub async fn query<T: DeserializeOwned>(&self, query: Option<&QuerySpec>) -> Result<Vec<T>> {
        self.find(query).await
    }

    pub async fn find_with_count<T: DeserializeOwned>(
        &self,
        query: Option<&QuerySpec>,
    ) -> Result<QueryResult<T>> {
        let spec = query.cloned().unwrap_or_default();
        self.client.post(&self.path("query"), &spec).await
    }

    pub async fn count(&self) -> Result<i64> {
        #[derive(Deserialize)]
        struct Response {
            count: i64,
        }
        Ok(self
            .client
            .get::<Response>(&self.path("count"))
            .await?
            .count)
    }

    pub async fn replace<T: Serialize + ?Sized>(&self, id: &str, doc: &T) -> Result<()> {
        self.client.put_empty(&self.path(enc(id)), doc).await
    }

    pub async fn patch<T: Serialize + ?Sized, R: DeserializeOwned>(
        &self,
        id: &str,
        patch: &T,
    ) -> Result<R> {
        self.client.patch(&self.path(enc(id)), patch).await
    }

    pub async fn delete(&self, id: &str) -> Result<()> {
        self.client.delete_empty(&self.path(enc(id))).await
    }

    pub async fn schema(&self) -> Result<CollectionSchema> {
        self.client.get(&self.path("schema")).await
    }

    pub async fn set_schema(&self, schema: &CollectionSchema) -> Result<CollectionSchema> {
        self.client.put(&self.path("schema"), schema).await
    }

    pub async fn upload_file(
        &self,
        id: &str,
        field: &str,
        bytes: impl Into<Bytes>,
        opts: UploadFileOptions,
    ) -> Result<BlobRef> {
        #[derive(Deserialize)]
        struct Response {
            blob: BlobRef,
        }

        let mut path = self.path(format!("files/{}", enc(field)));
        path = format!("{}/{}", trim_end_slash(&path), enc(id));
        // Server route is /{id}/files/{field}; rebuild for readability.
        path = format!(
            "/v1/databases/{}/{}/{}/files/{}",
            enc(&self.db),
            enc(&self.name),
            enc(id),
            enc(field)
        );

        let mut req = self
            .client
            .http
            .post(format!("{}{}", self.client.base_url, path));
        if let Some(token) = &self.client.token {
            req = req.bearer_auth(token);
        }

        let filename = opts.filename.unwrap_or_else(|| "file".to_string());
        let content_type = opts
            .content_type
            .unwrap_or_else(|| "application/octet-stream".to_string());
        let part = multipart::Part::bytes(bytes.into().to_vec())
            .file_name(filename.clone())
            .mime_str(&content_type)
            .map_err(|err| VoidError::Config(format!("invalid content type: {err}")))?;
        let form = multipart::Form::new().part("file", part);
        req = req.multipart(form);

        let mut query = Vec::new();
        if let Some(bucket) = opts.bucket {
            query.push(("bucket", bucket));
        }
        if let Some(key) = opts.key {
            query.push(("key", key));
        }
        if !query.is_empty() {
            req = req.query(&query);
        }

        let res = handle_response(req.send().await?).await?;
        Ok(res.json::<Response>().await?.blob)
    }

    pub async fn delete_file(&self, id: &str, field: &str) -> Result<()> {
        self.client
            .delete_empty(&format!(
                "/v1/databases/{}/{}/{}/files/{}",
                enc(&self.db),
                enc(&self.name),
                enc(id),
                enc(field)
            ))
            .await
    }

    pub fn blob_url(&self, blob: &BlobRef) -> String {
        blob.url.clone().unwrap_or_else(|| {
            format!(
                "{}/s3/{}/{}",
                self.client.base_url,
                enc(&blob.bucket),
                blob.key.split('/').map(enc).collect::<Vec<_>>().join("/")
            )
        })
    }
}

/// Cache API handle.
#[derive(Debug, Clone)]
pub struct Cache {
    client: VoidClient,
}

impl Cache {
    pub async fn get_raw(&self, key: &str) -> Result<Option<String>> {
        #[derive(Deserialize)]
        struct Response {
            value: String,
        }
        match self
            .client
            .get::<Response>(&format!("/v1/cache/{}", enc(key)))
            .await
        {
            Ok(res) => Ok(Some(res.value)),
            Err(VoidError::NotFound) => Ok(None),
            Err(err) => Err(err),
        }
    }

    pub async fn get_json<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let Some(raw) = self.get_raw(key).await? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_str(&raw)?))
    }

    pub async fn set<T: Serialize + ?Sized>(
        &self,
        key: &str,
        value: &T,
        ttl_seconds: Option<u64>,
    ) -> Result<()> {
        let payload = json!({
            "value": serde_json::to_string(value)?,
            "ttl": ttl_seconds,
        });
        self.client
            .post_empty(&format!("/v1/cache/{}", enc(key)), &payload)
            .await
    }

    pub async fn set_raw(&self, key: &str, value: &str, ttl_seconds: Option<u64>) -> Result<()> {
        let payload = json!({ "value": value, "ttl": ttl_seconds });
        self.client
            .post_empty(&format!("/v1/cache/{}", enc(key)), &payload)
            .await
    }

    pub async fn delete(&self, key: &str) -> Result<()> {
        self.client
            .delete_empty(&format!("/v1/cache/{}", enc(key)))
            .await
    }
}

/// S3-style blob storage handle.
#[derive(Debug, Clone)]
pub struct BlobStore {
    client: VoidClient,
}

impl BlobStore {
    pub async fn list_buckets(&self) -> Result<Vec<String>> {
        let text = self.raw(Method::GET, "/s3/", None, None).await?;
        Ok(parse_s3_names(&text, "Name"))
    }

    pub async fn create_bucket(&self, bucket: &str) -> Result<()> {
        self.raw(Method::PUT, &format!("/s3/{}", enc(bucket)), None, None)
            .await?;
        Ok(())
    }

    pub async fn delete_bucket(&self, bucket: &str) -> Result<()> {
        self.raw(Method::DELETE, &format!("/s3/{}", enc(bucket)), None, None)
            .await?;
        Ok(())
    }

    pub async fn list_objects(&self, bucket: &str) -> Result<Vec<String>> {
        let text = self
            .raw(Method::GET, &format!("/s3/{}", enc(bucket)), None, None)
            .await?;
        Ok(parse_s3_names(&text, "Key"))
    }

    pub async fn put_object(
        &self,
        bucket: &str,
        key: &str,
        bytes: impl Into<Bytes>,
        content_type: Option<&str>,
    ) -> Result<()> {
        self.raw(
            Method::PUT,
            &format!("/s3/{}/{}", enc(bucket), encode_key(key)),
            Some(bytes.into()),
            content_type,
        )
        .await?;
        Ok(())
    }

    pub async fn get_object(&self, bucket: &str, key: &str) -> Result<Bytes> {
        let path = format!("/s3/{}/{}", enc(bucket), encode_key(key));
        let mut req = self
            .client
            .http
            .get(format!("{}{}", self.client.base_url, path));
        if let Some(token) = &self.client.token {
            req = req.bearer_auth(token);
        }
        let res = handle_response(req.send().await?).await?;
        Ok(res.bytes().await?)
    }

    pub async fn delete_object(&self, bucket: &str, key: &str) -> Result<()> {
        self.raw(
            Method::DELETE,
            &format!("/s3/{}/{}", enc(bucket), encode_key(key)),
            None,
            None,
        )
        .await?;
        Ok(())
    }

    /// Builds the public URL for a raw S3-style object.
    pub fn object_url(&self, bucket: &str, key: &str) -> String {
        format!(
            "{}/s3/{}/{}",
            self.client.base_url,
            enc(bucket),
            encode_key(key)
        )
    }

    async fn raw(
        &self,
        method: Method,
        path: &str,
        body: Option<Bytes>,
        content_type: Option<&str>,
    ) -> Result<String> {
        let mut req = self
            .client
            .http
            .request(method, format!("{}{}", self.client.base_url, path));
        if let Some(token) = &self.client.token {
            req = req.bearer_auth(token);
        }
        if let Some(content_type) = content_type {
            req = req.header(reqwest::header::CONTENT_TYPE, content_type);
        }
        if let Some(body) = body {
            req = req.body(body);
        }
        let res = handle_response(req.send().await?).await?;
        Ok(res.text().await?)
    }
}

/// Backup API handle.
#[derive(Debug, Clone)]
pub struct Backups {
    client: VoidClient,
}

impl Backups {
    pub async fn create(&self) -> Result<Vec<u8>> {
        let mut req = self
            .client
            .http
            .post(format!("{}/v1/backup", self.client.base_url));
        if let Some(token) = &self.client.token {
            req = req.bearer_auth(token);
        }
        let res = handle_response(req.send().await?).await?;
        Ok(res.bytes().await?.to_vec())
    }

    pub async fn restore(&self, backup: impl Into<Bytes>) -> Result<()> {
        let mut req = self
            .client
            .http
            .post(format!("{}/v1/backup/restore", self.client.base_url))
            .body(backup.into());
        if let Some(token) = &self.client.token {
            req = req.bearer_auth(token);
        }
        handle_response(req.send().await?).await?;
        Ok(())
    }

    pub async fn list_files(&self) -> Result<Vec<BackupFileInfo>> {
        #[derive(Deserialize)]
        struct Response {
            backups: Vec<BackupFileInfo>,
        }
        Ok(self.client.get::<Response>("/v1/backups").await?.backups)
    }

    pub async fn create_file(&self) -> Result<BackupFileInfo> {
        self.client.post("/v1/backups", &json!({})).await
    }

    pub async fn download_file(&self, name: &str) -> Result<Bytes> {
        let mut req =
            self.client
                .http
                .get(format!("{}/v1/backups/{}", self.client.base_url, enc(name)));
        if let Some(token) = &self.client.token {
            req = req.bearer_auth(token);
        }
        let res = handle_response(req.send().await?).await?;
        Ok(res.bytes().await?)
    }

    pub async fn delete_file(&self, name: &str) -> Result<()> {
        self.client
            .delete_empty(&format!("/v1/backups/{}", enc(name)))
            .await
    }

    pub async fn settings(&self) -> Result<BackupSettings> {
        self.client.get("/v1/settings/backup").await
    }

    pub async fn update_settings(&self, settings: &BackupSettings) -> Result<BackupSettings> {
        self.client.put("/v1/settings/backup", settings).await
    }
}

async fn handle_response(res: reqwest::Response) -> Result<reqwest::Response> {
    let status = res.status();
    if status.is_success() {
        return Ok(res);
    }
    if status == StatusCode::NOT_FOUND {
        return Err(VoidError::NotFound);
    }
    let message = res.text().await.unwrap_or_else(|_| status.to_string());
    Err(VoidError::Api { status, message })
}

fn first_env(names: &[&str]) -> Option<String> {
    names
        .iter()
        .find_map(|name| env::var(name).ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn enc(value: impl AsRef<str>) -> String {
    urlencoding::encode(value.as_ref()).into_owned()
}

fn encode_key(key: &str) -> String {
    key.split('/').map(enc).collect::<Vec<_>>().join("/")
}

fn trim_end_slash(value: &str) -> &str {
    value.trim_end_matches('/')
}

fn parse_s3_names(xml: &str, tag: &str) -> Vec<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find(&open) {
        rest = &rest[start + open.len()..];
        let Some(end) = rest.find(&close) else {
            break;
        };
        out.push(rest[..end].to_string());
        rest = &rest[end + close.len()..];
    }
    out
}

fn default_model_name(database: &str, collection: &str) -> String {
    let base = to_pascal(collection);
    if database.is_empty() || database == "default" {
        base
    } else {
        format!("{}{}", to_pascal(database), base)
    }
}

fn to_pascal(value: &str) -> String {
    let mut out = String::new();
    let mut uppercase_next = true;
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            if uppercase_next {
                out.push(ch.to_ascii_uppercase());
                uppercase_next = false;
            } else {
                out.push(ch);
            }
        } else {
            uppercase_next = true;
        }
    }
    if out.is_empty() {
        "Model".to_string()
    } else {
        out
    }
}

fn sanitize_type_name(value: &str) -> String {
    let name = to_pascal(value);
    if name.chars().next().is_some_and(|ch| ch.is_ascii_digit()) {
        format!("Model{name}")
    } else {
        name
    }
}

fn sanitize_field_name(value: &str) -> String {
    let mut out = String::new();
    for (index, ch) in value.chars().enumerate() {
        if ch == '_' || ch.is_ascii_alphanumeric() {
            if index == 0 && ch.is_ascii_digit() {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push('_');
        }
    }
    if out.is_empty() || is_rust_keyword(&out) {
        format!("field_{out}")
    } else if out == "_id" {
        "id".to_string()
    } else {
        out
    }
}

fn is_rust_keyword(value: &str) -> bool {
    matches!(
        value,
        "as" | "break"
            | "const"
            | "continue"
            | "crate"
            | "else"
            | "enum"
            | "extern"
            | "false"
            | "fn"
            | "for"
            | "if"
            | "impl"
            | "in"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "pub"
            | "ref"
            | "return"
            | "self"
            | "Self"
            | "static"
            | "struct"
            | "super"
            | "trait"
            | "true"
            | "type"
            | "unsafe"
            | "use"
            | "where"
            | "while"
    )
}

fn storage_name(field: &SchemaField) -> String {
    field
        .mapped_name
        .clone()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| field.name.clone())
}

fn rust_type_for(field: &SchemaField) -> String {
    let base = match field.field_type {
        SchemaFieldType::String | SchemaFieldType::Datetime | SchemaFieldType::Relation => "String",
        SchemaFieldType::Number => "f64",
        SchemaFieldType::Boolean => "bool",
        SchemaFieldType::Array => "Vec<Value>",
        SchemaFieldType::Object => "Value",
        SchemaFieldType::Blob => "VoidDbBlobRef",
    };
    let typed = if field.list {
        format!("Vec<{base}>")
    } else {
        base.to_string()
    };
    if field.required {
        typed
    } else {
        format!("Option<{typed}>")
    }
}

fn canonical_schema(schema: &CollectionSchema) -> String {
    let mut normalized = schema.clone();
    normalized.fields.sort_by_key(storage_name);
    normalized.indexes.sort_by(|left, right| {
        (left.fields.join(","), left.name.clone())
            .cmp(&(right.fields.join(","), right.name.clone()))
    });
    for field in &mut normalized.fields {
        if field.is_id && field.mapped_name.is_none() && field.name != "_id" {
            field.mapped_name = Some("_id".to_string());
        }
        field.prisma_type = None;
    }

    let mut value = serde_json::to_value(normalized).unwrap_or(Value::Null);
    clean_canonical_json(&mut value);
    serde_json::to_string(&value).unwrap_or_default()
}

fn clean_canonical_json(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for value in map.values_mut() {
                clean_canonical_json(value);
            }
            map.retain(|key, value| {
                key != "prisma_type"
                    && !value.is_null()
                    && value != &Value::Bool(false)
                    && value.as_array().is_none_or(|items| !items.is_empty())
                    && value.as_object().is_none_or(|items| !items.is_empty())
            });
        }
        Value::Array(items) => {
            for value in items {
                clean_canonical_json(value);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_builder_combines_where_with_and() {
        let query = QuerySpec::new()
            .r#where("active", FilterOp::Eq, true)
            .unwrap()
            .r#where("age", FilterOp::Gte, 18)
            .unwrap()
            .order_by("createdAt", SortDir::Desc)
            .limit(25);

        let value = query.json().unwrap();
        assert_eq!(value["order_by"][0]["field"], "createdAt");
        assert_eq!(value["limit"], 25);
        assert_eq!(value["where"]["AND"][0]["field"], "active");
    }

    #[test]
    fn parses_basic_s3_xml_names() {
        let xml = "<ListAllMyBucketsResult><Buckets><Bucket><Name>media</Name></Bucket></Buckets></ListAllMyBucketsResult>";
        assert_eq!(parse_s3_names(xml, "Name"), vec!["media"]);
    }

    #[test]
    fn encodes_object_keys_segment_by_segment() {
        assert_eq!(encode_key("folder/a b.txt"), "folder/a%20b.txt");
    }
}
