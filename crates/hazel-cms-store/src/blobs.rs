//! Where media bytes live: a directory on disk, or an S3 bucket (S3-compatible stores included).
//! Either way a file is stored under its SHA-256 (`ab/cd/<hash>`), so the same bytes are stored
//! once however often they are uploaded.

use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use bytes::Bytes;
use futures_util::stream::{self, BoxStream, StreamExt};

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

/// A file as it is read, piece by piece.
pub type BlobStream = BoxStream<'static, Result<Bytes>>;

/// A file is read from disk, and sent on, in pieces of this size.
const PIECE: usize = 64 << 10;

/// Stores file bytes by their SHA-256.
#[async_trait]
pub trait BlobStore: Send + Sync + 'static {
    /// Stores `bytes` under `hash` (the caller computed it). Storing the same hash again is a
    /// no-op.
    async fn put(&self, hash: &str, bytes: Bytes) -> Result<()>;
    async fn get(&self, hash: &str) -> Result<Option<Bytes>>;
    /// [`put`](Self::put) of a file on disk, however large, read from its start. A store that does not say how reads
    /// it into memory.
    async fn put_file(&self, hash: &str, file: std::fs::File) -> Result<()> {
        let bytes = blocking(move || {
            let (mut file, mut bytes) = (file, Vec::new());
            file.rewind()?;
            file.read_to_end(&mut bytes)?;
            Ok(bytes)
        })
        .await?;
        self.put(hash, bytes.into()).await
    }
    /// The bytes in `range`, which lies within the file, piece by piece as they are asked for. A store that does not say
    /// how reads the file into memory.
    async fn read(&self, hash: &str, range: Range<u64>) -> Result<Option<BlobStream>> {
        let Some(mut bytes) = self.get(hash).await? else {
            return Ok(None);
        };
        let at = |n: u64| usize::try_from(n).unwrap_or(usize::MAX).min(bytes.len());
        let (from, to) = (at(range.start), at(range.end));
        bytes = bytes.slice(from..to.max(from));
        Ok(Some(
            stream::iter(std::iter::from_fn(move || {
                (!bytes.is_empty()).then(|| Ok(bytes.split_to(bytes.len().min(PIECE))))
            }))
            .boxed(),
        ))
    }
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

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> std::io::Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| StoreError::Blob(e.to_string()))?
        .map_err(io)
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

    async fn put_file(&self, hash: &str, mut file: std::fs::File) -> Result<()> {
        check_hash(hash)?;
        let path = self.path(hash);
        let tmp = path.with_file_name(format!(".{hash}.{}.tmp", hazel_cms_core::entry::new_id()));
        blocking(move || {
            if path.try_exists()? {
                return Ok(());
            }
            std::fs::create_dir_all(path.parent().expect("a blob path has a parent"))?;
            file.rewind()?;
            let copied = std::fs::File::create(&tmp)
                .and_then(|mut to| std::io::copy(&mut file, &mut to))
                .and_then(|_| std::fs::rename(&tmp, &path));
            if copied.is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
            copied
        })
        .await
    }

    async fn read(&self, hash: &str, range: Range<u64>) -> Result<Option<BlobStream>> {
        check_hash(hash)?;
        let path = self.path(hash);
        let opened = blocking(move || match std::fs::File::open(path) {
            Ok(mut f) => f.seek(SeekFrom::Start(range.start)).map(|_| Some(f)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        })
        .await?;
        let Some(file) = opened else { return Ok(None) };
        let left = range.end.saturating_sub(range.start);
        Ok(Some(
            stream::try_unfold((file, left), |(mut file, left)| async move {
                if left == 0 {
                    return Ok(None);
                }
                let (piece, file) = blocking(move || {
                    let mut piece = Vec::with_capacity(PIECE);
                    (&mut file).take(left.min(PIECE as u64)).read_to_end(&mut piece)?;
                    Ok((piece, file))
                })
                .await?;
                if piece.is_empty() {
                    return Err(StoreError::Blob("a file is shorter than it was".into()));
                }
                let left = left - piece.len() as u64;
                Ok(Some((Bytes::from(piece), (file, left))))
            })
            .boxed(),
        ))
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
        use object_store::ClientConfigKey::{ReadTimeout, Timeout};
        use object_store::aws::AmazonS3ConfigKey::Client;
        let mut b = object_store::aws::AmazonS3Builder::from_env()
            .with_bucket_name(&config.bucket)
            // A large file takes as long as its reader does: 30 seconds are for an answer, or the next piece of one.
            .with_config(Client(ReadTimeout), "30 seconds")
            .with_config(Client(Timeout), "7 days");
        if let Some(r) = &config.region {
            b = b.with_region(r);
        }
        if let Some(e) = &config.endpoint {
            let e = match config.path_style {
                true => e.clone(),
                false => with_bucket(e, &config.bucket),
            };
            b = b.with_allow_http(e.starts_with("http://")).with_endpoint(e);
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

/// The endpoint with the bucket in its host name, where the store looks for it without `path_style`.
#[cfg(feature = "s3")]
fn with_bucket(endpoint: &str, bucket: &str) -> String {
    match endpoint.split_once("://") {
        Some((scheme, host)) if !host.starts_with(&format!("{bucket}.")) => format!("{scheme}://{bucket}.{host}"),
        _ => endpoint.to_owned(),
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

    async fn put_file(&self, hash: &str, mut file: std::fs::File) -> Result<()> {
        use object_store::ObjectStoreExt;
        check_hash(hash)?;
        let path = self.path(hash);
        match self.store.head(&path).await {
            Ok(_) => return Ok(()),
            Err(object_store::Error::NotFound { .. }) => {}
            Err(e) => return Err(s3(e)),
        }
        // (S3 takes parts of 5 MB and more, 10,000 of them)
        const PART: usize = 8 << 20;
        let upload = self.store.put_multipart(&path).await.map_err(s3)?;
        let mut upload = object_store::WriteMultipart::new_with_chunk_size(upload, PART);
        let sent = async {
            file = blocking(move || file.rewind().map(|_| file)).await?;
            loop {
                let (piece, rest) = blocking(move || {
                    let mut piece = Vec::with_capacity(PART);
                    (&mut file).take(PART as u64).read_to_end(&mut piece)?;
                    Ok((piece, file))
                })
                .await?;
                if piece.is_empty() {
                    return Ok(());
                }
                file = rest;
                upload.wait_for_capacity(2).await.map_err(s3)?;
                upload.put(piece.into());
            }
        }
        .await;
        match sent {
            Ok(()) => upload.finish().await.map(|_| ()).map_err(s3),
            Err(e) => {
                let _ = upload.abort().await;
                Err(e)
            }
        }
    }

    async fn read(&self, hash: &str, range: Range<u64>) -> Result<Option<BlobStream>> {
        use object_store::ObjectStore;
        check_hash(hash)?;
        if range.is_empty() {
            return Ok(Some(stream::empty().boxed()));
        }
        let options = object_store::GetOptions::default().with_range(Some(range));
        match self.store.get_opts(&self.path(hash), options).await {
            Ok(r) => Ok(Some(r.into_stream().map(|piece| piece.map_err(s3)).boxed())),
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

#[cfg(all(test, feature = "s3"))]
mod tests {
    use super::*;

    #[test]
    fn the_bucket_is_in_the_host_name_once() {
        let host = "https://media.s3.example.com";
        assert_eq!(with_bucket("https://s3.example.com", "media"), host);
        assert_eq!(with_bucket(host, "media"), host);
        for path_style in [true, false] {
            let config = S3Config {
                bucket: "media".into(),
                endpoint: Some("http://localhost:9000".into()),
                path_style,
                ..S3Config::default()
            };
            assert!(S3BlobStore::new(&config).is_ok());
        }
    }
}
