use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use serde_json::Value;
use uuid::Uuid;

use crate::{error::AppError, models::{ImportJob, JobStatus, MigrationEntry}};

pub struct Client {
    http: reqwest::Client,
    base_url: String,
    service_key: String,
}

impl Client {
    pub fn from_env() -> Self {
        let base_url = std::env::var("SUPABASE_URL").expect("SUPABASE_URL must be set");
        let service_key = std::env::var("SUPABASE_SERVICE_KEY").expect("SUPABASE_SERVICE_KEY must be set");
        Self { http: reqwest::Client::new(), base_url, service_key }
    }

    fn headers(&self) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(AUTHORIZATION, HeaderValue::from_str(&format!("Bearer {}", self.service_key)).unwrap());
        h.insert("apikey", HeaderValue::from_str(&self.service_key).unwrap());
        h.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        h.insert("Prefer", HeaderValue::from_static("return=representation"));
        h
    }

    /// Headers for reading from the monkey_vault schema via PostgREST.
    fn vault_read_headers(&self) -> HeaderMap {
        let mut h = self.headers();
        h.insert("Accept-Profile", HeaderValue::from_static("monkey_vault"));
        h
    }

    // -----------------------------------------------------------------------
    // import_jobs table
    // -----------------------------------------------------------------------

    pub async fn create_import_job(&self, job: &ImportJob) -> Result<(), AppError> {
        let url = format!("{}/rest/v1/import_jobs", self.base_url);
        let body = serde_json::to_value(job).map_err(|e| AppError::Internal(e.to_string()))?;

        let res = self.http.post(&url)
            .headers(self.headers())
            .json(&body)
            .send()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        if !res.status().is_success() {
            let text = res.text().await.unwrap_or_default();
            return Err(AppError::Supabase(text));
        }
        Ok(())
    }

    pub async fn get_import_job(&self, job_id: Uuid) -> Result<ImportJob, AppError> {
        let url = format!("{}/rest/v1/import_jobs?id=eq.{}&limit=1", self.base_url, job_id);

        let res = self.http.get(&url)
            .headers(self.headers())
            .send()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        if res.status().as_u16() == 406 {
            return Err(AppError::NotFound);
        }

        let mut rows: Vec<ImportJob> = res.json()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        rows.pop().ok_or(AppError::NotFound)
    }

    pub async fn update_job_status(
        &self,
        job_id: Uuid,
        status: &JobStatus,
        processed: i32,
        total_rows: Option<i32>,
        error_msg: Option<&str>,
    ) -> Result<(), AppError> {
        let url = format!("{}/rest/v1/import_jobs?id=eq.{}", self.base_url, job_id);
        let mut patch = serde_json::json!({
            "status": status.to_string(),
            "processed": processed,
            "updated_at": chrono::Utc::now(),
        });
        if let Some(t) = total_rows { patch["total_rows"] = serde_json::json!(t); }
        if let Some(msg) = error_msg { patch["error_msg"] = serde_json::json!(msg); }

        let res = self.http.patch(&url)
            .headers(self.headers())
            .json(&patch)
            .send()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        if !res.status().is_success() {
            let text = res.text().await.unwrap_or_default();
            return Err(AppError::Supabase(text));
        }
        Ok(())
    }

    pub async fn save_migration_log(&self, job_id: Uuid, log: &[MigrationEntry]) -> Result<(), AppError> {
        let url = format!("{}/rest/v1/import_jobs?id=eq.{}", self.base_url, job_id);
        let patch = serde_json::json!({
            "migration_log": log,
            "updated_at": chrono::Utc::now(),
        });

        let res = self.http.patch(&url)
            .headers(self.headers())
            .json(&patch)
            .send()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        if !res.status().is_success() {
            let text = res.text().await.unwrap_or_default();
            return Err(AppError::Supabase(text));
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // collections table
    // -----------------------------------------------------------------------

    /// Upsert one collection row. Accepts a pre-built JSON body so the caller
    /// controls which fields are set. Returns the record id and its previous
    /// state (None for inserts).
    pub async fn upsert_collection(&self, body: serde_json::Value) -> Result<(Uuid, Option<Value>), AppError> {
        let row_id = body["id"].as_str().and_then(|s| Uuid::parse_str(s).ok());

        let previous = if let Some(id) = row_id {
            self.fetch_collection(id).await?
        } else {
            None
        };

        let url = format!("{}/rest/v1/collections", self.base_url);
        let mut headers = self.headers();
        headers.insert("Prefer", HeaderValue::from_static("return=representation,resolution=merge-duplicates"));

        let res = self.http.post(&url)
            .headers(headers)
            .json(&body)
            .send()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        if !res.status().is_success() {
            let text = res.text().await.unwrap_or_default();
            return Err(AppError::Supabase(text));
        }

        let mut rows: Vec<Value> = res.json()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        let record = rows.pop().ok_or_else(|| AppError::Supabase("no record returned".into()))?;
        let id = record["id"].as_str()
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| AppError::Supabase("missing id in response".into()))?;

        Ok((id, previous))
    }

    async fn fetch_collection(&self, id: Uuid) -> Result<Option<Value>, AppError> {
        let url = format!("{}/rest/v1/collections?id=eq.{}&limit=1", self.base_url, id);
        let res = self.http.get(&url)
            .headers(self.headers())
            .send()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        let mut rows: Vec<Value> = res.json()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        Ok(rows.pop())
    }

    // -----------------------------------------------------------------------
    // Entity tables (studios, performers, tags, series)
    // -----------------------------------------------------------------------

    /// Returns the UUID of the entity matching `name` (case-insensitive) in
    /// `table`, creating a new row if none exists.
    pub async fn find_or_create_entity(
        &self,
        table: &str,
        name: &str,
        space_id: Uuid,
    ) -> Result<Uuid, AppError> {
        // Try exact case-insensitive lookup first.
        let res = self.http
            .get(format!("{}/rest/v1/{}", self.base_url, table))
            .headers(self.headers())
            .query(&[
                ("name", format!("ilike.{}", name)),
                ("space_id", format!("eq.{}", space_id)),
                ("limit", "1".into()),
            ])
            .send()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        let mut rows: Vec<Value> = res.json()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        if let Some(row) = rows.pop() {
            return row["id"].as_str()
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| AppError::Supabase(format!("{table} entity has no id")));
        }

        // Not found — create it.
        let body = serde_json::json!({
            "name": name,
            "space_id": space_id,
            "created_at": chrono::Utc::now(),
        });

        let res = self.http
            .post(format!("{}/rest/v1/{}", self.base_url, table))
            .headers(self.headers())
            .json(&body)
            .send()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        if !res.status().is_success() {
            let text = res.text().await.unwrap_or_default();
            return Err(AppError::Supabase(text));
        }

        let mut rows: Vec<Value> = res.json()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        let row = rows.pop()
            .ok_or_else(|| AppError::Supabase(format!("no {table} row returned after create")))?;

        row["id"].as_str()
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| AppError::Supabase(format!("{table} response has no id")))
    }

    // -----------------------------------------------------------------------
    // Export
    // -----------------------------------------------------------------------

    pub async fn fetch_collections_for_export(&self, space_id: Uuid) -> Result<Vec<Value>, AppError> {
        let url = format!("{}/rest/v1/collections?space_id=eq.{}", self.base_url, space_id);
        let res = self.http.get(&url)
            .headers(self.headers())
            .send()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        let rows: Vec<Value> = res.json()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        Ok(rows)
    }

    // -----------------------------------------------------------------------
    // monkey_vault schema queries
    // -----------------------------------------------------------------------

    /// Fetch a file record from monkey_vault.storage_files by UUID.
    pub async fn get_vault_file(&self, file_id: Uuid) -> Result<Value, AppError> {
        let url = format!("{}/rest/v1/storage_files?id=eq.{}&limit=1", self.base_url, file_id);

        let res = self.http.get(&url)
            .headers(self.vault_read_headers())
            .send()
            .await
            .map_err(|e| AppError::Vault(e.to_string()))?;

        let mut rows: Vec<Value> = res.json()
            .await
            .map_err(|e| AppError::Vault(e.to_string()))?;

        rows.pop().ok_or_else(|| AppError::Vault(format!("vault file {file_id} not found")))
    }

    /// Fetch a bucket record from monkey_vault.storage_buckets by slug.
    pub async fn get_vault_bucket(&self, slug: &str) -> Result<Value, AppError> {
        let res = self.http
            .get(format!("{}/rest/v1/storage_buckets", self.base_url))
            .headers(self.vault_read_headers())
            .query(&[("slug", format!("eq.{}", slug)), ("limit", "1".into())])
            .send()
            .await
            .map_err(|e| AppError::Vault(e.to_string()))?;

        let mut rows: Vec<Value> = res.json()
            .await
            .map_err(|e| AppError::Vault(e.to_string()))?;

        rows.pop().ok_or_else(|| AppError::Vault(format!("vault bucket '{slug}' not found")))
    }

    /// Fetch the processor row from public.processor by slug.
    pub async fn get_processor_by_slug(&self, slug: &str) -> Result<Value, AppError> {
        let res = self.http
            .get(format!("{}/rest/v1/processor", self.base_url))
            .headers(self.headers())
            .query(&[("slug", format!("eq.{}", slug)), ("limit", "1".into())])
            .send()
            .await
            .map_err(|e| AppError::Vault(e.to_string()))?;

        let mut rows: Vec<Value> = res.json()
            .await
            .map_err(|e| AppError::Vault(e.to_string()))?;

        rows.pop().ok_or_else(|| AppError::Vault(format!("processor '{slug}' not found")))
    }

    /// Fetch a mount record from monkey_vault.storage_processor_mounts.
    pub async fn get_vault_mount(&self, processor_id: i64, mount_type: &str) -> Result<Value, AppError> {
        let res = self.http
            .get(format!("{}/rest/v1/storage_processor_mounts", self.base_url))
            .headers(self.vault_read_headers())
            .query(&[
                ("processor_id", format!("eq.{}", processor_id)),
                ("mount_type", format!("eq.{}", mount_type)),
                ("is_active", "eq.true".into()),
                ("limit", "1".into()),
            ])
            .send()
            .await
            .map_err(|e| AppError::Vault(e.to_string()))?;

        let mut rows: Vec<Value> = res.json()
            .await
            .map_err(|e| AppError::Vault(e.to_string()))?;

        rows.pop().ok_or_else(|| AppError::Vault(
            format!("vault mount '{mount_type}' not found for processor {processor_id}")
        ))
    }
}
