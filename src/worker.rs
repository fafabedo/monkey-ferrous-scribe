use std::sync::Arc;

use serde_json::json;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::{
    error::AppError,
    models::{CsvRow, ImportJob, JobStatus, MigrationEntry, MigrationOp, ResourceType},
    supabase,
    vault,
};

pub struct JobMessage {
    pub job: ImportJob,
}

/// Background worker — reads jobs off the channel and processes them one by one.
pub async fn run_worker(
    mut rx: mpsc::Receiver<JobMessage>,
    supabase: Arc<supabase::Client>,
) {
    while let Some(msg) = rx.recv().await {
        let job = msg.job;
        tracing::info!(job_id = %job.id, "processing import job");

        if let Err(e) = process_job(job.clone(), &supabase).await {
            tracing::error!(job_id = %job.id, error = %e, "import job failed");
            let _ = supabase
                .update_job_status(job.id, &JobStatus::Failed, job.processed, job.total_rows, Some(&e.to_string()))
                .await;
        }
    }
}

async fn process_job(
    mut job: ImportJob,
    supabase: &supabase::Client,
) -> Result<(), AppError> {
    // 1. Mark as processing.
    supabase.update_job_status(job.id, &JobStatus::Processing, 0, None, None).await?;

    // 2. Resolve the CSV bytes via Vault (handles s3:// and local mounts).
    let (bytes, file_ref) = vault::resolve_file_bytes(job.storage_file_id, supabase).await?;

    // 3. Parse all rows upfront to know total_rows.
    let rows = parse_csv(bytes.as_ref())?;
    let total = rows.len() as i32;
    supabase.update_job_status(job.id, &JobStatus::Processing, 0, Some(total), None).await?;

    // 4. Process each row, resolving entities and building the migration log.
    let mut log: Vec<MigrationEntry> = Vec::with_capacity(rows.len());

    for (i, row) in rows.into_iter().enumerate() {
        let body = build_collection_body(&row, job.space_id, supabase).await?;
        let (record_id, previous) = supabase.upsert_collection(body).await?;

        let operation = if previous.is_some() { MigrationOp::Update } else { MigrationOp::Insert };
        log.push(MigrationEntry {
            record_id,
            table: "collections".into(),
            operation,
            previous_state: previous,
        });

        let processed = (i + 1) as i32;
        job.processed = processed;
        supabase.update_job_status(job.id, &JobStatus::Processing, processed, Some(total), None).await?;
    }

    // 5. Save migration log.
    supabase.save_migration_log(job.id, &log).await?;

    // 6. Mark done.
    supabase.update_job_status(job.id, &JobStatus::Done, job.processed, Some(total), None).await?;

    // 7. GC: delete the source file. Non-fatal.
    if let Err(e) = vault::delete_file(&file_ref).await {
        tracing::warn!(job_id = %job.id, error = %e, "vault GC delete failed; file remains in storage");
    }

    tracing::info!(job_id = %job.id, rows = total, "import job completed");
    Ok(())
}

/// Build the JSON body for upsert_collection from a CSV row.
/// Entity fields (studio, performers, tags, collection) are resolved:
/// each comma-separated name is looked up (case-insensitive) or created.
async fn build_collection_body(
    row: &CsvRow,
    space_id: Uuid,
    supabase: &supabase::Client,
) -> Result<serde_json::Value, AppError> {
    let mut body = json!({
        "space_id": space_id,
        "updated_at": chrono::Utc::now(),
    });

    if let Some(id) = row.id { body["id"] = json!(id); }
    if let Some(v) = &row.title { body["title"] = json!(v); }
    if let Some(v) = &row.slug { body["slug"] = json!(v); }
    if let Some(v) = &row.released_at { body["released_at"] = json!(v); }
    if let Some(v) = &row.episode { body["episode"] = json!(v); }
    if let Some(v) = &row.poster { body["poster"] = json!(v); }
    if let Some(v) = &row.thumbnail { body["thumbnail"] = json!(v); }
    if let Some(v) = &row.duration { body["duration"] = json!(v); }
    if let Some(v) = &row.aspect { body["aspect"] = json!(v); }
    if let Some(v) = &row.width { body["width"] = json!(v); }
    if let Some(v) = &row.height { body["height"] = json!(v); }
    if let Some(v) = &row.size { body["size"] = json!(v); }
    if let Some(v) = &row.codec { body["codec"] = json!(v); }

    // Resource: store URL and detected type.
    if let Some(url) = &row.resource {
        let rt = ResourceType::detect(url);
        body["resource_url"] = json!(url);
        body["resource_type"] = json!(rt.as_str());
    }

    // Entity fields: ensure each named entity exists, store normalized names.
    if let Some(raw) = &row.studio {
        body["studio"] = json!(resolve_entities(raw, "studios", space_id, supabase).await?);
    }
    if let Some(raw) = &row.performers {
        body["performers"] = json!(resolve_entities(raw, "performers", space_id, supabase).await?);
    }
    if let Some(raw) = &row.tags {
        body["tags"] = json!(resolve_entities(raw, "tags", space_id, supabase).await?);
    }
    if let Some(raw) = &row.collection {
        body["collection"] = json!(resolve_entities(raw, "series", space_id, supabase).await?);
    }

    Ok(body)
}

/// Splits `raw` by comma, trims each name, ensures each entity exists in
/// `table` (creating it if absent), and returns the normalized comma-joined
/// string for storage in the collections record.
async fn resolve_entities(
    raw: &str,
    table: &str,
    space_id: Uuid,
    supabase: &supabase::Client,
) -> Result<String, AppError> {
    let mut names: Vec<&str> = Vec::new();
    for name in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        supabase.find_or_create_entity(table, name, space_id).await?;
        names.push(name);
    }
    Ok(names.join(","))
}

fn parse_csv(bytes: &[u8]) -> Result<Vec<CsvRow>, AppError> {
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(true)
        .trim(csv::Trim::All)
        .from_reader(bytes);

    let rows: Result<Vec<CsvRow>, _> = reader.deserialize().collect();
    Ok(rows?)
}
