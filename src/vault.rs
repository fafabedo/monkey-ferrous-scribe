use aes_gcm::{Aes256Gcm, KeyInit, aead::Aead};
use base64::Engine;
use object_store::{ObjectStoreExt, aws::AmazonS3Builder, path::Path};
use uuid::Uuid;

use crate::{error::AppError, supabase};

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

pub struct VaultFileRef {
    pub kind: VaultFileKind,
}

pub enum VaultFileKind {
    S3 {
        bucket_name: String,
        path: String,
        access_key: String,
        secret_key: String,
        region: String,
    },
    Local { absolute_path: String },
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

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

pub async fn delete_file(file_ref: &VaultFileRef) -> Result<(), AppError> {
    match &file_ref.kind {
        VaultFileKind::S3 { bucket_name, path, access_key, secret_key, region } => {
            let store = build_s3(bucket_name, access_key, secret_key, region)?;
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

async fn resolve_uri(uri: &str, supabase: &supabase::Client) -> Result<VaultFileRef, AppError> {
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

            let provider_id = bucket_row["provider_id"]
                .as_str()
                .ok_or_else(|| AppError::Vault("vault bucket has no provider_id".into()))?;

            let cred_row = supabase.get_vault_provider_credential(provider_id).await?;

            let enc_key = std::env::var("VAULT_ENCRYPTION_KEY")
                .map_err(|_| AppError::Vault("VAULT_ENCRYPTION_KEY must be set to read S3 vault files".into()))?;

            let access_key = decrypt_credential(
                cred_row["aws_access_key_enc"].as_str()
                    .ok_or_else(|| AppError::Vault("credential has no aws_access_key_enc".into()))?,
                &enc_key,
            )?;

            let secret_key = decrypt_credential(
                cred_row["aws_secret_key_enc"].as_str()
                    .ok_or_else(|| AppError::Vault("credential has no aws_secret_key_enc".into()))?,
                &enc_key,
            )?;

            let region = cred_row["aws_region"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| {
                    std::env::var("AWS_DEFAULT_REGION").unwrap_or_else(|_| "us-east-1".into())
                });

            Ok(VaultFileRef {
                kind: VaultFileKind::S3 {
                    bucket_name,
                    path: path.to_string(),
                    access_key,
                    secret_key,
                    region,
                },
            })
        }
        mount_type => {
            // temp://, queue://, or any processor-local scheme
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
        VaultFileKind::S3 { bucket_name, path, access_key, secret_key, region } => {
            let store = build_s3(bucket_name, access_key, secret_key, region)?;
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

fn build_s3(
    bucket_name: &str,
    access_key: &str,
    secret_key: &str,
    region: &str,
) -> Result<object_store::aws::AmazonS3, AppError> {
    AmazonS3Builder::new()
        .with_bucket_name(bucket_name)
        .with_region(region)
        .with_access_key_id(access_key)
        .with_secret_access_key(secret_key)
        .build()
        .map_err(|e| AppError::S3(e.to_string()))
}

/// AES-256-GCM decryption — matches vault's crypto.rs wire format: `base64(12-byte-nonce || ciphertext)`.
fn decrypt_credential(encrypted_b64: &str, key_hex: &str) -> Result<String, AppError> {
    let key_bytes = hex_decode(key_hex)?;
    let cipher = Aes256Gcm::new_from_slice(&key_bytes)
        .map_err(|e| AppError::Vault(format!("invalid encryption key: {e}")))?;

    let raw = base64::engine::general_purpose::STANDARD
        .decode(encrypted_b64)
        .map_err(|e| AppError::Vault(format!("credential base64 decode failed: {e}")))?;

    if raw.len() < 13 {
        return Err(AppError::Vault("credential value too short to contain nonce".into()));
    }

    let (nonce_bytes, ciphertext) = raw.split_at(12);
    let nonce = aes_gcm::Nonce::from_slice(nonce_bytes);

    let plaintext = cipher
        .decrypt(nonce, ciphertext)
        .map_err(|_| AppError::Vault("credential decryption failed (wrong key or corrupted data)".into()))?;

    String::from_utf8(plaintext)
        .map_err(|e| AppError::Vault(format!("decrypted credential is not UTF-8: {e}")))
}

fn hex_decode(s: &str) -> Result<Vec<u8>, AppError> {
    if s.len() % 2 != 0 {
        return Err(AppError::Vault(format!("VAULT_ENCRYPTION_KEY has odd hex length ({})", s.len())));
    }
    (0..s.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&s[i..i + 2], 16)
                .map_err(|e| AppError::Vault(format!("VAULT_ENCRYPTION_KEY invalid hex at {i}: {e}")))
        })
        .collect()
}
