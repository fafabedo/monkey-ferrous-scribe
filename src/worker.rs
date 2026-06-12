use std::sync::Arc;

use tokio::sync::mpsc;
use crate::{
    error::AppError,
    models::{CsvRow, ImportJob, JobStatus, MigrationEntry, MigrationOp},
    s3,
    supabase,
};

pub struct JobMessage {
    pub job: ImportJob,
}

/// Background worker — reads jobs off the channel and processes them one by one.
/// For ≤1 000 rows this single-worker model is plenty; scale up with a semaphore
/// if concurrency ever becomes a requirement.
pub async fn run_worker(
    mut rx: mpsc::Receiver<JobMessage>,
    supabase: Arc<supabase::Client>,
    s3: Arc<s3::Client>,
) {
    while let Some(msg) = rx.recv().await {
        let job = msg.job;
        tracing::info!(job_id = %job.id, "processing import job");

        if let Err(e) = process_job(job.clone(), &supabase, &s3).await {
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
    s3: &s3::Client,
) -> Result<(), AppError> {
    // 1. Mark as processing.
    supabase
        .update_job_status(job.id, &JobStatus::Processing, 0, None, None)
        .await?;

    // 2. Fetch CSV bytes from S3.
    let bytes = s3.fetch(&job.storage_file_id).await?;

    // 3. Parse all rows upfront so we know total_rows.
    let rows = parse_csv(bytes.as_ref())?;
    let total = rows.len() as i32;
    supabase
        .update_job_status(job.id, &JobStatus::Processing, 0, Some(total), None)
        .await?;

    // 4. Process each row, building the migration log as we go.
    let mut log: Vec<MigrationEntry> = Vec::with_capacity(rows.len());

    for (i, row) in rows.into_iter().enumerate() {
        let (record_id, previous) = supabase
            .upsert_collection(
                job.space_id,
                row.id,
                row.title.as_deref(),
                row.studio.as_deref(),
                row.performers.as_deref(),
            )
            .await?;

        let operation = if previous.is_some() { MigrationOp::Update } else { MigrationOp::Insert };
        log.push(MigrationEntry {
            record_id,
            table: "collections".into(),
            operation,
            previous_state: previous,
        });

        let processed = (i + 1) as i32;
        job.processed = processed;

        // Persist progress every row (simple; optimise to batch if needed).
        supabase
            .update_job_status(job.id, &JobStatus::Processing, processed, Some(total), None)
            .await?;
    }

    // 5. Save migration log for undo support.
    supabase.save_migration_log(job.id, &log).await?;

    // 6. Mark done.
    supabase
        .update_job_status(job.id, &JobStatus::Done, job.processed, Some(total), None)
        .await?;

    // 7. GC: delete CSV from S3 now that we're done with it.
    if let Err(e) = s3.delete(&job.storage_file_id).await {
        // Non-fatal — S3 lifecycle rule is the safety-net.
        tracing::warn!(job_id = %job.id, error = %e, "S3 GC delete failed; relying on lifecycle rule");
    }

    tracing::info!(job_id = %job.id, rows = total, "import job completed");
    Ok(())
}

fn parse_csv(bytes: &[u8]) -> Result<Vec<CsvRow>, AppError> {
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(true)
        .trim(csv::Trim::All)
        .from_reader(bytes);

    let rows: Result<Vec<CsvRow>, _> = reader.deserialize().collect();
    Ok(rows?)
}
