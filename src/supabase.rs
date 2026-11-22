use std::collections::HashMap;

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

    fn vault_read_headers(&self) -> HeaderMap {
        let mut h = self.headers();
        h.insert("Accept-Profile", HeaderValue::from_static("monkey_vault"));
        h
    }

    // -----------------------------------------------------------------------
    // import_jobs table (service-owned, UUID-keyed)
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
    // Space + user resolution, permission check
    // -----------------------------------------------------------------------

    /// Resolves a space's UUID (the external identifier) to its bigint primary key.
    pub async fn get_space_bigint_id(&self, space_uuid: Uuid) -> Result<i64, AppError> {
        let url = format!("{}/rest/v1/space?uuid=eq.{}&limit=1", self.base_url, space_uuid);

        let res = self.http.get(&url)
            .headers(self.headers())
            .send()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        let mut rows: Vec<Value> = res.json()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        let row = rows.pop()
            .ok_or_else(|| AppError::Supabase(format!("space with uuid {} not found", space_uuid)))?;

        row["id"].as_i64()
            .ok_or_else(|| AppError::Supabase("space row has no bigint id".into()))
    }

    /// Resolves a Supabase auth UUID (JWT `sub`) to the public.user bigint id.
    pub async fn get_user_bigint_id(&self, auth_uuid: Uuid) -> Result<i64, AppError> {
        let url = format!("{}/rest/v1/user?user_id=eq.{}&limit=1", self.base_url, auth_uuid);

        let res = self.http.get(&url)
            .headers(self.headers())
            .send()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        let mut rows: Vec<Value> = res.json()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        let row = rows.pop()
            .ok_or_else(|| AppError::Supabase(format!("user with auth uuid {} not found", auth_uuid)))?;

        row["id"].as_i64()
            .ok_or_else(|| AppError::Supabase("user row has no bigint id".into()))
    }

    /// Returns Ok(()) if `user_bigint_id` is an active owner or editor of `space_bigint_id`.
    /// Returns Err(AppError::Forbidden) otherwise.
    pub async fn check_space_permission(
        &self,
        space_bigint_id: i64,
        user_bigint_id: i64,
    ) -> Result<(), AppError> {
        let res = self.http
            .get(format!("{}/rest/v1/space_permission", self.base_url))
            .headers(self.headers())
            .query(&[
                ("space_id", format!("eq.{}", space_bigint_id)),
                ("user",     format!("eq.{}", user_bigint_id)),
                ("active",   "eq.true".into()),
                ("or",       "(owner.eq.true,editor.eq.true)".into()),
                ("limit",    "1".into()),
            ])
            .send()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        let rows: Vec<Value> = res.json()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        if rows.is_empty() {
            return Err(AppError::Forbidden);
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Entity tables: studio, performer, tag (bigint PKs, name + space_id)
    // -----------------------------------------------------------------------

    /// Case-insensitive find-or-create for tables with `name` and `space_id bigint`.
    /// Returns the row's bigint `id`.
    pub async fn find_or_create_bigint_entity(
        &self,
        table: &str,
        name: &str,
        space_id: i64,
    ) -> Result<i64, AppError> {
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
            return row["id"].as_i64()
                .ok_or_else(|| AppError::Supabase(format!("{table} entity has no bigint id")));
        }

        let body = serde_json::json!({ "name": name, "space_id": space_id });

        let res = self.http
            .post(format!("{}/rest/v1/{}", self.base_url, table))
            .headers(self.headers())
            .json(&body)
            .send()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        if !res.status().is_success() {
            let text = res.text().await.unwrap_or_default();
            return Err(AppError::Supabase(format!("create {table}: {text}")));
        }

        let mut rows: Vec<Value> = res.json()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        let row = rows.pop()
            .ok_or_else(|| AppError::Supabase(format!("no {table} row returned after create")))?;

        row["id"].as_i64()
            .ok_or_else(|| AppError::Supabase(format!("{table} create response has no bigint id")))
    }

    // -----------------------------------------------------------------------
    // video_collection table (uses `title` field, not `name`)
    // -----------------------------------------------------------------------

    /// Case-insensitive find-or-create for video_collection.
    /// If creating, optionally sets the `studio` FK.
    pub async fn find_or_create_video_collection(
        &self,
        title: &str,
        space_id: i64,
        studio_id: Option<i64>,
    ) -> Result<i64, AppError> {
        let res = self.http
            .get(format!("{}/rest/v1/video_collection", self.base_url))
            .headers(self.headers())
            .query(&[
                ("title", format!("ilike.{}", title)),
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
            return row["id"].as_i64()
                .ok_or_else(|| AppError::Supabase("video_collection has no bigint id".into()));
        }

        let mut body = serde_json::json!({ "title": title, "space_id": space_id });
        if let Some(sid) = studio_id {
            body["studio"] = serde_json::json!(sid);
        }

        let res = self.http
            .post(format!("{}/rest/v1/video_collection", self.base_url))
            .headers(self.headers())
            .json(&body)
            .send()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        if !res.status().is_success() {
            let text = res.text().await.unwrap_or_default();
            return Err(AppError::Supabase(format!("create video_collection: {text}")));
        }

        let mut rows: Vec<Value> = res.json()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        let row = rows.pop()
            .ok_or_else(|| AppError::Supabase("no video_collection row returned after create".into()))?;

        row["id"].as_i64()
            .ok_or_else(|| AppError::Supabase("video_collection create response has no bigint id".into()))
    }

    // -----------------------------------------------------------------------
    // video table
    // -----------------------------------------------------------------------

    /// Looks up a video by its uuid (text) + space bigint id.
    /// Returns `Some((bigint_id, full_row))` if found.
    pub async fn find_video_by_uuid(
        &self,
        video_uuid: &str,
        space_bigint_id: i64,
    ) -> Result<Option<(i64, Value)>, AppError> {
        let res = self.http
            .get(format!("{}/rest/v1/video", self.base_url))
            .headers(self.headers())
            .query(&[
                ("uuid", format!("eq.{}", video_uuid)),
                ("space_id", format!("eq.{}", space_bigint_id)),
                ("limit", "1".into()),
            ])
            .send()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        let mut rows: Vec<Value> = res.json()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        if let Some(row) = rows.pop() {
            let id = row["id"].as_i64()
                .ok_or_else(|| AppError::Supabase("video row has no bigint id".into()))?;
            Ok(Some((id, row)))
        } else {
            Ok(None)
        }
    }

    /// Inserts a new video row. Returns `(bigint_id, uuid_string)`.
    pub async fn insert_video(&self, body: Value) -> Result<(i64, String), AppError> {
        let res = self.http
            .post(format!("{}/rest/v1/video", self.base_url))
            .headers(self.headers())
            .json(&body)
            .send()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        if !res.status().is_success() {
            let text = res.text().await.unwrap_or_default();
            return Err(AppError::Supabase(format!("insert video: {text}")));
        }

        let mut rows: Vec<Value> = res.json()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        let row = rows.pop()
            .ok_or_else(|| AppError::Supabase("no video row returned after insert".into()))?;

        let id = row["id"].as_i64()
            .ok_or_else(|| AppError::Supabase("video insert response has no bigint id".into()))?;
        let uuid = row["uuid"].as_str()
            .ok_or_else(|| AppError::Supabase("video insert response has no uuid".into()))?
            .to_string();

        Ok((id, uuid))
    }

    /// PATCHes an existing video identified by uuid + space.
    pub async fn update_video(
        &self,
        video_uuid: &str,
        space_bigint_id: i64,
        body: Value,
    ) -> Result<(), AppError> {
        let res = self.http
            .patch(format!("{}/rest/v1/video", self.base_url))
            .headers(self.headers())
            .query(&[
                ("uuid", format!("eq.{}", video_uuid)),
                ("space_id", format!("eq.{}", space_bigint_id)),
            ])
            .json(&body)
            .send()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        if !res.status().is_success() {
            let text = res.text().await.unwrap_or_default();
            return Err(AppError::Supabase(format!("update video: {text}")));
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // video_performer junction
    // -----------------------------------------------------------------------

    /// Replaces all performer relationships for a video in one atomic swap.
    pub async fn replace_video_performers(
        &self,
        video_id: i64,
        performer_ids: &[i64],
    ) -> Result<(), AppError> {
        // Remove existing.
        let del_res = self.http
            .delete(format!("{}/rest/v1/video_performer", self.base_url))
            .headers(self.headers())
            .query(&[("video", format!("eq.{}", video_id))])
            .send()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        if !del_res.status().is_success() && del_res.status().as_u16() != 404 {
            let text = del_res.text().await.unwrap_or_default();
            return Err(AppError::Supabase(format!("delete video_performer: {text}")));
        }

        if performer_ids.is_empty() {
            return Ok(());
        }

        let rows: Vec<Value> = performer_ids.iter()
            .map(|&pid| serde_json::json!({"video": video_id, "performer": pid}))
            .collect();

        let res = self.http
            .post(format!("{}/rest/v1/video_performer", self.base_url))
            .headers(self.headers())
            .json(&rows)
            .send()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        if !res.status().is_success() {
            let text = res.text().await.unwrap_or_default();
            return Err(AppError::Supabase(format!("insert video_performer: {text}")));
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // video_tag junction
    // -----------------------------------------------------------------------

    /// Replaces all tag relationships for a video in one atomic swap.
    pub async fn replace_video_tags(
        &self,
        video_id: i64,
        tag_ids: &[i64],
    ) -> Result<(), AppError> {
        let del_res = self.http
            .delete(format!("{}/rest/v1/video_tag", self.base_url))
            .headers(self.headers())
            .query(&[("video", format!("eq.{}", video_id))])
            .send()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        if !del_res.status().is_success() && del_res.status().as_u16() != 404 {
            let text = del_res.text().await.unwrap_or_default();
            return Err(AppError::Supabase(format!("delete video_tag: {text}")));
        }

        if tag_ids.is_empty() {
            return Ok(());
        }

        let rows: Vec<Value> = tag_ids.iter()
            .map(|&tid| serde_json::json!({"video": video_id, "tag": tid}))
            .collect();

        let res = self.http
            .post(format!("{}/rest/v1/video_tag", self.base_url))
            .headers(self.headers())
            .json(&rows)
            .send()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        if !res.status().is_success() {
            let text = res.text().await.unwrap_or_default();
            return Err(AppError::Supabase(format!("insert video_tag: {text}")));
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // video_resource table
    // -----------------------------------------------------------------------

    /// Replaces the resource record for a video (one resource per video).
    pub async fn upsert_video_resource(
        &self,
        video_id: i64,
        resource: &str,
        resource_raw: &str,
        resource_type: &str,
        mime: &str,
        duration: Option<&str>,
        aspect: Option<&str>,
        width: Option<i64>,
        height: Option<i64>,
        human_size: Option<&str>,
        codec: Option<&str>,
    ) -> Result<(), AppError> {
        // Drop any existing resource rows for this video.
        let _ = self.http
            .delete(format!("{}/rest/v1/video_resource", self.base_url))
            .headers(self.headers())
            .query(&[("video_id", format!("eq.{}", video_id))])
            .send()
            .await;

        let mut body = serde_json::json!({
            "video_id": video_id,
            "resource": resource,
            "resource_type": resource_type,
            "mime": mime,
            "resource_raw": resource_raw,
        });
        if let Some(v) = duration   { body["duration"]   = serde_json::json!(v); }
        if let Some(v) = aspect     { body["aspect"]     = serde_json::json!(v); }
        if let Some(v) = width      { body["width"]      = serde_json::json!(v); }
        if let Some(v) = height     { body["height"]     = serde_json::json!(v); }
        if let Some(v) = human_size { body["human_size"] = serde_json::json!(v); }
        if let Some(v) = codec      { body["codec"]      = serde_json::json!(v); }

        let res = self.http
            .post(format!("{}/rest/v1/video_resource", self.base_url))
            .headers(self.headers())
            .json(&body)
            .send()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        if !res.status().is_success() {
            let text = res.text().await.unwrap_or_default();
            return Err(AppError::Supabase(format!("insert video_resource: {text}")));
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Export
    // -----------------------------------------------------------------------

    /// Fetches a page of video rows for a space with embedded related records.
    /// Uses PostgREST resource embedding for FK-linked tables.
    pub async fn fetch_videos_for_export(
        &self,
        space_bigint_id: i64,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<Value>, AppError> {
        let select = [
            "uuid,title,slug,released_at,episode,media,collection",
            "studio(name)",
            "video_performer!video_performer_video_fkey(performer!video_performer_performer_fkey(name))",
            "video_tag!video_tag_video_fkey(tag!video_tag_tag_fkey(name))",
            "video_resource(resource,resource_raw,resource_type,mime,duration,aspect,width,height,human_size,codec)",
        ].join(",");

        let res = self.http
            .get(format!("{}/rest/v1/video", self.base_url))
            .headers(self.headers())
            .query(&[
                ("space_id", format!("eq.{}", space_bigint_id)),
                ("select", select),
                ("limit", limit.to_string()),
                ("offset", offset.to_string()),
            ])
            .send()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        if !res.status().is_success() {
            let status = res.status();
            let body = res.text().await.unwrap_or_default();
            tracing::error!(%status, body = %body, "fetch_videos_for_export failed");
            return Err(AppError::Supabase(format!("{status}: {body}")));
        }

        let rows: Vec<Value> = res.json()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        Ok(rows)
    }

    /// Returns a map of video_collection id → title for a given space.
    pub async fn fetch_video_collections_map(
        &self,
        space_bigint_id: i64,
    ) -> Result<HashMap<i64, String>, AppError> {
        let res = self.http
            .get(format!("{}/rest/v1/video_collection", self.base_url))
            .headers(self.headers())
            .query(&[
                ("space_id", format!("eq.{}", space_bigint_id)),
                ("select", "id,title".into()),
            ])
            .send()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        let rows: Vec<Value> = res.json()
            .await
            .map_err(|e| AppError::Supabase(e.to_string()))?;

        let mut map = HashMap::new();
        for row in rows {
            if let (Some(id), Some(title)) = (row["id"].as_i64(), row["title"].as_str()) {
                map.insert(id, title.to_string());
            }
        }
        Ok(map)
    }

    // -----------------------------------------------------------------------
    // monkey_vault schema queries
    // -----------------------------------------------------------------------

    pub async fn get_vault_file(&self, file_id: Uuid) -> Result<Value, AppError> {
        let url = format!("{}/rest/v1/storage_file?id=eq.{}&limit=1", self.base_url, file_id);

        let res = self.http.get(&url)
            .headers(self.vault_read_headers())
            .send()
            .await
            .map_err(|e| AppError::Vault(e.to_string()))?;

        if !res.status().is_success() {
            let status = res.status();
            let body = res.text().await.unwrap_or_default();
            tracing::error!(%status, body = %body, "get_vault_file failed");
            return Err(AppError::Vault(format!("get vault file {file_id}: {status}: {body}")));
        }

        let mut rows: Vec<Value> = res.json()
            .await
            .map_err(|e| AppError::Vault(format!("decode vault file {file_id} response: {e}")))?;

        rows.pop().ok_or_else(|| AppError::Vault(format!("vault file {file_id} not found")))
    }

    pub async fn get_vault_bucket(&self, slug: &str) -> Result<Value, AppError> {
        let res = self.http
            .get(format!("{}/rest/v1/storage_bucket", self.base_url))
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

    pub async fn get_vault_mount(&self, processor_id: i64, mount_type: &str) -> Result<Value, AppError> {
        let res = self.http
            .get(format!("{}/rest/v1/storage_processor_mount", self.base_url))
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

    pub async fn get_vault_provider_credential(&self, provider_id: &str) -> Result<Value, AppError> {
        let res = self.http
            .get(format!("{}/rest/v1/storage_provider_credential", self.base_url))
            .headers(self.vault_read_headers())
            .query(&[("provider_id", format!("eq.{}", provider_id)), ("limit", "1".into())])
            .send()
            .await
            .map_err(|e| AppError::Vault(e.to_string()))?;

        if !res.status().is_success() {
            let status = res.status();
            let body = res.text().await.unwrap_or_default();
            return Err(AppError::Vault(format!("get provider credential {provider_id}: {status}: {body}")));
        }

        let mut rows: Vec<Value> = res.json()
            .await
            .map_err(|e| AppError::Vault(format!("decode provider credential response: {e}")))?;

        rows.pop().ok_or_else(|| AppError::Vault(format!("no credential for provider '{provider_id}'")))
    }
}
