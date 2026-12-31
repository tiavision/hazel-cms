//! A collection as a zip archive of Markdown files: `GET …/collections/{collection}/export` and
//! `POST …/import`. The files are those of [`crate::export`] and [`crate::import`]; in a space they are the entries
//! of that space, and who may read them may export them.
//!
//! An archive comes from anyone who may write, so it is never unpacked to disk: it is kept in a file without a name
//! beside the database, and read one file at a time, each up to a limit.

use std::collections::HashMap;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use axum::Json;
use axum::body::Body;
use axum::extract::{Multipart, Path as UrlPath, RawQuery, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use tokio::io::AsyncWriteExt;
use utoipa::ToSchema;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::admin::collection_api;
use crate::auth::{Access, Action};
use crate::error::ApiError;
use crate::export::{ExportError, Output, io};
use crate::import::{Files, ImportChange, ImportError, ImportOptions, ImportProblem, ImportReport, Importer};
use crate::state::AppState;

/// The largest archive that is taken.
pub(crate) const MAX_ARCHIVE: u64 = 2 << 30;
/// What its files may add up to.
const MAX_UNPACKED: u64 = 4 << 30;
const MAX_FILES: usize = 10_000;
/// The largest Markdown file: about what a save through the API takes.
const MAX_TEXT: u64 = 2 << 20;
/// How deep folders go, and with them the tree.
const MAX_DEPTH: usize = 50;
/// The largest list of contents: 10,000 files with long names.
const MAX_CONTENTS: u64 = 16 << 20;

/// What an import did, or with `dry_run` would do.
#[derive(Debug, Serialize, ToSchema)]
pub struct ImportBody {
    pub created: usize,
    pub updated: usize,
    pub unchanged: usize,
    /// Images and other files that were stored.
    pub media: usize,
    /// Every entry that was read, parents first.
    pub entries: Vec<ImportedEntryBody>,
    /// Files that were not imported, and why.
    pub skipped: Vec<ImportProblemBody>,
    /// What else is worth knowing: links to files that are missing, front matter that is not a field.
    pub notes: Vec<ImportProblemBody>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ImportedEntryBody {
    /// The file in the archive; a folder, which gets a page of its own when it has no `index.md`, ends in `/`.
    pub file: String,
    pub title: String,
    /// Trees: the page's path.
    #[schema(nullable)]
    pub path: Option<String>,
    pub change: ImportChangeName,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImportChangeName {
    Created,
    Updated,
    Unchanged,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ImportProblemBody {
    pub file: String,
    pub message: String,
}

/// The multipart form of an import.
#[derive(ToSchema)]
#[allow(dead_code)] // documents the request body only
pub struct ImportUpload {
    /// A zip archive of Markdown files: one that `…/export` made, or a folder of notes such as an Obsidian vault.
    #[schema(value_type = String, format = Binary)]
    file: Vec<u8>,
}

impl From<ImportReport> for ImportBody {
    fn from(r: ImportReport) -> Self {
        let problems = |list: Vec<ImportProblem>| {
            list.into_iter()
                .map(|p| ImportProblemBody {
                    file: p.file,
                    message: p.message,
                })
                .collect()
        };
        Self {
            created: r.created,
            updated: r.updated,
            unchanged: r.unchanged,
            media: r.media,
            entries: r
                .entries
                .into_iter()
                .map(|e| ImportedEntryBody {
                    file: e.file,
                    title: e.title,
                    path: e.path,
                    change: match e.change {
                        ImportChange::Created => ImportChangeName::Created,
                        ImportChange::Updated => ImportChangeName::Updated,
                        ImportChange::Unchanged => ImportChangeName::Unchanged,
                    },
                })
                .collect(),
            skipped: problems(r.skipped),
            notes: problems(r.notes),
        }
    }
}

fn failed(e: impl std::fmt::Display) -> ApiError {
    tracing::error!(error = %e, "an import or export stopped");
    ApiError::internal("the server could not read or write the archive")
}

/// A file without a name, gone once it is closed.
pub(crate) fn scratch_file(state: &AppState) -> std::io::Result<std::fs::File> {
    match state.temp_dir() {
        Some(dir) => tempfile::tempfile_in(dir),
        None => tempfile::tempfile(),
    }
}

pub(crate) fn scratch(state: &AppState) -> Result<std::fs::File, ApiError> {
    scratch_file(state).map_err(failed)
}

// Export ---------------------------------------------------------------------------------------

struct Zip(ZipWriter<BufWriter<std::fs::File>>);

/// `2026-12-26T17:14:18…` as a zip archive has it.
fn zip_time(at: &str) -> Option<zip::DateTime> {
    let n = |r: std::ops::Range<usize>| at.get(r)?.parse::<u16>().ok();
    let small = |r| u8::try_from(n(r)?).ok();
    zip::DateTime::from_date_and_time(
        n(0..4)?,
        small(5..7)?,
        small(8..10)?,
        small(11..13)?,
        small(14..16)?,
        small(17..19)?,
    )
    .ok()
}

impl Output for Zip {
    fn start(&mut self, path: &Path, size: u64, at: Option<&str>) -> Result<(), ExportError> {
        let text = path.extension().is_some_and(|e| e == "md");
        let options = SimpleFileOptions::default()
            // Images and PDFs are compressed already.
            .compression_method(if text {
                CompressionMethod::Deflated
            } else {
                CompressionMethod::Stored
            })
            // (4 GB and more need a longer header)
            .large_file(size >= u64::from(u32::MAX))
            .last_modified_time(at.and_then(zip_time).unwrap_or_default());
        let name: Vec<_> = path.iter().map(|c| c.to_string_lossy()).collect();
        self.0
            .start_file(name.join("/"), options)
            .map_err(|e| io(path)(e.into()))
    }

    fn append(&mut self, path: &Path, bytes: &[u8]) -> Result<(), ExportError> {
        self.0.write_all(bytes).map_err(io(path))
    }
}

pub async fn export_collection(
    State(state): State<AppState>,
    access: Access,
    UrlPath(name): UrlPath<String>,
) -> Result<Response, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    let m = &api.model;
    access.require(Action::Read { collection: &m.name })?;
    let mut zip = Zip(ZipWriter::new(BufWriter::new(scratch(&state)?)));
    crate::export::export_to(&state, &[m], &mut zip).await.map_err(failed)?;
    let mut file = zip
        .0
        .finish()
        .map_err(failed)?
        .into_inner()
        .map_err(|e| failed(e.error()))?;
    let size = file.seek(SeekFrom::End(0)).map_err(failed)?;
    file.rewind().map_err(failed)?;
    let title = match access.space.as_ref().filter(|s| !s.is_home()) {
        Some(s) => state.store().get_space(&s.id).await?.map(|s| s.name),
        None => None,
    };
    let title = crate::media::clean_filename(title.as_deref().unwrap_or(&m.label));
    let body = Body::from_stream(tokio_util::io::ReaderStream::new(tokio::fs::File::from_std(file)));
    let mut res = body.into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/zip"));
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
    h.insert(
        header::CONTENT_DISPOSITION,
        crate::media::content_disposition("attachment", &format!("{title}.zip")),
    );
    Ok(res)
}

// Import ---------------------------------------------------------------------------------------

/// Reads no further than it may: while the archive's list of contents is read, which says itself how long it is.
struct Limited<R> {
    inner: R,
    left: Arc<AtomicU64>,
}

impl<R: Read> Read for Limited<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        let left = self.left.load(Ordering::Relaxed);
        if n as u64 > left {
            return Err(std::io::Error::other("the archive's list of contents is too long"));
        }
        self.left.store(left - n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

impl<R: Seek> Seek for Limited<R> {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(pos)
    }
}

/// The files of an uploaded archive.
struct Archive {
    zip: Mutex<ZipArchive<Limited<BufReader<std::fs::File>>>>,
    /// Where each file is in the archive, by its name below the folder that is imported.
    files: HashMap<String, usize>,
    /// The largest file that is not Markdown.
    max_file: u64,
    /// What may still be unpacked.
    left: AtomicU64,
}

/// The name of a file in an archive, `/`-separated; `None` for one that is not to be read: hidden, what macOS adds, or
/// a name that leads out of the archive.
fn file_name(name: &str) -> Option<String> {
    let name = name.replace('\\', "/");
    let ok = !name.contains('\0')
        && name
            .split('/')
            .all(|s| !s.is_empty() && !s.starts_with('.') && s != "__MACOSX");
    ok.then_some(name)
}

/// Whether `files` are an export of `collection`: every Markdown file in `<collection>/` or `<locale>/<collection>/`.
fn is_export<'a>(files: impl Iterator<Item = &'a str>, collection: &str, locales: &[String]) -> bool {
    files
        .filter(|f| f.ends_with(".md") && !crate::import::is_exported_media(f))
        .all(|f| match f.split_once('/') {
            Some((head, _)) if head == collection => true,
            Some((head, rest)) => {
                locales.iter().any(|l| l == head) && rest.split_once('/').is_some_and(|(c, _)| c == collection)
            }
            None => false,
        })
}

/// The one folder everything is in, as when a folder is zipped. Not one with an `index.md`: that is a page, with its
/// pages below.
fn only_folder<'a>(files: impl Iterator<Item = &'a str> + Clone) -> Option<String> {
    let folder = format!("{}/", files.clone().next()?.split_once('/')?.0);
    let index = format!("{folder}index.md");
    files
        .clone()
        .all(|f| f.starts_with(&folder) && f != index)
        .then_some(folder)
}

impl Archive {
    fn open(file: std::fs::File, max_file: u64) -> Result<Self, ApiError> {
        let invalid = |message: &str| ApiError::plain(StatusCode::BAD_REQUEST, "not_an_archive", message);
        let left = Arc::new(AtomicU64::new(MAX_CONTENTS));
        let reader = Limited {
            inner: BufReader::new(file),
            left: left.clone(),
        };
        let mut zip = ZipArchive::new(reader).map_err(|e| invalid(&format!("this is not a zip archive: {e}")))?;
        left.store(u64::MAX, Ordering::Relaxed);
        if zip.len() > MAX_FILES {
            return Err(ApiError::payload_too_large(format!(
                "the archive has more than {MAX_FILES} files"
            )));
        }
        let mut files = HashMap::new();
        for i in 0..zip.len() {
            let f = zip
                .by_index_raw(i)
                .map_err(|e| invalid(&format!("the archive cannot be read: {e}")))?;
            if f.is_file()
                && let Some(name) = f.name().ok().and_then(|n| file_name(&n))
            {
                files.insert(name, i);
            }
        }
        if !files.keys().any(|f| f.ends_with(".md")) {
            return Err(ApiError::plain(
                StatusCode::BAD_REQUEST,
                "no_markdown",
                "the archive has no Markdown files (`.md`)",
            ));
        }
        Ok(Self {
            zip: Mutex::new(zip),
            files,
            max_file,
            left: AtomicU64::new(MAX_UNPACKED),
        })
    }

    fn list(&self) -> impl Iterator<Item = &str> + Clone {
        self.files.keys().map(String::as_str)
    }

    /// Whether this is an export of the collection. What was zipped as one folder is taken out of it.
    fn enter(&mut self, collection: &str, locales: &[String]) -> bool {
        if is_export(self.list(), collection, locales) {
            return true;
        }
        let Some(folder) = only_folder(self.list()) else {
            return false;
        };
        self.files = std::mem::take(&mut self.files)
            .into_iter()
            .filter_map(|(name, i)| Some((name.strip_prefix(&folder)?.to_owned(), i)))
            .collect();
        is_export(self.list(), collection, locales)
    }

    /// Files too deep in folders, which are left out.
    fn take_deep(&mut self) -> Vec<ImportProblem> {
        let deep = |f: &str| f.matches('/').count() > MAX_DEPTH;
        let mut out: Vec<ImportProblem> = self
            .list()
            .filter(|f| deep(f))
            .map(|f| ImportProblem {
                file: f.to_owned(),
                message: format!("more than {MAX_DEPTH} folders deep"),
            })
            .collect();
        self.files.retain(|f, _| !deep(f));
        out.sort_by(|a, b| a.file.cmp(&b.file));
        out
    }
}

impl Files for Archive {
    fn names(&self) -> Result<Vec<String>, ImportError> {
        let mut names: Vec<String> = self.files.keys().cloned().collect();
        names.sort();
        Ok(names)
    }

    fn read(&self, name: &str) -> std::io::Result<Vec<u8>> {
        let index = *self.files.get(name).ok_or(std::io::ErrorKind::NotFound)?;
        let max = if name.ends_with(".md") { MAX_TEXT } else { self.max_file };
        let left = self.left.load(Ordering::Relaxed);
        let mut zip = self.zip.lock().unwrap_or_else(PoisonError::into_inner);
        let mut bytes = Vec::new();
        // One byte more than it may have tells that it is too large.
        zip.by_index(index)?.take(max.min(left) + 1).read_to_end(&mut bytes)?;
        let size = bytes.len() as u64;
        if size > left {
            return Err(std::io::Error::other("the archive's files are too large together"));
        }
        self.left.store(left - size, Ordering::Relaxed);
        if size > max {
            let mb = max.div_ceil(1 << 20);
            return Err(std::io::Error::other(format!("the file is larger than {mb} MB")));
        }
        Ok(bytes)
    }

    fn size(&self, name: &str) -> std::io::Result<u64> {
        let index = *self.files.get(name).ok_or(std::io::ErrorKind::NotFound)?;
        let mut zip = self.zip.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(zip.by_index_raw(index)?.size())
    }

    fn copy(&self, name: &str, max: u64, to: &mut dyn Write) -> std::io::Result<()> {
        let index = *self.files.get(name).ok_or(std::io::ErrorKind::NotFound)?;
        let left = self.left.load(Ordering::Relaxed);
        let mut zip = self.zip.lock().unwrap_or_else(PoisonError::into_inner);
        // (the size a file has in the list of contents need not be true)
        let size = std::io::copy(&mut zip.by_index(index)?.take(max.min(left) + 1), to)?;
        if size > left {
            return Err(std::io::Error::other("the archive's files are too large together"));
        }
        self.left.store(left - size, Ordering::Relaxed);
        if size > max {
            let mb = max.div_ceil(1 << 20);
            return Err(std::io::Error::other(format!("the file is larger than {mb} MB")));
        }
        Ok(())
    }
}

#[derive(Default)]
struct ImportQuery {
    dry_run: bool,
    publish: bool,
    locale: Option<String>,
}

fn import_query(raw: Option<&str>) -> Result<ImportQuery, ApiError> {
    let pairs: Vec<(String, String)> =
        serde_urlencoded::from_str(raw.unwrap_or("")).map_err(|_| ApiError::bad_request("malformed query string"))?;
    let mut q = ImportQuery::default();
    for (k, v) in pairs {
        let flag = || match v.as_str() {
            "true" => Ok(true),
            "false" => Ok(false),
            _ => Err(ApiError::bad_request(format!("`{k}` is `true` or `false`"))),
        };
        match k.as_str() {
            "dry_run" => q.dry_run = flag()?,
            "publish" => q.publish = flag()?,
            "locale" if !v.is_empty() => q.locale = Some(v),
            _ => {}
        }
    }
    Ok(q)
}

/// The `file` of the form, on disk.
async fn receive(state: &AppState, mut form: Multipart) -> Result<std::fs::File, ApiError> {
    let too_large = || ApiError::payload_too_large(format!("the archive is larger than {} MB", MAX_ARCHIVE >> 20));
    let unread = |e: axum::extract::multipart::MultipartError| match e.status() {
        StatusCode::PAYLOAD_TOO_LARGE => too_large(),
        _ => ApiError::bad_request(format!("not a valid multipart form: {e}")),
    };
    let mut received = None;
    while let Some(mut field) = form.next_field().await.map_err(unread)? {
        if field.name() != Some("file") || received.is_some() {
            return Err(ApiError::bad_request("send one form field, `file`"));
        }
        let mut file = tokio::fs::File::from_std(scratch(state)?);
        let mut size = 0;
        while let Some(chunk) = field.chunk().await.map_err(unread)? {
            size += chunk.len() as u64;
            if size > MAX_ARCHIVE {
                return Err(too_large());
            }
            file.write_all(&chunk).await.map_err(failed)?;
        }
        file.flush().await.map_err(failed)?;
        received = Some(file.into_std().await);
    }
    let mut file = received.ok_or_else(|| ApiError::bad_request("the form has no `file`"))?;
    file.rewind().map_err(failed)?;
    Ok(file)
}

/// Whoever imports changes entries of others and may publish them.
fn may_import(access: &Access, collection: &str) -> Result<(), ApiError> {
    access.require(Action::Create { collection })?;
    access.require(Action::Update { collection, owner: "" })?;
    access.require(Action::Publish { collection })?;
    access.require(Action::UploadMedia)
}

pub async fn import_collection(
    State(state): State<AppState>,
    access: Access,
    UrlPath(name): UrlPath<String>,
    RawQuery(raw): RawQuery,
    form: Result<Multipart, axum::extract::multipart::MultipartRejection>,
) -> Result<Json<ImportBody>, ApiError> {
    let model = collection_api(&state, &access, &name)?.model;
    may_import(&access, &model.name)?;
    let query = import_query(raw.as_deref())?;
    if let Some(l) = query.locale.as_ref().filter(|l| !state.locales().contains(l)) {
        return Err(ApiError::bad_request(format!("`{l}` is not one of the languages")));
    }
    let form = form.map_err(|e| ApiError::bad_request(format!("send a multipart form with a `file`: {e}")))?;
    let file = receive(&state, form).await?;
    // The archive may have taken minutes to arrive: the caller must still be in the space.
    if let Some(s) = &access.space {
        may_import(
            &crate::spaces::enter(&state, &access.outside(), &s.id).await?,
            &model.name,
        )?;
    }
    // On its own, so that it is finished when the caller goes away.
    tokio::spawn(run(state, access, model, query, file))
        .await
        .map_err(failed)?
        .map(Json)
}

async fn run(
    state: AppState,
    access: Access,
    model: Arc<hazel_cms_core::Model>,
    query: ImportQuery,
    file: std::fs::File,
) -> Result<ImportBody, ApiError> {
    let max_file = state.media_settings().max_bytes;
    let mut archive = tokio::task::spawn_blocking(move || Archive::open(file, max_file))
        .await
        .map_err(failed)??;
    let is_export = archive.enter(&model.name, &state.locales());
    let deep = archive.take_deep();
    let options = ImportOptions {
        collection: (!is_export).then(|| model.name.clone()),
        publish: query.publish,
        dry_run: query.dry_run,
        locale: query.locale,
    };
    let importer = Importer {
        by: &access.id,
        by_name: access.name.as_deref(),
        access: Some(&access),
        scope: model.scope().map(str::to_owned),
        models: vec![model.clone()],
        publish_all: true,
    };
    let mut report = match crate::import::import_files(&state, &importer, &archive, &options).await {
        Ok(r) => r,
        Err(ImportError::Store(e)) => return Err(e.into()),
        Err(e @ (ImportError::Io { .. } | ImportError::Invalid(_))) => {
            return Err(ApiError::plain(
                StatusCode::BAD_REQUEST,
                "not_an_archive",
                e.to_string(),
            ));
        }
    };
    report.skipped.extend(deep);
    if !query.dry_run {
        let detail = serde_json::json!({ "created": report.created, "updated": report.updated });
        state
            .audit(&access.id, "entry.import", Some(&model.name), None, Some(detail))
            .await;
    }
    Ok(report.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_in_archives() {
        assert_eq!(file_name("a/b.md").as_deref(), Some("a/b.md"));
        assert_eq!(file_name("a\\b.md").as_deref(), Some("a/b.md"));
        for name in [
            "../a.md",
            "/etc/a.md",
            "a//b.md",
            ".obsidian/app.json",
            "__MACOSX/a.md",
            "a/.hidden.md",
        ] {
            assert_eq!(file_name(name), None, "{name}");
        }
    }

    #[test]
    fn layouts() {
        let locales = ["de".to_owned()];
        let export = |files: &[&str]| is_export(files.iter().copied(), "pages", &locales);
        assert!(export(&[
            "pages/a.md",
            "pages/b/index.md",
            "media/01JFZ8Q4T3V9M2K7XWYH5RB6CD/x.png"
        ]));
        assert!(export(&["de/pages/a.md"]));
        assert!(!export(&["pages/a.md", "b.md"]));
        assert!(!export(&["fr/pages/a.md"]));
        let only = |files: &[&str]| only_folder(files.iter().copied());
        assert_eq!(only(&["Vault/a.md", "Vault/b/c.md"]).as_deref(), Some("Vault/"));
        assert_eq!(only(&["a.md"]), None);
        assert_eq!(only(&["a/x.md", "b/x.md"]), None);
        assert_eq!(only(&["home/index.md", "home/x.md"]), None, "a page and its pages");
        assert_eq!(only(&["home/x.md", "home/index.md"]), None);
    }
}
