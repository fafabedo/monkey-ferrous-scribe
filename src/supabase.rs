use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use serde_json::Value;
use uuid::Uuid;

use crate::{error::AppError, models::{ImportJob, JobStatus, MigrationEntry}};

pub struct Client {
    http: reqwest::Client,
    base_url: String,
    /// Supabase service-role key (bypasses RLS for internal writes).
    service_key: String,
}

impl Client {
    pub fn from_env() -> Self {
        let base_url = std::env::var("SUPABASE_URL").expect("SUPABASE_URL must be set");
        let service_key = std::env::var("SUPABASE_SERVICE_KEY").expect("SUPABASE_SERVICE_KEY must be set");
        Self {
            http: reqwest::Client::new(),
            base_url,
            service_key,
        }
    }

    fn headers(&self) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(AUTHORIZATION, HeaderValue::from_str(&format!("Bearer {}", self.service_key)).unwrap());
        h.insert("apikey", HeaderValue::from_str(&self.service_key).unwrap());
        h.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        h.insert("Prefer", HeaderValue::from_static("return=representation"));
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
        if let Some(t) = total_rows {
            patch["total_rows"] = serde_json::json!(t);
        }
        if let Some(msg) = error_msg {
            patch["error_msg"] = serde_json::json!(msg);
        }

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

    pub async fn save_migration_log(
        &self,
        job_id: Uuid,
        log: &[MigrationEntry],
    ) -> Result<(), AppError> {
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
    // collections table (upsert)
    // -----------------------------------------------------------------------

    /// Upsert one collection row. Returns the record's id and its previous state
    /// (None if this was an insert).
    pub async fn upsert_collection(
        &self,
        space_id: Uuid,
        row_id: Option<Uuid>,
        title: Option<&str>,
        studio: Option<&str>,
        performers: Option<&str>,
    ) -> Result<(Uuid, Option<Value>), AppError> {
        // If an id is provided, snapshot the existing record first (for undo).
        let previous = if let Some(id) = row_id {
            self.fetch_collection(id).await?
        } else {
            None
        };

        let mut body = serde_json::json!({
            "space_id": space_id,
        });
        if let Some(id) = row_id { body["id"] = serde_json::json!(id); }
        if let Some(v) = title { body["title"] = serde_json::json!(v); }
        if let Some(v) = studio { body["studio"] = serde_json::json!(v); }
        if let Some(v) = performers { body["performers"] = serde_json::json!(v); }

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
}
