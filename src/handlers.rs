use axum::{
    Json,
    extract::{Extension, Query, State},
};

use crate::{
    AppState,
    auth::AuthUser,
    error::AppError,
    models::{
        ExportRequest, ImportRequest, ImportResponse, StatusQuery, StatusResponse,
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
    let access = assert_space_access(&state, req.space_id, req.user_id, auth.as_deref()).await?;

    // Use the JWT-verified user_id as the job owner, not the body value.
    let job = crate::models::ImportJob::new(access.user_id, req.space_id, req.storage_file_id);
    let job_id = job.id;

    state.supabase.create_import_job(&job).await?;

    state
        .job_tx
        .send(JobMessage { job })
        .await
        .map_err(|_| AppError::Internal("job queue is full".into()))?;

    Ok(Json(ImportResponse { job_id }))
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
/// Fetches all videos for the given space and returns a CSV.
/// Reads from: video (with embedded studio + video_resource) and video_collection.
pub async fn export_start(
    State(state): State<AppState>,
    auth: Option<Extension<AuthUser>>,
    Json(req): Json<ExportRequest>,
) -> Result<String, AppError> {
    let access = assert_space_access(&state, req.space_id, req.user_id, auth.as_deref()).await?;
    let space_bigint_id = access.space_bigint_id;

    let rows = state.supabase.fetch_videos_for_export(space_bigint_id).await?;

    // Load collection id → title map to denormalize the collection FK.
    let collections = state.supabase.fetch_video_collections_map(space_bigint_id).await?;

    let mut wtr = csv::WriterBuilder::new().from_writer(vec![]);

    wtr.write_record(&[
        "id", "title", "slug", "studio", "performers", "tags",
        "released_at", "collection", "episode",
        "poster", "thumbnail",
        "resource", "resource_type",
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
            row["performer_keys"].as_str().unwrap_or(""),
            row["tag_keys"].as_str().unwrap_or(""),
            row["released_at"].as_str().unwrap_or(""),
            collection_title,
            &row["episode"].as_i64().map(|n| n.to_string()).unwrap_or_default(),
            row["media"]["original"].as_str().unwrap_or(""),
            row["media"]["thumbnail"].as_str().unwrap_or(""),
            &str_field(res_obj, "resource"),
            &str_field(res_obj, "resource_type"),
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
