use axum::{
    Json,
    extract::{Query, State},
};

use crate::{
    AppState,
    error::AppError,
    models::{
        ExportRequest, ImportRequest, ImportResponse, StatusQuery, StatusResponse,
    },
    worker::JobMessage,
};

/// POST /import
pub async fn import_start(
    State(state): State<AppState>,
    Json(req): Json<ImportRequest>,
) -> Result<Json<ImportResponse>, AppError> {
    let job = crate::models::ImportJob::new(req.user_id, req.space_id, req.storage_file_id);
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
/// Fetches all collections for the given space and returns a CSV body.
/// Does not use Vault — reads directly from the collections table.
pub async fn export_start(
    State(state): State<AppState>,
    Json(req): Json<ExportRequest>,
) -> Result<String, AppError> {
    let rows = state.supabase.fetch_collections_for_export(req.space_id).await?;

    let mut wtr = csv::WriterBuilder::new().from_writer(vec![]);

    wtr.write_record(&[
        "id", "title", "slug", "studio", "performers", "tags",
        "released_at", "collection", "episode",
        "poster", "thumbnail",
        "resource_url", "resource_type",
        "duration", "aspect", "width", "height", "size", "codec",
    ]).map_err(AppError::Csv)?;

    for row in rows {
        wtr.write_record(&[
            row["id"].as_str().unwrap_or(""),
            row["title"].as_str().unwrap_or(""),
            row["slug"].as_str().unwrap_or(""),
            row["studio"].as_str().unwrap_or(""),
            row["performers"].as_str().unwrap_or(""),
            row["tags"].as_str().unwrap_or(""),
            row["released_at"].as_str().unwrap_or(""),
            row["collection"].as_str().unwrap_or(""),
            row["episode"].as_str().unwrap_or(""),
            row["poster"].as_str().unwrap_or(""),
            row["thumbnail"].as_str().unwrap_or(""),
            row["resource_url"].as_str().unwrap_or(""),
            row["resource_type"].as_str().unwrap_or(""),
            row["duration"].as_str().unwrap_or(""),
            row["aspect"].as_str().unwrap_or(""),
            row["width"].as_str().unwrap_or(""),
            row["height"].as_str().unwrap_or(""),
            row["size"].as_str().unwrap_or(""),
            row["codec"].as_str().unwrap_or(""),
        ]).map_err(AppError::Csv)?;
    }

    let data = wtr.into_inner().map_err(|e| AppError::Internal(e.to_string()))?;
    Ok(String::from_utf8(data).map_err(|e| AppError::Internal(e.to_string()))?)
}
