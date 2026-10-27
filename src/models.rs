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
    /// UUID of the file record in monkey_vault.storage_files.
    pub storage_file_id: Uuid,
    pub status: JobStatus,
    pub total_rows: Option<i32>,
    pub processed: i32,
    pub error_msg: Option<String>,
    pub migration_log: Option<serde_json::Value>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl ImportJob {
    pub fn new(user_id: Uuid, space_id: Uuid, storage_file_id: Uuid) -> Self {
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
// Migration log entry
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MigrationOp {
    Insert,
    Update,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationEntry {
    /// video.uuid (text field in the DB)
    pub record_id: String,
    pub table: String,
    pub operation: MigrationOp,
    pub previous_state: Option<serde_json::Value>,
}

// ---------------------------------------------------------------------------
// Resource type
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResourceType {
    VideoLink,
    VideoHls,
    YoutubeEmbed,
    VimeoEmbed,
}

impl ResourceType {
    pub fn detect(url: &str) -> Self {
        let lower = url.to_lowercase();
        if lower.contains("youtube.com") || lower.contains("youtu.be") {
            Self::YoutubeEmbed
        } else if lower.contains("vimeo.com") {
            Self::VimeoEmbed
        } else if lower.contains(".m3u8") {
            Self::VideoHls
        } else {
            Self::VideoLink
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::VideoLink => "video_link",
            Self::VideoHls => "video_hls",
            Self::YoutubeEmbed => "youtube_embed",
            Self::VimeoEmbed => "vimeo_embed",
        }
    }
}

// ---------------------------------------------------------------------------
// CSV row schema
// ---------------------------------------------------------------------------

/// One row in the import CSV. All fields are optional to handle partial rows.
#[derive(Debug, Deserialize)]
pub struct CsvRow {
    /// Present → update existing record; absent → insert new.
    pub id: Option<Uuid>,
    pub title: Option<String>,
    pub slug: Option<String>,
    /// Comma-separated studio names, e.g. "Warner Bros,MGM"
    pub studio: Option<String>,
    /// Comma-separated performer names, e.g. "Alice,Bob"
    pub performers: Option<String>,
    /// Comma-separated tag names, e.g. "action,drama"
    pub tags: Option<String>,
    pub released_at: Option<String>,
    /// Comma-separated series/collection names
    pub collection: Option<String>,
    pub episode: Option<String>,
    pub poster: Option<String>,
    pub thumbnail: Option<String>,
    /// URL — resource_type is auto-detected (youtube, vimeo, hls, video_link)
    pub resource: Option<String>,
    pub duration: Option<String>,
    pub aspect: Option<String>,
    pub width: Option<String>,
    pub height: Option<String>,
    pub size: Option<String>,
    pub codec: Option<String>,
}

// ---------------------------------------------------------------------------
// HTTP request / response types
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct ImportRequest {
    pub space_id: Uuid,
    pub user_id: Uuid,
    /// UUID of the file record in monkey_vault.storage_files.
    pub storage_file_id: Uuid,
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
