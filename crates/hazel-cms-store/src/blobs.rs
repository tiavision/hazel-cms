//! Where media bytes live: a directory on disk, or an S3 bucket (S3-compatible stores included).
//! Either way a file is stored under its SHA-256 (`ab/cd/<hash>`), so the same bytes are stored
//! once however often they are uploaded.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use bytes::Bytes;

use crate::{Result, StoreError};

/// The path of a blob below the store's root: `ab/cd/<hash>`.
pub fn blob_key(hash: &str) -> String {
    format!("{}/{}/{hash}", &hash[..2], &hash[2..4])
}

fn check_hash(hash: &str) -> Result<()> {
    if hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        Ok(())
    } else {
        Err(StoreError::Blob(format!("`{hash}` is not a SHA-256 in hex")))
    }
}

/// Stores file bytes by their SHA-256.
#[async_trait]
pub trait BlobStore: Send + Sync + 'static {
    /// Stores `bytes` under `hash` (the caller computed it). Storing the same hash again is a
    /// no-op.
    async fn put(&self, hash: &str, bytes: Bytes) -> Result<()>;
    async fn get(&self, hash: &str) -> Result<Option<Bytes>>;
    /// Removes the blob; a missing one is not an error.
    async fn delete(&self, hash: &str) -> Result<()>;
}

/// Blobs in a local directory.
#[derive(Debug, Clone)]
pub struct FsBlobStore {
    root: PathBuf,
}

impl FsBlobStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn path(&self, hash: &str) -> PathBuf {
        self.root.join(blob_key(hash))
    }
}

fn io(e: std::io::Error) -> StoreError {
    StoreError::Blob(e.to_string())
}

#[async_trait]
impl BlobStore for FsBlobStore {
    async fn put(&self, hash: &str, bytes: Bytes) -> Result<()> {
        check_hash(hash)?;
        let path = self.path(hash);
        if tokio::fs::try_exists(&path).await.map_err(io)? {
            return Ok(());
        }
        let dir = path.parent().expect("a blob path has a parent");
        tokio::fs::create_dir_all(dir).await.map_err(io)?;
        // Write beside it, then rename: a reader never sees half a file.
        let tmp = dir.join(format!(".{hash}.{}.tmp", hazel_cms_core::entry::new_id()));
        tokio::fs::write(&tmp, &bytes).await.map_err(io)?;
        if let Err(e) = tokio::fs::rename(&tmp, &path).await {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(io(e));
        }
        Ok(())
    }

    async fn get(&self, hash: &str) -> Result<Option<Bytes>> {
        check_hash(hash)?;
        match tokio::fs::read(self.path(hash)).await {
            Ok(b) => Ok(Some(b.into())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io(e)),
        }
    }

    async fn delete(&self, hash: &str) -> Result<()> {
        check_hash(hash)?;
        match tokio::fs::remove_file(self.path(hash)).await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io(e)),
        }
    }
}

/// Where an S3 bucket is. Credentials not given here come from the usual `AWS_*` environment
/// variables.
#[cfg(feature = "s3")]
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct S3Config {
    pub bucket: String,
    /// e.g. `eu-central-1`. Most S3-compatible stores accept any value.
    pub region: Option<String>,
    /// For S3-compatible stores, e.g. `https://s3.example.com` or `http://localhost:9000`.
    pub endpoint: Option<String>,
    /// A folder in the bucket, e.g. `cms/media`.
    pub prefix: Option<String>,
    pub access_key_id: Option<String>,
    pub secret_access_key: Option<String>,
    /// Bucket in the path (`endpoint/bucket/key`) rather than the host name. Needed by many
    /// S3-compatible stores.
    pub path_style: bool,
}

/// Blobs in an S3 bucket.
#[cfg(feature = "s3")]
pub struct S3BlobStore {
    store: object_store::aws::AmazonS3,
    prefix: String,
}

#[cfg(feature = "s3")]
impl S3BlobStore {
    pub fn new(config: &S3Config) -> Result<Self> {
        let mut b = object_store::aws::AmazonS3Builder::from_env().with_bucket_name(&config.bucket);
        if let Some(r) = &config.region {
            b = b.with_region(r);
        }
        if let Some(e) = &config.endpoint {
            b = b.with_endpoint(e).with_allow_http(e.starts_with("http://"));
        }
        if let Some(k) = &config.access_key_id {
            b = b.with_access_key_id(k);
        }
        if let Some(s) = &config.secret_access_key {
            b = b.with_secret_access_key(s);
        }
        b = b.with_virtual_hosted_style_request(!config.path_style);
        let store = b.build().map_err(|e| StoreError::Blob(e.to_string()))?;
        let prefix = config
            .prefix
            .as_deref()
            .map(|p| p.trim_matches('/'))
            .filter(|p| !p.is_empty())
            .map(|p| format!("{p}/"))
            .unwrap_or_default();
        Ok(Self { store, prefix })
    }

    fn path(&self, hash: &str) -> object_store::path::Path {
        object_store::path::Path::from(format!("{}{}", self.prefix, blob_key(hash)))
    }
}

#[cfg(feature = "s3")]
fn s3(e: object_store::Error) -> StoreError {
    StoreError::Blob(e.to_string())
}

#[cfg(feature = "s3")]
#[async_trait]
impl BlobStore for S3BlobStore {
    async fn put(&self, hash: &str, bytes: Bytes) -> Result<()> {
        use object_store::ObjectStoreExt;
        check_hash(hash)?;
        let path = self.path(hash);
        match self.store.head(&path).await {
            Ok(_) => return Ok(()),
            Err(object_store::Error::NotFound { .. }) => {}
            Err(e) => return Err(s3(e)),
        }
        self.store.put(&path, bytes.into()).await.map_err(s3)?;
        Ok(())
    }

    async fn get(&self, hash: &str) -> Result<Option<Bytes>> {
        use object_store::ObjectStoreExt;
        check_hash(hash)?;
        match self.store.get(&self.path(hash)).await {
            Ok(r) => Ok(Some(r.bytes().await.map_err(s3)?)),
            Err(object_store::Error::NotFound { .. }) => Ok(None),
            Err(e) => Err(s3(e)),
        }
    }

    async fn delete(&self, hash: &str) -> Result<()> {
        use object_store::ObjectStoreExt;
        check_hash(hash)?;
        match self.store.delete(&self.path(hash)).await {
            Ok(()) | Err(object_store::Error::NotFound { .. }) => Ok(()),
            Err(e) => Err(s3(e)),
        }
    }
}
