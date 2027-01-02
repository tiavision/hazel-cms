//! `hazel-cms export`: published content written out as Markdown files with YAML front matter.
//!
//! One-way, a backup and an escape hatch, not a sync. Layout under the output directory:
//!
//! - `<collection>/<slug>.md` for a flat collection (the id when an entry has no slug);
//! - `<collection>/<path>.md` for a tree page, or `<collection>/<path>/index.md` when it has
//!   published children, or its slug is `index`;
//! - `<singleton>.md` for a singleton;
//! - `media/<id>/<filename>` for every media item a published entry mentions.
//!
//! The body of each file is the model's main Markdown field (`body` if it has one, else its
//! first Markdown field); the other fields go into the front matter. `entry:` links to exported
//! entries, and those to the media, become relative file links; links to anything else are left as
//! they are. A tree page has its place among its siblings as `order`.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use futures_util::StreamExt;
use hazel_cms_core::{Entry, Model, markdown};
use hazel_cms_store::{Content, ListQuery, Media, Sort, SortKey, Source, StoreError};
use serde_json::{Map, Value};

use crate::import::PLACE;
use crate::state::AppState;

/// What [`export`] wrote.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ExportReport {
    pub entries: usize,
    pub media: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("writing {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("encoding front matter: {0}")]
    Yaml(String),
}

/// Where the files are written.
pub(crate) trait Output: Send {
    /// Begins a file. `at` is when the content was last published or, for media, uploaded (RFC 3339).
    fn start(&mut self, path: &Path, size: u64, at: Option<&str>) -> Result<(), ExportError>;
    /// Adds to the file begun last, which is `path`.
    fn append(&mut self, path: &Path, bytes: &[u8]) -> Result<(), ExportError>;

    fn write(&mut self, path: &Path, bytes: &[u8], at: Option<&str>) -> Result<(), ExportError> {
        self.start(path, bytes.len() as u64, at)?;
        self.append(path, bytes)
    }
}

/// A folder of the server.
struct Folder<'a>(&'a Path, Option<std::fs::File>);

impl Output for Folder<'_> {
    fn start(&mut self, path: &Path, _size: u64, _at: Option<&str>) -> Result<(), ExportError> {
        let path = self.0.join(path);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(io(dir))?;
        }
        self.1 = Some(std::fs::File::create(&path).map_err(io(&path))?);
        Ok(())
    }

    fn append(&mut self, path: &Path, bytes: &[u8]) -> Result<(), ExportError> {
        use std::io::Write;
        self.1.as_mut().map_or(Ok(()), |f| f.write_all(bytes)).map_err(io(path))
    }
}

pub(crate) fn io(path: &Path) -> impl FnOnce(std::io::Error) -> ExportError + '_ {
    move |source| ExportError::Io {
        path: path.to_owned(),
        source,
    }
}

/// Every entry of a model, drafts included.
async fn all_entries(state: &AppState, m: &Model) -> Result<Vec<Entry>, StoreError> {
    let mut out = Vec::new();
    let mut after = None;
    loop {
        let page = state
            .store()
            .list_entries(&ListQuery {
                collection: m.key().to_owned(),
                locale: None,
                fallback: None,
                source: Source::Draft,
                content: Content::Whole,
                status: None,
                scheduled: false,
                filters: vec![],
                compares: vec![],
                timeline: None,
                search: None,
                links: None,
                page_types: None,
                parent: None,
                sort: Sort {
                    key: SortKey::Column("created_at".into()),
                    desc: false,
                },
                limit: 100,
                after: after.clone(),
            })
            .await?;
        out.extend(page.items);
        match page.next {
            Some(p) => after = Some(p),
            None => return Ok(out),
        }
    }
}

/// A path segment that is safe as a file name, or `None`.
fn safe_segment(s: &str) -> Option<&str> {
    let ok = !s.is_empty()
        && !s.starts_with('.')
        && !s.contains(['/', '\\', ':', '\0'])
        && Path::new(s).components().all(|c| matches!(c, Component::Normal(_)));
    ok.then_some(s)
}

/// The file (relative to the output directory) a published entry goes to. A localized
/// entry's variants go under a folder per language: `de/pages/…`.
fn file_of(m: &Model, e: &Entry, parents: &HashSet<(String, String)>) -> PathBuf {
    let base = match safe_segment(&e.locale) {
        Some(l) => PathBuf::from(l),
        None => PathBuf::new(),
    };
    if m.is_singleton() {
        return base.join(format!("{}.md", m.name));
    }
    let mut p = base.join(&m.name);
    let md = |p: &mut PathBuf, name: &str| p.push(format!("{name}.md"));
    if let Some(path) = e.published_path.as_deref().filter(|_| m.is_tree()) {
        let segs: Option<Vec<&str>> = path.split('/').map(safe_segment).collect();
        if let Some(segs) = segs {
            let (last, folders) = segs.split_last().expect("a path has a segment");
            p.extend(folders);
            // A page called `index` would take the file of the page it is under.
            if *last == "index" || parents.contains(&(e.locale.clone(), path.to_owned())) {
                p.push(last);
                md(&mut p, "index");
            } else {
                md(&mut p, last);
            }
            return p;
        }
    }
    let name = e.published_slug.as_deref().and_then(safe_segment).unwrap_or(&e.id);
    md(&mut p, name);
    p
}

/// `to` relative to the directory of `from`, with `/` separators.
fn relative(from: &Path, to: &Path) -> String {
    let from: Vec<_> = from.parent().map(|p| p.components().collect()).unwrap_or_default();
    let to: Vec<_> = to.components().collect();
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut parts: Vec<String> = vec!["..".into(); from.len() - common];
    parts.extend(
        to[common..]
            .iter()
            .map(|c| c.as_os_str().to_string_lossy().into_owned()),
    );
    parts.join("/")
}

/// The Markdown field that becomes the file's body.
fn main_field(m: &Model) -> Option<&str> {
    let fields = m.markdown_fields();
    fields.iter().find(|f| **f == "body").or(fields.first()).copied()
}

/// The name a media item is written under: without what some file systems do not allow.
fn media_name(m: &Media) -> String {
    let name: String = m
        .filename
        .chars()
        .map(|c| {
            if c.is_control() || r#"/\:*?"<>|"#.contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    match name.trim_start_matches('.') {
        "" => "file".to_owned(),
        n => n.to_owned(),
    }
}

/// Each page's place among its published siblings, from 1.
fn places(entries: &[(&Model, Entry)]) -> HashMap<String, usize> {
    let mut siblings: HashMap<(&str, &str, Option<&str>), Vec<&Entry>> = HashMap::new();
    for (m, e) in entries.iter().filter(|(m, _)| m.is_tree()) {
        let parent = e.published_parent_id.as_deref();
        siblings.entry((m.key(), &e.locale, parent)).or_default().push(e);
    }
    let mut out = HashMap::new();
    for mut list in siblings.into_values() {
        list.sort_by(|a, b| (&a.position, &a.id).cmp(&(&b.position, &b.id)));
        out.extend(list.iter().enumerate().map(|(i, e)| (e.row_id.clone(), i + 1)));
    }
    out
}

/// Links to exported media (`<base>/media/<id>/<file>`) as relative file links.
fn relative_media(state: &AppState, source: &str, from: &Path, media: &HashMap<String, PathBuf>) -> String {
    let prefix = state.url("/media/");
    let mut out = source.to_owned();
    let mut dests = markdown::link_dests(source);
    dests.sort_by_key(|d| std::cmp::Reverse(d.range.start));
    for d in dests {
        let id = d
            .url
            .strip_prefix(&prefix)
            .and_then(|u| u.split(['/', '?', '#']).next());
        if let Some(to) = id.and_then(|id| media.get(id)) {
            let to = relative(from, to);
            let to: Vec<String> = to.split('/').map(crate::media::percent_encode).collect();
            out.replace_range(d.range, &to.join("/"));
        }
    }
    out
}

/// Writes every published entry of `state`'s models, and the media they mention, under `out`.
pub async fn export(state: &AppState, out: &Path) -> Result<ExportReport, ExportError> {
    std::fs::create_dir_all(out).map_err(io(out))?;
    let models = state.models();
    let models: Vec<&Model> = models.iter().map(|m| m.as_ref()).filter(|m| !m.is_scoped()).collect();
    export_to(state, &models, &mut Folder(out, None)).await
}

/// [`export`] of some models. One that is kept in spaces is bound to the space whose entries to write.
pub(crate) async fn export_to(
    state: &AppState,
    models: &[&Model],
    out: &mut dyn Output,
) -> Result<ExportReport, ExportError> {
    // Published entries and where each goes.
    let mut entries: Vec<(&Model, Entry)> = Vec::new();
    for &m in models {
        for e in all_entries(state, m).await? {
            if e.published.is_some() {
                entries.push((m, e));
            }
        }
    }
    let parents: HashSet<(String, String)> = entries
        .iter()
        .filter_map(|(_, e)| Some((e.locale.clone(), e.published_path.as_deref()?)))
        .filter_map(|(l, p)| p.rsplit_once('/').map(|(parent, _)| (l, parent.to_owned())))
        .flat_map(|(l, p)| {
            // Every ancestor of a published page has children.
            let mut all = vec![(l.clone(), p.clone())];
            let mut cur = p.as_str();
            while let Some((up, _)) = cur.rsplit_once('/') {
                all.push((l.clone(), up.to_owned()));
                cur = up;
            }
            all
        })
        .collect();
    let files: HashMap<(String, String), PathBuf> = entries
        .iter()
        .map(|(m, e)| ((e.id.clone(), e.locale.clone()), file_of(m, e, &parents)))
        .collect();
    // A link goes to the target in the linking page's language, else the default one.
    let default = state.default_locale();
    let target = |id: &str, locale: &str| {
        [locale, default.as_str(), ""]
            .iter()
            .find_map(|l| files.get(&(id.to_owned(), (*l).to_owned())))
    };

    let mut report = ExportReport::default();

    // Media that a published entry mentions (the same rule that makes media public): shared files, and those
    // of the space.
    let mut mentioned = HashSet::new();
    for (_, e) in &entries {
        let data = Value::Object(e.published.clone().unwrap_or_default());
        hazel_cms_core::entry::collect_ids(&data.to_string(), &mut mentioned);
    }
    let mut mentioned: Vec<String> = mentioned.into_iter().collect();
    mentioned.sort();
    let mut media_files: HashMap<String, PathBuf> = HashMap::new();
    if let Some(blobs) = state.blobs() {
        for ids in mentioned.chunks(100) {
            for media in state.store().get_media_many(ids).await? {
                if media.space.is_some() && !models.iter().any(|m| m.scope() == media.space.as_deref()) {
                    continue;
                }
                let size = u64::try_from(media.size).unwrap_or(0);
                let Some(mut bytes) = blobs.read(&media.hash, 0..size).await? else {
                    tracing::warn!(media = %media.id, "media file missing from storage; not exported");
                    continue;
                };
                let path = Path::new("media").join(&media.id).join(media_name(&media));
                out.start(&path, size, Some(&media.created_at))?;
                while let Some(piece) = bytes.next().await {
                    out.append(&path, &piece?)?;
                }
                media_files.insert(media.id, path);
                report.media += 1;
            }
        }
    }

    let places = places(&entries);
    for (m, e) in &entries {
        let file = &files[&(e.id.clone(), e.locale.clone())];
        let mut data: Map<String, Value> = e.published.clone().unwrap_or_default();
        // Markdown fields, and those of block items (which stay in the front matter).
        let spots: Vec<String> = m.markdown_values(&data).into_iter().map(|v| v.pointer).collect();
        for pointer in spots {
            if let Some(Value::String(s)) = crate::wiki::data_at_mut(&mut data, &pointer) {
                *s = markdown::rewrite_entry_refs(s, |r| target(&r.id, &e.locale).map(|to| relative(file, to)));
                *s = relative_media(state, s, file, &media_files);
            }
        }
        let body = main_field(m)
            .and_then(|f| data.remove(f))
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default();
        let mut front = Map::new();
        front.insert("id".into(), Value::String(e.id.clone()));
        if !e.locale.is_empty() {
            front.insert("locale".into(), Value::String(e.locale.clone()));
        }
        if let Some(p) = &e.published_path {
            front.insert("path".into(), Value::String(p.clone()));
        } else if let Some(s) = &e.published_slug {
            front.insert("slug".into(), Value::String(s.clone()));
        }
        if let Some(t) = m.type_or_default(e.published_page_type.as_deref().or(e.page_type.as_deref())) {
            front.insert("type".into(), Value::String(t));
        }
        if let Some(place) = places.get(&e.row_id)
            && !m.fields.iter().any(|f| f.name == PLACE)
        {
            front.insert(PLACE.into(), Value::from(*place));
        }
        if let Some(at) = &e.published_at {
            front.insert("published_at".into(), Value::String(at.clone()));
        }
        front.extend(data);
        let yaml = serde_norway::to_string(&front).map_err(|e| ExportError::Yaml(e.to_string()))?;
        let text = format!(
            "---\n{yaml}---\n\n{body}{}",
            if body.ends_with('\n') { "" } else { "\n" }
        );
        out.write(file, text.as_bytes(), e.published_at.as_deref())?;
        report.entries += 1;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths() {
        let r = |a: &str, b: &str| relative(Path::new(a), Path::new(b));
        assert_eq!(r("pages/a.md", "pages/b.md"), "b.md");
        assert_eq!(r("pages/guides/index.md", "pages/guides/setup.md"), "setup.md");
        assert_eq!(r("pages/guides/setup.md", "pages/about.md"), "../about.md");
        assert_eq!(r("settings.md", "pages/about.md"), "pages/about.md");
    }

    #[test]
    fn unsafe_segments() {
        assert_eq!(safe_segment("setup"), Some("setup"));
        for s in ["", "..", ".hidden", "a/b", "a\\b", "c:"] {
            assert_eq!(safe_segment(s), None, "{s}");
        }
    }
}
