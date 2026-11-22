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

/// One row in the import CSV. All fields are optional and `#[serde(default)]`
/// so the struct tolerates CSV files that have a subset of the known columns.
#[derive(Debug, Deserialize)]
pub struct CsvRow {
    /// Exported identifier; UUID-shaped values are used to match video.uuid.
    /// Numeric database IDs are ignored because the database owns its PKs.
    #[serde(default)]
    #[allow(dead_code)]
    pub id: Option<String>,
    /// Video UUID — present → update existing record; absent → insert new.
    #[serde(default)]
    pub uuid: Option<Uuid>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub slug: Option<String>,
    /// Studio name — created if not found (case-insensitive).
    #[serde(default)]
    pub studio: Option<String>,
    /// Comma-separated performer names — each created if not found.
    #[serde(default)]
    pub performers: Option<String>,
    /// Comma-separated tag names — each created if not found.
    #[serde(default)]
    pub tags: Option<String>,
    #[serde(default)]
    pub released_at: Option<String>,
    /// Collection/series title — created if not found.
    #[serde(default)]
    pub collection: Option<String>,
    #[serde(default)]
    pub episode: Option<String>,
    /// CSV `poster`; stored as video.media.original.
    #[serde(default)]
    #[serde(rename = "poster")]
    pub media_original: Option<String>,
    /// CSV `thumbnail`; stored as video.media.thumbnail.
    #[serde(default)]
    #[serde(rename = "thumbnail")]
    pub media_thumbnail: Option<String>,
    /// Stored as video.media.preview
    #[serde(default)]
    pub media_preview: Option<String>,
    /// Resource URL or embed code.
    #[serde(default)]
    pub resource: Option<String>,
    /// Original source URL preserved in video_resource.resource_raw.
    #[serde(default)]
    pub resource_raw: Option<String>,
    /// Resource media type: youtube, vimeo, embed, mp4, mkv, or hls.
    #[serde(default)]
    pub mime: Option<String>,
    #[serde(default)]
    pub duration: Option<String>,
    #[serde(default)]
    pub aspect: Option<String>,
    #[serde(default)]
    pub width: Option<String>,
    #[serde(default)]
    pub height: Option<String>,
    #[serde(default)]
    pub size: Option<String>,
    #[serde(default)]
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
    #[serde(default)]
    pub storage_file_id: Option<Uuid>,
    /// Path to a CSV file available on the Scribe server.
    #[serde(default)]
    pub local_file: Option<String>,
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
    /// Maximum number of videos to export (capped at 1000; defaults to 1000).
    #[serde(default)]
    pub limit: Option<u32>,
    /// Number of videos to skip before exporting.
    #[serde(default)]
    pub offset: Option<u32>,
}
