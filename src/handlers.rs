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
/// Receives (space_id, user_id, storage_file_id), creates a queued job in
/// Supabase, enqueues it for background processing, and returns the job_id
/// immediately so the caller can start polling.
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
/// Returns current progress for the given job.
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
/// Fetches all collections for the given space and streams back a CSV body.
pub async fn export_start(
    State(state): State<AppState>,
    Json(req): Json<ExportRequest>,
) -> Result<String, AppError> {
    let rows = state.supabase.fetch_collections_for_export(req.space_id).await?;

    let mut wtr = csv::WriterBuilder::new().from_writer(vec![]);

    // Header row.
    wtr.write_record(&["id", "title", "studio", "performers", "tags"])
        .map_err(AppError::Csv)?;

    for row in rows {
        wtr.write_record(&[
            row["id"].as_str().unwrap_or(""),
            row["title"].as_str().unwrap_or(""),
            row["studio"].as_str().unwrap_or(""),
            row["performers"].as_str().unwrap_or(""),
            row["tags"].as_str().unwrap_or(""),
        ])
        .map_err(AppError::Csv)?;
    }

    let data = wtr.into_inner().map_err(|e| AppError::Internal(e.to_string()))?;
    Ok(String::from_utf8(data).map_err(|e| AppError::Internal(e.to_string()))?)
}
