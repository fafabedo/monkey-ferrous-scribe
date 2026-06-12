use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Import job
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum JobStatus {
    Queued,
    Processing,
    Done,
    Failed,
}

impl std::fmt::Display for JobStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            Self::Queued => "queued",
            Self::Processing => "processing",
            Self::Done => "done",
            Self::Failed => "failed",
        };
        write!(f, "{s}")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportJob {
    pub id: Uuid,
    pub user_id: Uuid,
    pub space_id: Uuid,
    pub storage_file_id: String,
    pub status: JobStatus,
    pub total_rows: Option<i32>,
    pub processed: i32,
    pub error_msg: Option<String>,
    /// JSON array of MigrationEntry — supports undo.
    pub migration_log: Option<serde_json::Value>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl ImportJob {
    pub fn new(user_id: Uuid, space_id: Uuid, storage_file_id: String) -> Self {
        let now = Utc::now();
        Self {
            id: Uuid::new_v4(),
            user_id,
            space_id,
            storage_file_id,
            status: JobStatus::Queued,
            total_rows: None,
            processed: 0,
            error_msg: None,
            migration_log: None,
            created_at: now,
            updated_at: now,
        }
    }
}

// ---------------------------------------------------------------------------
// Migration log entry (stored as JSONB array in import_jobs.migration_log)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MigrationOp {
    Insert,
    Update,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationEntry {
    pub record_id: Uuid,
    pub table: String,
    pub operation: MigrationOp,
    /// Snapshot of the record's state before this job touched it (None for inserts).
    pub previous_state: Option<serde_json::Value>,
}

// ---------------------------------------------------------------------------
// CSV row schema
// ---------------------------------------------------------------------------

/// One row in the import CSV.  All fields are optional to handle partial rows.
#[derive(Debug, Deserialize)]
pub struct CsvRow {
    /// Present → upsert existing record; absent → insert new.
    pub id: Option<Uuid>,
    pub title: Option<String>,
    /// Pipe-delimited list, e.g. "Alice|Bob"
    pub performers: Option<String>,
    pub studio: Option<String>,
    /// Comma-delimited list, e.g. "action,drama"
    pub tags: Option<String>,
    // Extend with additional metadata fields as the schema evolves.
}

// ---------------------------------------------------------------------------
// HTTP request / response types
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct ImportRequest {
    pub space_id: Uuid,
    pub user_id: Uuid,
    pub storage_file_id: String,
}

#[derive(Debug, Serialize)]
pub struct ImportResponse {
    pub job_id: Uuid,
}

#[derive(Debug, Deserialize)]
pub struct StatusQuery {
    pub job_id: Uuid,
}

#[derive(Debug, Serialize)]
pub struct StatusResponse {
    pub job_id: Uuid,
    pub status: JobStatus,
    pub total_rows: Option<i32>,
    pub processed: i32,
    pub error_msg: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ExportRequest {
    pub space_id: Uuid,
    pub user_id: Uuid,
}
