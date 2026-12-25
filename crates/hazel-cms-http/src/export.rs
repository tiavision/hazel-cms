//! `hazel-cms export`: published content written out as Markdown files with YAML front matter.
//!
//! One-way, a backup and an escape hatch, not a sync. Layout under the output directory:
//!
//! - `<collection>/<slug>.md` for a flat collection (the id when an entry has no slug);
//! - `<collection>/<path>.md` for a tree page, or `<collection>/<path>/index.md` when it has
//!   published children;
//! - `<singleton>.md` for a singleton;
//! - `media/<id>/<filename>` for every media item a published entry mentions.
//!
//! The body of each file is the model's main Markdown field (`body` if it has one, else its
//! first Markdown field); the other fields go into the front matter. `entry:` links to exported
//! entries become relative file links; links to anything else are left as they are.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use hazel_cms_core::{Entry, Model, markdown};
use hazel_cms_store::{ListQuery, MediaQuery, Sort, SortKey, Source, StoreError};
use serde_json::{Map, Value};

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

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> ExportError + '_ {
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
                collection: m.name.clone(),
                locale: None,
                fallback: None,
                source: Source::Draft,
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
    if let Some(path) = e.published_path.as_deref().filter(|_| m.is_tree()) {
        let segs: Option<Vec<&str>> = path.split('/').map(safe_segment).collect();
        if let Some(segs) = segs {
            for s in &segs {
                p.push(s);
            }
            if parents.contains(&(e.locale.clone(), path.to_owned())) {
                p.push("index.md");
            } else {
                p.set_extension("md");
            }
            return p;
        }
    }
    let name = e.published_slug.as_deref().and_then(safe_segment).unwrap_or(&e.id);
    p.push(format!("{name}.md"));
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

/// Writes every published entry of `state`'s models, and the media they mention, under `out`.
pub async fn export(state: &AppState, out: &Path) -> Result<ExportReport, ExportError> {
    std::fs::create_dir_all(out).map_err(io(out))?;
    // Published entries and where each goes.
    let mut entries: Vec<(&Model, Entry)> = Vec::new();
    let models = state.models();
    for m in models.iter().filter(|m| !m.is_scoped()) {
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
    let default = state.default_locale().to_owned();
    let target = |id: &str, locale: &str| {
        [locale, default.as_str(), ""]
            .iter()
            .find_map(|l| files.get(&(id.to_owned(), (*l).to_owned())))
    };

    let mut report = ExportReport::default();
    let mut mentioned = String::new();
    for (m, e) in &entries {
        let file = &files[&(e.id.clone(), e.locale.clone())];
        let mut data: Map<String, Value> = e.published.clone().unwrap_or_default();
        mentioned.push_str(&Value::Object(data.clone()).to_string());
        // Markdown fields, and those of block items (which stay in the front matter).
        let spots: Vec<String> = m.markdown_values(&data).into_iter().map(|v| v.pointer).collect();
        for pointer in spots {
            if let Some(Value::String(s)) = crate::wiki::data_at_mut(&mut data, &pointer) {
                *s = markdown::rewrite_entry_refs(s, |r| target(&r.id, &e.locale).map(|to| relative(file, to)));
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
        if let Some(at) = &e.published_at {
            front.insert("published_at".into(), Value::String(at.clone()));
        }
        front.extend(data);
        let yaml = serde_norway::to_string(&front).map_err(|e| ExportError::Yaml(e.to_string()))?;
        let text = format!(
            "---\n{yaml}---\n\n{body}{}",
            if body.ends_with('\n') { "" } else { "\n" }
        );
        let path = out.join(file);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(io(dir))?;
        }
        std::fs::write(&path, text).map_err(io(&path))?;
        report.entries += 1;
    }

    // Media that a published entry mentions (the same rule that makes media public).
    if let Some(blobs) = state.blobs() {
        let mut before = None;
        loop {
            let page = state
                .store()
                .list_media(&MediaQuery {
                    search: None,
                    mime_prefix: None,
                    created_by: None,
                    scope: None,
                    space: None,
                    published_in: None,
                    space_only: false,
                    limit: 100,
                    before: before.clone(),
                })
                .await?;
            let Some(last) = page.last() else { break };
            before = Some(last.id.clone());
            for media in &page {
                if !mentioned.contains(&media.id) {
                    continue;
                }
                let Some(name) = safe_segment(&media.filename) else {
                    continue;
                };
                let Some(bytes) = blobs.get(&media.hash).await? else {
                    tracing::warn!(media = %media.id, "media file missing from storage; not exported");
                    continue;
                };
                let dir = out.join("media").join(&media.id);
                std::fs::create_dir_all(&dir).map_err(io(&dir))?;
                let path = dir.join(name);
                std::fs::write(&path, &bytes).map_err(io(&path))?;
                report.media += 1;
            }
            if page.len() < 100 {
                break;
            }
        }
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
