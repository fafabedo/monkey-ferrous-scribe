use std::sync::Arc;

use serde_json::json;
use tokio::sync::mpsc;

use crate::{
    error::AppError,
    models::{CsvRow, ImportJob, JobStatus, MigrationEntry, MigrationOp, ResourceType},
    supabase,
    vault,
};

pub struct JobMessage {
    pub job: ImportJob,
}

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
    supabase.update_job_status(job.id, &JobStatus::Processing, 0, None, None).await?;

    let (bytes, file_ref) = vault::resolve_file_bytes(job.storage_file_id, supabase).await?;

    let rows = parse_csv(bytes.as_ref())?;
    let total = rows.len() as i32;
    supabase.update_job_status(job.id, &JobStatus::Processing, 0, Some(total), None).await?;

    // Resolve space UUID → bigint ID once; shared by all rows.
    let space_bigint_id = supabase.get_space_bigint_id(job.space_id).await?;

    let mut log: Vec<MigrationEntry> = Vec::with_capacity(rows.len());

    for (i, row) in rows.into_iter().enumerate() {
        match process_video_row(&row, space_bigint_id, supabase).await {
            Ok((video_uuid, op, previous)) => {
                log.push(MigrationEntry {
                    record_id: video_uuid,
                    table: "video".into(),
                    operation: op,
                    previous_state: previous,
                });
            }
            Err(e) => {
                tracing::warn!(job_id = %job.id, row = i, error = %e, "skipping row due to error");
            }
        }

        let processed = (i + 1) as i32;
        job.processed = processed;
        supabase.update_job_status(job.id, &JobStatus::Processing, processed, Some(total), None).await?;
    }

    supabase.save_migration_log(job.id, &log).await?;
    supabase.update_job_status(job.id, &JobStatus::Done, job.processed, Some(total), None).await?;

    if let Err(e) = vault::delete_file(&file_ref).await {
        tracing::warn!(job_id = %job.id, error = %e, "vault GC delete failed; file remains in storage");
    }

    tracing::info!(job_id = %job.id, rows = total, "import job completed");
    Ok(())
}

/// Processes one CSV row against the real schema:
/// video → video_resource, video_performer, video_tag (junction tables).
/// Returns `(video_uuid, operation, previous_state)`.
async fn process_video_row(
    row: &CsvRow,
    space_bigint_id: i64,
    supabase: &supabase::Client,
) -> Result<(String, MigrationOp, Option<serde_json::Value>), AppError> {
    // --- Studio (singular; first comma-separated token) ---
    let studio_id: Option<i64> = if let Some(raw) = &row.studio {
        if let Some(name) = raw.split(',').map(str::trim).find(|s| !s.is_empty()) {
            Some(supabase.find_or_create_bigint_entity("studio", name, space_bigint_id).await?)
        } else {
            None
        }
    } else {
        None
    };

    // --- Collection (singular; first token; title-keyed table) ---
    let collection_id: Option<i64> = if let Some(raw) = &row.collection {
        if let Some(title) = raw.split(',').map(str::trim).find(|s| !s.is_empty()) {
            Some(supabase.find_or_create_video_collection(title, space_bigint_id, studio_id).await?)
        } else {
            None
        }
    } else {
        None
    };

    // --- Performers ---
    let performers = resolve_entity_list(
        row.performers.as_deref().unwrap_or(""),
        "performer",
        space_bigint_id,
        supabase,
    ).await?;

    // --- Tags ---
    let tags = resolve_entity_list(
        row.tags.as_deref().unwrap_or(""),
        "tag",
        space_bigint_id,
        supabase,
    ).await?;

    let performer_ids: Vec<i64> = performers.iter().map(|(id, _)| *id).collect();
    let tag_ids: Vec<i64>       = tags.iter().map(|(id, _)| *id).collect();
    let performer_keys           = performers.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>().join(",");
    let tag_keys                 = tags.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>().join(",");

    // --- Shared video body ---
    let mut fields = json!({
        "space_id": space_bigint_id,
        "performers": performer_ids,
        "tags": tag_ids,
        "performer_keys": performer_keys,
        "tag_keys": tag_keys,
        "updated_at": chrono::Utc::now(),
    });

    if let Some(v) = &row.title       { fields["title"]       = json!(v); }
    if let Some(v) = &row.slug        { fields["slug"]        = json!(v); }
    if let Some(v) = &row.released_at { fields["released_at"] = json!(v); }
    if let Some(id) = studio_id       { fields["studio"]      = json!(id); }
    if let Some(id) = collection_id   { fields["collection"]  = json!(id); }
    if let Some(v) = &row.episode {
        if let Ok(ep) = v.parse::<i64>() {
            fields["episode"] = json!(ep);
        }
    }

    // Pack poster and thumbnail into the video.media jsonb column.
    {
        let mut media = serde_json::Map::new();
        if let Some(v) = &row.poster    { media.insert("original".into(),  json!(v)); }
        if let Some(v) = &row.thumbnail { media.insert("thumbnail".into(), json!(v)); }
        if !media.is_empty() {
            fields["media"] = serde_json::Value::Object(media);
        }
    }

    // --- Upsert video ---
    let (video_bigint_id, video_uuid, op, previous) = match &row.id {
        Some(uuid) => {
            let uuid_str = uuid.to_string();
            match supabase.find_video_by_uuid(&uuid_str, space_bigint_id).await? {
                Some((existing_id, existing_row)) => {
                    let mut update_body = fields.clone();
                    update_body.as_object_mut().unwrap().remove("space_id");
                    supabase.update_video(&uuid_str, space_bigint_id, update_body).await?;
                    (existing_id, uuid_str, MigrationOp::Update, Some(existing_row))
                }
                None => {
                    fields["uuid"] = json!(uuid.to_string());
                    let (id, new_uuid) = supabase.insert_video(fields).await?;
                    (id, new_uuid, MigrationOp::Insert, None)
                }
            }
        }
        None => {
            let (id, new_uuid) = supabase.insert_video(fields).await?;
            (id, new_uuid, MigrationOp::Insert, None)
        }
    };

    // --- Junction rows ---
    supabase.replace_video_performers(video_bigint_id, &performer_ids).await?;
    supabase.replace_video_tags(video_bigint_id, &tag_ids).await?;

    // --- Video resource ---
    if let Some(url) = &row.resource {
        let rt     = ResourceType::detect(url);
        let width  = row.width.as_deref().and_then(|s| s.parse::<i64>().ok());
        let height = row.height.as_deref().and_then(|s| s.parse::<i64>().ok());
        supabase.upsert_video_resource(
            video_bigint_id,
            url,
            rt.as_str(),
            row.duration.as_deref(),
            row.aspect.as_deref(),
            width,
            height,
            row.size.as_deref(),
            row.codec.as_deref(),
        ).await?;
    }

    Ok((video_uuid, op, previous))
}

/// Find-or-creates each comma-separated name in `table`, returns `Vec<(id, name)>`.
async fn resolve_entity_list(
    raw: &str,
    table: &str,
    space_id: i64,
    supabase: &supabase::Client,
) -> Result<Vec<(i64, String)>, AppError> {
    let mut result = Vec::new();
    for name in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let id = supabase.find_or_create_bigint_entity(table, name, space_id).await?;
        result.push((id, name.to_string()));
    }
    Ok(result)
}

fn parse_csv(bytes: &[u8]) -> Result<Vec<CsvRow>, AppError> {
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(true)
        .trim(csv::Trim::All)
        .from_reader(bytes);

    let rows: Result<Vec<CsvRow>, _> = reader.deserialize().collect();
    Ok(rows?)
}
