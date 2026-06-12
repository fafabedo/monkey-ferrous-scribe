use object_store::{ObjectStore, ObjectStoreExt, aws::AmazonS3Builder, path::Path};

use crate::error::AppError;

pub struct Client {
    store: Box<dyn ObjectStore>,
}

impl Client {
    pub async fn from_env() -> Self {
        let bucket = std::env::var("S3_BUCKET").expect("S3_BUCKET must be set");
        let region = std::env::var("AWS_REGION").unwrap_or_else(|_| "us-east-1".into());

        let profile = std::env::var("AWS_PROFILE").unwrap_or_else(|_| "monkey".into());

        let store = AmazonS3Builder::from_env()
            .with_bucket_name(bucket)
            .with_region(region)
            .with_profile(profile)
            .build()
            .expect("failed to build S3 client");

        Self { store: Box::new(store) }
    }

    /// Download an object from S3 and return its bytes.
    pub async fn fetch(&self, key: &str) -> Result<Vec<u8>, AppError> {
        let path = Path::from(key);
        let result = self.store
            .get(&path)
            .await
            .map_err(|e| AppError::S3(e.to_string()))?;

        let bytes = result
            .bytes()
            .await
            .map_err(|e| AppError::S3(e.to_string()))?;

        Ok(bytes.to_vec())
    }

    /// Delete an object from S3 (called by GC after job completion).
    pub async fn delete(&self, key: &str) -> Result<(), AppError> {
        let path = Path::from(key);
        self.store
            .delete(&path)
            .await
            .map_err(|e| AppError::S3(e.to_string()))
    }
}
