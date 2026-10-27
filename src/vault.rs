use object_store::{ObjectStoreExt, aws::AmazonS3Builder, path::Path};
use uuid::Uuid;

use crate::{error::AppError, supabase};

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

/// Resolved file reference — kept so the caller can delete the file after use.
pub struct VaultFileRef {
    pub kind: VaultFileKind,
}

pub enum VaultFileKind {
    S3 { bucket_name: String, path: String },
    Local { absolute_path: String },
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Resolves a Vault file record to its raw bytes.
/// Also returns a `VaultFileRef` so the caller can issue a GC delete later.
pub async fn resolve_file_bytes(
    file_id: Uuid,
    supabase: &supabase::Client,
) -> Result<(Vec<u8>, VaultFileRef), AppError> {
    let storage_file = supabase.get_vault_file(file_id).await?;
    let uri = storage_file["uri"]
        .as_str()
        .ok_or_else(|| AppError::Vault("vault file has no uri".into()))?
        .to_string();

    let file_ref = resolve_uri(&uri, supabase).await?;
    let bytes = fetch_bytes(&file_ref).await?;
    Ok((bytes, file_ref))
}

/// Deletes the backing file. Non-fatal — caller should only warn on error.
pub async fn delete_file(file_ref: &VaultFileRef) -> Result<(), AppError> {
    match &file_ref.kind {
        VaultFileKind::S3 { bucket_name, path } => {
            let store = build_s3(bucket_name)?;
            let p = Path::from(path.as_str());
            store.delete(&p).await.map_err(|e| AppError::S3(e.to_string()))
        }
        VaultFileKind::Local { absolute_path } => {
            tokio::fs::remove_file(absolute_path)
                .await
                .map_err(|e| AppError::Io(e.to_string()))
        }
    }
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

async fn resolve_uri(
    uri: &str,
    supabase: &supabase::Client,
) -> Result<VaultFileRef, AppError> {
    let (scheme, rest) = uri
        .split_once("://")
        .ok_or_else(|| AppError::Vault(format!("invalid vault URI: {uri}")))?;

    match scheme {
        "s3" => {
            // s3://bucket-slug/path/to/file.csv
            let (bucket_slug, path) = rest
                .split_once('/')
                .ok_or_else(|| AppError::Vault(format!("invalid s3 URI: {uri}")))?;

            let bucket_row = supabase.get_vault_bucket(bucket_slug).await?;
            let bucket_name = bucket_row["s3_bucket_name"]
                .as_str()
                .ok_or_else(|| AppError::Vault("vault bucket has no s3_bucket_name".into()))?
                .to_string();

            Ok(VaultFileRef {
                kind: VaultFileKind::S3 {
                    bucket_name,
                    path: path.to_string(),
                },
            })
        }
        mount_type => {
            // temp://, queue://, or any custom processor-local scheme
            let processor_slug = std::env::var("PROCESSOR_ID")
                .map_err(|_| AppError::Vault("PROCESSOR_ID must be set for local mount resolution".into()))?;

            let processor = supabase.get_processor_by_slug(&processor_slug).await?;
            let processor_id = processor["id"]
                .as_i64()
                .ok_or_else(|| AppError::Vault("processor record has no id".into()))?;

            let mount = supabase.get_vault_mount(processor_id, mount_type).await?;
            let local_base = mount["local_path"]
                .as_str()
                .ok_or_else(|| AppError::Vault("vault mount has no local_path".into()))?
                .trim_end_matches('/');

            Ok(VaultFileRef {
                kind: VaultFileKind::Local {
                    absolute_path: format!("{local_base}/{rest}"),
                },
            })
        }
    }
}

async fn fetch_bytes(file_ref: &VaultFileRef) -> Result<Vec<u8>, AppError> {
    match &file_ref.kind {
        VaultFileKind::S3 { bucket_name, path } => {
            let store = build_s3(bucket_name)?;
            let p = Path::from(path.as_str());
            let result = store.get(&p).await.map_err(|e| AppError::S3(e.to_string()))?;
            let bytes = result.bytes().await.map_err(|e| AppError::S3(e.to_string()))?;
            Ok(bytes.to_vec())
        }
        VaultFileKind::Local { absolute_path } => {
            tokio::fs::read(absolute_path)
                .await
                .map_err(|e| AppError::Io(e.to_string()))
        }
    }
}

fn build_s3(bucket_name: &str) -> Result<object_store::aws::AmazonS3, AppError> {
    let region = std::env::var("AWS_REGION").unwrap_or_else(|_| "us-east-1".into());

    AmazonS3Builder::from_env()
        .with_bucket_name(bucket_name)
        .with_region(region)
        .build()
        .map_err(|e| AppError::S3(e.to_string()))
}
