use axum::{
    Json,
    extract::{Extension, Multipart, Query, State},
};

use crate::{
    AppState,
    auth::AuthUser,
    error::AppError,
    models::{
        ExportRequest, ImportJob, ImportRequest, ImportResponse, StatusQuery, StatusResponse,
    },
    worker::JobMessage,
};

struct SpaceAccess {
    space_bigint_id: i64,
    /// Authoritative user UUID: JWT sub when authenticated, body fallback in bypass mode.
    user_id: uuid::Uuid,
}

/// Resolves space UUID → bigint, enforces owner/editor permission via JWT identity.
///
/// - In normal mode: JWT sub is the authoritative user; `body_user_id` is ignored.
/// - In AUTH_BYPASS=true mode: no JWT, so `body_user_id` is used and the
///   permission check is skipped entirely.
async fn assert_space_access(
    state: &AppState,
    space_id: uuid::Uuid,
    body_user_id: uuid::Uuid,
    auth: Option<&AuthUser>,
) -> Result<SpaceAccess, AppError> {
    let space_bigint_id = state.supabase.get_space_bigint_id(space_id).await?;

    if let Some(jwt_user) = auth {
        let user_bigint_id = state.supabase.get_user_bigint_id(jwt_user.user_id).await?;
        state.supabase.check_space_permission(space_bigint_id, user_bigint_id).await?;
        Ok(SpaceAccess { space_bigint_id, user_id: jwt_user.user_id })
    } else {
        Ok(SpaceAccess { space_bigint_id, user_id: body_user_id })
    }
}

/// POST /import
pub async fn import_start(
    State(state): State<AppState>,
    auth: Option<Extension<AuthUser>>,
    Json(req): Json<ImportRequest>,
) -> Result<Json<ImportResponse>, AppError> {
    let source = match (req.storage_file_id, req.local_file) {
        (Some(storage_file_id), None) => ImportSource::Vault(storage_file_id),
        (None, Some(local_file)) => {
            let bytes = tokio::fs::read(&local_file)
                .await
                .map_err(|e| AppError::Io(format!("failed to read local_file '{local_file}': {e}")))?;
            ImportSource::Direct(bytes)
        }
        (Some(_), Some(_)) => {
            return Err(AppError::Internal("provide exactly one of storage_file_id or local_file".into()));
        }
        (None, None) => {
            return Err(AppError::Internal("missing source: provide storage_file_id or local_file".into()));
        }
    };

    let access = assert_space_access(&state, req.space_id, req.user_id, auth.as_deref()).await?;

    // Use the JWT-verified user_id as the job owner, not the body value.
    let storage_file_id = match source {
        ImportSource::Vault(id) => id,
        ImportSource::Direct(_) => uuid::Uuid::nil(),
    };
    let job = crate::models::ImportJob::new(access.user_id, req.space_id, storage_file_id);
    let job_id = job.id;

    state.supabase.create_import_job(&job).await?;

    let direct_bytes = match source {
        ImportSource::Vault(_) => None,
        ImportSource::Direct(bytes) => Some(bytes),
    };

    state
        .job_tx
        .send(JobMessage { job, direct_bytes })
        .await
        .map_err(|_| AppError::Internal("job queue is full".into()))?;

    Ok(Json(ImportResponse { job_id }))
}

enum ImportSource {
    Vault(uuid::Uuid),
    Direct(Vec<u8>),
}

/// GET /import/status?job_id=<uuid>
pub async fn import_status(
    State(state): State<AppState>,
    Query(q): Query<StatusQuery>,
) -> Result<Json<StatusResponse>, AppError> {
    let job = state.supabase.get_import_job(q.job_id).await?;

    Ok(Json(StatusResponse {
        job_id: job.id,
        status: job.status,
        total_rows: job.total_rows,
        processed: job.processed,
        error_msg: job.error_msg,
    }))
}

/// POST /export
/// Fetches a page of videos for the given space and returns a CSV.
/// Reads from video and its embedded studio, performer, tag, and resource relations.
pub async fn export_start(
    State(state): State<AppState>,
    auth: Option<Extension<AuthUser>>,
    Json(req): Json<ExportRequest>,
) -> Result<String, AppError> {
    let access = assert_space_access(&state, req.space_id, req.user_id, auth.as_deref()).await?;
    let space_bigint_id = access.space_bigint_id;

    let limit = req.limit.unwrap_or(1000).clamp(1, 1000);
    let offset = req.offset.unwrap_or(0);
    let rows = state.supabase.fetch_videos_for_export(space_bigint_id, limit, offset).await?;

    // Load collection id → title map to denormalize the collection FK.
    let collections = state.supabase.fetch_video_collections_map(space_bigint_id).await?;

    let mut wtr = csv::WriterBuilder::new().from_writer(vec![]);

    wtr.write_record(&[
        "id", "title", "slug", "studio", "performers", "tags",
        "released_at", "collection", "episode",
        "poster", "thumbnail",
        "resource", "resource_raw", "mime",
        "duration", "aspect", "width", "height", "size", "codec",
    ]).map_err(AppError::Csv)?;

    for row in &rows {
        // Embedded studio object: {"name": "..."}
        let studio_name = row["studio"]
            .as_object()
            .and_then(|o| o["name"].as_str())
            .unwrap_or("");

        // collection is a raw bigint FK; look up title from the map.
        let collection_title = row["collection"]
            .as_i64()
            .and_then(|id| collections.get(&id))
            .map(|s| s.as_str())
            .unwrap_or("");

        // video_resource is an array; take the first entry.
        let resource_arr = row["video_resource"].as_array();
        let res_obj = resource_arr.and_then(|a| a.first());

        let str_field = |obj: Option<&serde_json::Value>, key: &str| -> String {
            obj.and_then(|o| o[key].as_str()).unwrap_or("").to_string()
        };
        let num_field = |obj: Option<&serde_json::Value>, key: &str| -> String {
            obj.and_then(|o| o[key].as_i64()).map(|n| n.to_string()).unwrap_or_default()
        };

        wtr.write_record(&[
            row["uuid"].as_str().unwrap_or(""),
            row["title"].as_str().unwrap_or(""),
            row["slug"].as_str().unwrap_or(""),
            studio_name,
            &embedded_names(&row["video_performer"], "performer"),
            &embedded_names(&row["video_tag"], "tag"),
            row["released_at"].as_str().unwrap_or(""),
            collection_title,
            &row["episode"].as_i64().map(|n| n.to_string()).unwrap_or_default(),
            row["media"]["original"].as_str().unwrap_or(""),
            row["media"]["thumbnail"].as_str().unwrap_or(""),
            &str_field(res_obj, "resource"),
            &str_field(res_obj, "resource_raw"),
            &str_field(res_obj, "mime"),
            &str_field(res_obj, "duration"),
            &str_field(res_obj, "aspect"),
            &num_field(res_obj, "width"),
            &num_field(res_obj, "height"),
            &str_field(res_obj, "human_size"),
            &str_field(res_obj, "codec"),
        ]).map_err(AppError::Csv)?;
    }

    let data = wtr.into_inner().map_err(|e| AppError::Internal(e.to_string()))?;
    Ok(String::from_utf8(data).map_err(|e| AppError::Internal(e.to_string()))?)
}

fn embedded_names(rows: &serde_json::Value, relation: &str) -> String {
    rows.as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row[relation]["name"].as_str())
        .collect::<Vec<_>>()
        .join(",")
}

/// POST /import/upload — multipart CSV upload, bypasses vault.
/// Form fields: `space_id` (uuid), `user_id` (uuid), `file` (CSV bytes).
pub async fn import_upload(
    State(state): State<AppState>,
    auth: Option<Extension<AuthUser>>,
    mut multipart: Multipart,
) -> Result<Json<ImportResponse>, AppError> {
    let mut space_id: Option<uuid::Uuid> = None;
    let mut user_id: Option<uuid::Uuid> = None;
    let mut csv_bytes: Option<Vec<u8>> = None;

    while let Some(field) = multipart.next_field().await
        .map_err(|e| AppError::Internal(e.to_string()))?
    {
        match field.name() {
            Some("space_id") => {
                let text = field.text().await.map_err(|e| AppError::Internal(e.to_string()))?;
                space_id = Some(uuid::Uuid::parse_str(&text).map_err(|e| AppError::Internal(e.to_string()))?);
            }
            Some("user_id") => {
                let text = field.text().await.map_err(|e| AppError::Internal(e.to_string()))?;
                user_id = Some(uuid::Uuid::parse_str(&text).map_err(|e| AppError::Internal(e.to_string()))?);
            }
            Some("file") => {
                let bytes = field.bytes().await.map_err(|e| AppError::Internal(e.to_string()))?;
                csv_bytes = Some(bytes.to_vec());
            }
            _ => {}
        }
    }

    let space_id = space_id.ok_or_else(|| AppError::Internal("missing field: space_id".into()))?;
    let user_id = user_id.ok_or_else(|| AppError::Internal("missing field: user_id".into()))?;
    let csv_bytes = csv_bytes.ok_or_else(|| AppError::Internal("missing field: file".into()))?;

    let access = assert_space_access(&state, space_id, user_id, auth.as_deref()).await?;

    let job = ImportJob::new(access.user_id, space_id, uuid::Uuid::nil());
    let job_id = job.id;

    state.supabase.create_import_job(&job).await?;

    state
        .job_tx
        .send(JobMessage { job, direct_bytes: Some(csv_bytes) })
        .await
        .map_err(|_| AppError::Internal("job queue is full".into()))?;

    Ok(Json(ImportResponse { job_id }))
}
