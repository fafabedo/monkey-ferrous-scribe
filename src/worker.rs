use std::sync::Arc;

use serde_json::json;
use tokio::sync::mpsc;

use crate::{
    error::AppError,
    models::{CsvRow, ImportJob, JobStatus, MigrationEntry, MigrationOp},
    supabase,
    vault,
};

pub struct JobMessage {
    pub job: ImportJob,
    /// CSV bytes carried directly — bypasses vault lookup when set.
    pub direct_bytes: Option<Vec<u8>>,
}

pub async fn run_worker(
    mut rx: mpsc::Receiver<JobMessage>,
    supabase: Arc<supabase::Client>,
) {
    while let Some(msg) = rx.recv().await {
        let job = msg.job;
        tracing::info!(job_id = %job.id, "processing import job");

        if let Err(e) = process_job(job.clone(), &supabase, msg.direct_bytes).await {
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
    direct_bytes: Option<Vec<u8>>,
) -> Result<(), AppError> {
    supabase.update_job_status(job.id, &JobStatus::Processing, 0, None, None).await?;

    let (bytes, file_ref) = if let Some(b) = direct_bytes {
        (b, None)
    } else {
        let (b, r) = vault::resolve_file_bytes(job.storage_file_id, supabase).await?;
        (b, Some(r))
    };

    let rows = parse_csv(bytes.as_ref())?;
    let total = rows.len() as i32;
    supabase.update_job_status(job.id, &JobStatus::Processing, 0, Some(total), None).await?;

    // Resolve space UUID → bigint ID once; shared by all rows.
    let space_bigint_id = supabase.get_space_bigint_id(job.space_id).await?;

    let mut log: Vec<MigrationEntry> = Vec::with_capacity(rows.len());

    for (i, row) in rows.into_iter().enumerate() {
        match process_video_row(&row, space_bigint_id, job.space_id, supabase).await {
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

    if let Some(ref r) = file_ref {
        if let Err(e) = vault::delete_file(r).await {
            tracing::warn!(job_id = %job.id, error = %e, "vault GC delete failed; file remains in storage");
        }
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
    space_uuid: uuid::Uuid,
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

    let requested_release = row.released_at.as_deref().and_then(parse_release_timestamp);

    // Pack media URLs into video.media jsonb.
    {
        let mut media = serde_json::Map::new();
        if let Some(v) = &row.media_original  { media.insert("original".into(),  json!(v)); }
        if let Some(v) = &row.media_thumbnail { media.insert("thumbnail".into(), json!(v)); }
        if let Some(v) = &row.media_preview   { media.insert("preview".into(),   json!(v)); }
        if !media.is_empty() {
            fields["media"] = serde_json::Value::Object(media);
        }
    }

    // --- Upsert video ---
    // CSV exports may put video.uuid in `id`; honor it as a fallback match key.
    let requested_video_uuid = row.uuid.or_else(|| {
        row.id.as_deref().and_then(|id| uuid::Uuid::parse_str(id.trim()).ok())
    });
    let (video_bigint_id, video_uuid, op, previous) = match requested_video_uuid {
        Some(uuid) => {
            let uuid_str = uuid.to_string();
            match supabase.find_video_by_uuid(&uuid_str, space_bigint_id).await? {
                Some((existing_id, existing_row)) => {
                    let mut update_body = fields.clone();
                    update_body.as_object_mut().unwrap().remove("space_id");
                    let released_at = requested_release
                        .or_else(|| existing_row["released_at"].as_str().and_then(parse_release_timestamp))
                        .unwrap_or_else(chrono::Utc::now);
                    let slug_source = row.slug.as_deref()
                        .or_else(|| existing_row["slug"].as_str())
                        .or(row.title.as_deref())
                        .or_else(|| existing_row["title"].as_str())
                        .unwrap_or("untitled");
                    update_body["video_key"] = json!(standard_video_key(space_uuid, released_at, slug_source, uuid));
                    supabase.update_video(&uuid_str, space_bigint_id, update_body).await?;
                    (existing_id, uuid_str, MigrationOp::Update, Some(existing_row))
                }
                None => {
                    fields["uuid"] = json!(uuid.to_string());
                    let released_at = requested_release.unwrap_or_else(chrono::Utc::now);
                    if row.released_at.is_none() {
                        fields["released_at"] = json!(released_at.naive_utc());
                    }
                    fields["video_key"] = json!(standard_video_key(
                        space_uuid,
                        released_at,
                        row.slug.as_deref().or(row.title.as_deref()).unwrap_or("untitled"),
                        uuid,
                    ));
                    let (id, new_uuid) = supabase.insert_video(fields).await?;
                    (id, new_uuid, MigrationOp::Insert, None)
                }
            }
        }
        None => {
            let video_uuid = uuid::Uuid::new_v4();
            fields["uuid"] = json!(video_uuid.to_string());
            let released_at = requested_release.unwrap_or_else(chrono::Utc::now);
            if row.released_at.is_none() {
                fields["released_at"] = json!(released_at.naive_utc());
            }
            fields["video_key"] = json!(standard_video_key(
                space_uuid,
                released_at,
                row.slug.as_deref().or(row.title.as_deref()).unwrap_or("untitled"),
                video_uuid,
            ));
            let (id, new_uuid) = supabase.insert_video(fields).await?;
            (id, new_uuid, MigrationOp::Insert, None)
        }
    };

    // --- Junction rows ---
    supabase.replace_video_performers(video_bigint_id, &performer_ids).await?;
    supabase.replace_video_tags(video_bigint_id, &tag_ids).await?;

    // --- Video resource ---
    if let Some(source_resource) = row.resource_raw.as_deref().or(row.resource.as_deref()) {
        let (resource, mime) = normalize_resource(row.mime.as_deref(), source_resource)?;
        let rt = if matches!(mime.as_str(), "embed" | "youtube" | "vimeo") { "embed" } else { "full" };
        let width  = row.width.as_deref().and_then(|s| s.parse::<i64>().ok());
        let height = row.height.as_deref().and_then(|s| s.parse::<i64>().ok());
        supabase.upsert_video_resource(
            video_bigint_id,
            &resource,
            source_resource,
            rt,
            &mime,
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

fn standard_video_key(
    space_uuid: uuid::Uuid,
    released_at: chrono::DateTime<chrono::Utc>,
    slug_source: &str,
    video_uuid: uuid::Uuid,
) -> String {
    let slug = slugify(slug_source);
    let slug_hash = fnv1a_64(slug.as_bytes());
    let space_short = space_uuid.to_string()[..8].to_string();
    let video_uuid_first_segment = video_uuid.to_string().split('-').next().unwrap_or_default().to_string();
    format!("{space_short}::{}::{slug_hash:016x}::{video_uuid_first_segment}", released_at.timestamp())
}

fn slugify(raw: &str) -> String {
    let mut slug = String::new();
    let mut previous_separator = false;
    for ch in raw.chars().flat_map(char::to_lowercase) {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch);
            previous_separator = false;
        } else if !previous_separator && !slug.is_empty() {
            slug.push('-');
            previous_separator = true;
        }
    }
    while slug.ends_with('-') { slug.pop(); }
    slug
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn parse_release_timestamp(raw: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(raw) {
        return Some(dt.with_timezone(&chrono::Utc));
    }
    for format in ["%Y-%m-%d", "%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S"] {
        if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(raw, format) {
            return Some(dt.and_utc());
        }
        if let Ok(date) = chrono::NaiveDate::parse_from_str(raw, format) {
            return date.and_hms_opt(0, 0, 0).map(|dt| dt.and_utc());
        }
    }
    None
}

fn normalize_resource(explicit_mime: Option<&str>, resource: &str) -> Result<(String, String), AppError> {
    let lower = resource.to_ascii_lowercase();
    let youtube = explicit_mime == Some("youtube")
        || ["youtube.com", "youtube-nocookie.com", "youtu.be"].iter().any(|host| lower.contains(host));
    let vimeo = explicit_mime == Some("vimeo") || lower.contains("vimeo.com");

    if youtube {
        let id = extract_youtube_id(resource)
            .or_else(|| (explicit_mime == Some("youtube")).then(|| valid_video_id(resource)).flatten())
            .ok_or_else(|| {
            AppError::Internal("could not extract YouTube video ID from resource".into())
        })?;
        return Ok((format!("https://www.youtube.com/embed/{id}"), "youtube".into()));
    }
    if vimeo {
        let id = extract_vimeo_id(resource)
            .or_else(|| (explicit_mime == Some("vimeo")).then(|| {
                resource.chars().all(|c| c.is_ascii_digit()).then(|| resource.to_string())
            }).flatten())
            .ok_or_else(|| {
            AppError::Internal("could not extract Vimeo video ID from resource".into())
        })?;
        return Ok((format!("https://player.vimeo.com/video/{id}"), "vimeo".into()));
    }

    let mime = explicit_mime.unwrap_or_else(|| {
        if lower.contains("<iframe") || lower.contains("<embed") { "embed" }
        else if lower.contains(".m3u8") { "hls" }
        else if lower.contains(".mkv") { "mkv" }
        else { "mp4" }
    });
    match mime {
        "embed" | "mp4" | "mkv" | "hls" => Ok((resource.to_string(), mime.to_string())),
        _ => Err(AppError::Internal(format!("invalid mime '{mime}'; expected youtube, vimeo, embed, mp4, mkv, or hls"))),
    }
}

fn extract_youtube_id(resource: &str) -> Option<String> {
    let tail = url_tail_after_host(resource, &["youtube-nocookie.com", "youtube.com", "youtu.be"])?;
    let path_and_query = tail.trim_start_matches('/');
    if let Some(query) = path_and_query.split_once('?').map(|(_, q)| q) {
        if let Some(id) = query.split('&').find_map(|part| {
            let (key, value) = part.split_once('=')?;
            (key == "v").then_some(value)
        }) {
            return valid_video_id(id);
        }
    }
    let mut segments = path_and_query.split(['/', '?', '#']).filter(|s| !s.is_empty());
    let first = segments.next()?;
    let id = match first {
        "embed" | "shorts" | "live" | "v" => segments.next()?,
        "watch" => return None,
        _ => first,
    };
    valid_video_id(id)
}

fn extract_vimeo_id(resource: &str) -> Option<String> {
    let tail = url_tail_after_host(resource, &["vimeo.com"])?;
    tail.trim_matches(['/', '"', '\'', '>', ' '])
        .split(['/', '?', '#'])
        .find(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
        .map(str::to_string)
}

fn url_tail_after_host<'a>(resource: &'a str, hosts: &[&str]) -> Option<&'a str> {
    let lower = resource.to_ascii_lowercase();
    let (index, host) = hosts.iter()
        .filter_map(|host| lower.find(host).map(|index| (index, *host)))
        .min_by_key(|(index, _)| *index)?;
    let start = index + host.len();
    let end = resource[start..].find(|c: char| c == '"' || c == '\'' || c == '>' || c.is_whitespace())
        .map(|offset| start + offset)
        .unwrap_or(resource.len());
    Some(&resource[start..end])
}

fn valid_video_id(id: &str) -> Option<String> {
    let id = id.trim_end_matches(['/', '?', '#']);
    (!id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        .then(|| id.to_string())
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
