//! `hazel-cms import`: Markdown files with YAML front matter read into the CMS, the other half of
//! [`export`](crate::export). One-way, like export; together they round-trip.
//!
//! Reads the export layout: `<collection>/<path>.md`, `<collection>/<path>/index.md` for a tree
//! page with children, `<singleton>.md`, and `media/<id>/<file>`. With
//! [`ImportOptions::collection`], the whole folder is one collection instead (a folder of notes,
//! an Obsidian vault).
//!
//! - Front matter: `id`, `path`, `type`, `order` and `published_at` are system keys; the rest are fields.
//!   Keys that are not fields of the model are ignored (and reported). The body goes into the
//!   model's main Markdown field.
//! - An `id` that exists updates that entry; an unknown `id` creates the entry with it. A file
//!   without one updates the entry at its path (trees) or slug (collections), else creates one.
//!   In a folder of notes, an `id` of another shape is another program's and means nothing.
//! - Folders are the tree: `guides/index.md` is the `guides` page and `guides/setup.md` its
//!   child; a folder without `index.md` gets a page titled from the folder name.
//! - `order` is a new tree page's place among its siblings; pages without it come after, by name.
//! - Every entry gets its id before anything is written, so relative links to imported `.md`
//!   files and `[[Page]]` links to imported pages become `entry:` links in one pass.
//! - `media/<id>/<file>` is added with that id unless it exists; `![[file.png]]` embeds and
//!   relative image links are uploaded from beside the file and point at the new media.
//! - A file whose content equals the entry's draft changes nothing, so importing an export again
//!   writes nothing.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use hazel_cms_core::{Entry, Model, composed, markdown, slugify};
use hazel_cms_store::{EntryUpdate, Lookup, NewEntry, RevisionMeta, SingletonPut, StoreError};
use serde_json::{Map, Value};

use crate::auth::Access;
use crate::error::ApiError;
use crate::media::{Incoming, Spool};
use crate::state::AppState;

/// How to import.
#[derive(Debug, Clone, Default)]
pub struct ImportOptions {
    /// Read the whole folder into this collection, instead of the export layout.
    pub collection: Option<String>,
    /// Publish the imported entries that carry `published_at` (all of them when no file does).
    pub publish: bool,
    /// Report what would happen without writing anything.
    pub dry_run: bool,
    /// The language of localized entries outside a language folder (default: the default
    /// language). Files under `<locale>/` (as export writes them) are in that language.
    pub locale: Option<String>,
}

/// What [`import`] did (or, in a dry run, would do).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ImportReport {
    pub created: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub published: usize,
    pub media: usize,
    /// Files that were not imported, and why.
    pub skipped: Vec<ImportProblem>,
    /// Things worth knowing that did not stop a file (ignored keys, links left as typed).
    pub notes: Vec<ImportProblem>,
    /// Every entry that was read, parents first, and what became of it.
    pub entries: Vec<ImportedEntry>,
}

/// An entry of an [`ImportReport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedEntry {
    /// The file it was read from, relative to the import folder (a folder that got a page of its own ends in `/`).
    pub file: String,
    pub title: String,
    /// Trees: the page's path.
    pub path: Option<String>,
    pub change: ImportChange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportChange {
    Created,
    Updated,
    Unchanged,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportProblem {
    /// The file, relative to the import folder.
    pub file: String,
    pub message: String,
}

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("reading {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{0}")]
    Invalid(String),
}

/// Who imports, and into what.
pub(crate) struct Importer<'a> {
    /// Recorded as `created_by` / `updated_by`.
    pub by: &'a str,
    /// Their name in the history of the entries.
    pub by_name: Option<&'a str>,
    /// Someone who asked for it through the admin API: only what they may read is linked or used. `None` for the
    /// operator, on the command line.
    pub access: Option<&'a Access>,
    /// The collections that can be imported; those kept in spaces bound to the space.
    pub models: Vec<Arc<Model>>,
    /// The scope of that space. Its entries and files are new ones unless the space has them already: an id in a
    /// file may be that of an entry of another space, or of one that was deleted there.
    pub scope: Option<String>,
    /// Publish every imported entry, not only those that were published when they were exported.
    pub publish_all: bool,
}

/// Where the files are read from.
pub(crate) trait Files: Send + Sync {
    /// Their names, relative and `/`-separated, without hidden ones.
    fn names(&self) -> Result<Vec<String>, ImportError>;
    fn read(&self, name: &str) -> std::io::Result<Vec<u8>>;
    /// About how large a file is.
    fn size(&self, name: &str) -> std::io::Result<u64>;
    /// Writes a file that is too large to be read whole; one over `max` bytes is an error.
    fn copy(&self, name: &str, max: u64, to: &mut dyn std::io::Write) -> std::io::Result<()>;
}

/// A folder of the server.
struct Folder<'a>(&'a Path);

impl Files for Folder<'_> {
    fn names(&self) -> Result<Vec<String>, ImportError> {
        let mut out = Vec::new();
        walk(self.0, self.0, &mut out)?;
        Ok(out)
    }

    fn read(&self, name: &str) -> std::io::Result<Vec<u8>> {
        std::fs::read(self.0.join(name))
    }

    fn size(&self, name: &str) -> std::io::Result<u64> {
        Ok(std::fs::metadata(self.0.join(name))?.len())
    }

    fn copy(&self, name: &str, max: u64, to: &mut dyn std::io::Write) -> std::io::Result<()> {
        use std::io::Read;
        let size = std::io::copy(&mut std::fs::File::open(self.0.join(name))?.take(max + 1), to)?;
        if size > max {
            let mb = max.div_ceil(1 << 20);
            return Err(std::io::Error::other(format!("the file is larger than {mb} MB")));
        }
        Ok(())
    }
}

/// The files with the letters of their names composed ([`composed`]), as links and titles have them.
struct Composed<'a> {
    files: &'a dyn Files,
    names: Vec<String>,
    /// What a file is really called, where that is different.
    real: HashMap<String, String>,
}

impl<'a> Composed<'a> {
    fn new(files: &'a dyn Files) -> Result<Self, ImportError> {
        let mut names = files.names()?;
        let taken: HashSet<String> = names.iter().cloned().collect();
        let mut real = HashMap::new();
        for name in &mut names {
            let Cow::Owned(new) = composed(name) else { continue };
            // Two files that differ in nothing else keep their names.
            if !taken.contains(&new) && !real.contains_key(&new) {
                real.insert(new.clone(), std::mem::replace(name, new));
            }
        }
        Ok(Self { files, names, real })
    }

    fn real<'n>(&'n self, name: &'n str) -> &'n str {
        self.real.get(name).map_or(name, String::as_str)
    }
}

impl Files for Composed<'_> {
    fn names(&self) -> Result<Vec<String>, ImportError> {
        Ok(self.names.clone())
    }

    fn read(&self, name: &str) -> std::io::Result<Vec<u8>> {
        self.files.read(self.real(name))
    }

    fn size(&self, name: &str) -> std::io::Result<u64> {
        self.files.size(self.real(name))
    }

    fn copy(&self, name: &str, max: u64, to: &mut dyn std::io::Write) -> std::io::Result<()> {
        self.files.copy(self.real(name), max, to)
    }
}

/// Media of this run by file: `None` for one that was not stored (a dry run, or a file that is not accepted).
type Uploaded = HashMap<String, Option<hazel_cms_store::Media>>;

/// One entry to write.
struct Planned {
    /// The file it comes from, relative to the import folder (a folder for a made-up page).
    file: String,
    model: usize,
    /// The folder group it belongs to (one per model and language), for tree parents.
    group: usize,
    /// The language variant it writes (`""` for models that are not localized).
    locale: String,
    id: String,
    /// The `id` in the file, when it is not (yet) the entry's.
    file_id: Option<String>,
    /// Trees: the place among its siblings.
    place: Option<i64>,
    existing: Option<Entry>,
    /// Trees: the folder key of the parent page (`guides` for `guides/setup.md`).
    parent_key: Option<String>,
    page_type: Option<String>,
    data: Map<String, Value>,
    published_at: bool,
    /// Trees: the page's path once written (slugs from the root).
    path: Option<String>,
    title: String,
    stem: String,
    /// A page made up for a folder without `index.md`: an existing one is left as it is.
    made_up: bool,
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> ImportError + '_ {
    move |source| ImportError::Io {
        path: path.to_owned(),
        source,
    }
}

/// The message of an API error, with its field errors.
fn describe(e: &ApiError) -> String {
    match e.body.get("errors").and_then(Value::as_array) {
        Some(errs) if !errs.is_empty() => errs
            .iter()
            .map(|x| {
                let path = x["path"].as_str().unwrap_or("");
                let msg = x["message"].as_str().unwrap_or("not valid");
                if path.is_empty() {
                    msg.to_owned()
                } else {
                    format!("{path}: {msg}")
                }
            })
            .collect::<Vec<_>>()
            .join("; "),
        _ => e.body["message"].as_str().unwrap_or("failed").to_owned(),
    }
}

pub(crate) fn valid_id(id: &str) -> bool {
    id.len() == 26
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b.is_ascii_uppercase() && !matches!(b, b'I' | b'L' | b'O' | b'U')))
}

/// Splits `---\nyaml\n---\nbody` into the front matter and the body.
fn split_front_matter(text: &str) -> Result<(Map<String, Value>, String), String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let rest = match text.strip_prefix("---\n").or_else(|| text.strip_prefix("---\r\n")) {
        Some(r) => r,
        None => return Ok((Map::new(), text.to_owned())),
    };
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            let yaml = &rest[..offset];
            let body = &rest[offset + line.len()..];
            let front: Value = if yaml.trim().is_empty() {
                Value::Object(Map::new())
            } else {
                serde_norway::from_str(yaml).map_err(|e| format!("front matter is not valid YAML: {e}"))?
            };
            let Value::Object(front) = front else {
                return Err("front matter must be a mapping".into());
            };
            return Ok((front, body.to_owned()));
        }
        offset += line.len();
    }
    Err("front matter starts with `---` but never ends".into())
}

/// Body text as stored: without the newlines a file ends with.
fn clean_body(body: &str) -> String {
    let body = body.strip_prefix('\n').unwrap_or(body);
    body.trim_end_matches(['\n', '\r']).to_owned()
}

/// A leading `# Title` line: the title, and the body without it.
fn leading_heading(body: &str) -> Option<(String, String)> {
    let first = body.lines().find(|l| !l.trim().is_empty())?;
    let title = first.strip_prefix("# ")?.trim().trim_end_matches('#').trim();
    if title.is_empty() {
        return None;
    }
    let at = body.find(first)?;
    let rest = &body[at + first.len()..];
    Some((title.to_owned(), rest.trim_start_matches(['\n', '\r']).to_owned()))
}

/// A folder or file name as a title: `getting-started` → `Getting started`.
fn title_from_name(name: &str) -> String {
    let words = name.replace(['-', '_'], " ");
    let words = words.trim();
    let mut c = words.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => name.to_owned(),
    }
}

/// `path` with `.`/`..` resolved, `/`-separated; `None` when it leaves the root.
fn normalize(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    Some(parts.join("/"))
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        // (`get`: what follows may be a part of a character)
        if bytes[i] == b'%'
            && let Some(hex) = s.get(i + 1..i + 3)
            && let Ok(b) = u8::from_str_radix(hex, 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_owned())
}

/// Every file under `dir` (relative, `/`-separated), skipping hidden files and folders.
fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), ImportError> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .map_err(io(dir))?
        .collect::<Result<_, _>>()
        .map_err(io(dir))?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = e.path();
        let ft = e.file_type().map_err(io(&path))?;
        if ft.is_dir() {
            walk(root, &path, out)?;
        } else if ft.is_file() {
            let rel = path.strip_prefix(root).unwrap_or(&path);
            let rel: Vec<String> = rel
                .components()
                .filter_map(|c| match c {
                    Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                    _ => None,
                })
                .collect();
            out.push(rel.join("/"));
        }
    }
    Ok(())
}

/// The Markdown field that holds the file's body (as export picks it).
fn main_field(m: &Model) -> Option<&str> {
    let fields = m.markdown_fields();
    fields.iter().find(|f| **f == "body").or(fields.first()).copied()
}

/// Whether two drafts are the same, ignoring the newlines a body ends with.
fn same_data(m: &Model, a: &Map<String, Value>, b: &Map<String, Value>) -> bool {
    let norm = |d: &Map<String, Value>| {
        let mut d = d.clone();
        for f in m.markdown_fields() {
            match d.get(f).and_then(Value::as_str).map(clean_body) {
                Some(s) if s.is_empty() => {
                    d.remove(f);
                }
                Some(s) => {
                    d.insert(f.to_owned(), Value::String(s));
                }
                None => {}
            }
        }
        d
    };
    norm(a) == norm(b)
}

/// Whether a file is a media item as export writes it, `media/<id>/<file>`.
pub(crate) fn is_exported_media(file: &str) -> bool {
    let parts: Vec<&str> = file.split('/').collect();
    matches!(parts[..], ["media", id, _] if valid_id(id))
}

/// Reads `from` into the CMS. See the module docs.
pub async fn import(state: &AppState, from: &Path, opts: &ImportOptions) -> Result<ImportReport, ImportError> {
    if !from.is_dir() {
        return Err(ImportError::Invalid(format!("{} is not a folder", from.display())));
    }
    let importer = Importer {
        by: "import",
        by_name: Some("Import"),
        access: None,
        models: state.models().iter().filter(|m| !m.is_scoped()).cloned().collect(),
        scope: None,
        publish_all: false,
    };
    import_files(state, &importer, &Folder(from), opts).await
}

/// Reads `from` into the collections of `who`.
pub(crate) async fn import_files(
    state: &AppState,
    who: &Importer<'_>,
    from: &dyn Files,
    opts: &ImportOptions,
) -> Result<ImportReport, ImportError> {
    let _guard = state.lock_content().await;
    let models: Vec<&Model> = who.models.iter().map(|m| m.as_ref()).collect();
    let from = &Composed::new(from)?;
    let files = from.names()?;
    let mut report = ImportReport::default();

    // Localized entries outside a language folder are in this language.
    let loose_locale = match &opts.locale {
        Some(l) if state.locales().contains(l) => l.clone(),
        Some(l) => {
            return Err(ImportError::Invalid(format!(
                "`{l}` is not one of the configured languages"
            )));
        }
        None => state.default_locale(),
    };
    let locale_of = |m: &Model, folder: Option<&str>| -> String {
        match (m.localized, folder) {
            (false, _) => String::new(),
            (true, Some(l)) => l.to_owned(),
            (true, None) => loose_locale.clone(),
        }
    };

    // Which files go where: groups of (model index, language, folder prefix, paths inside it).
    let mut groups: Vec<(usize, String, String, Vec<String>)> = Vec::new();
    let group_of = |groups: &mut Vec<(usize, String, String, Vec<String>)>,
                    mi: usize,
                    locale: String,
                    prefix: String| {
        match groups.iter().position(|g| g.0 == mi && g.1 == locale && g.2 == prefix) {
            Some(i) => i,
            None => {
                groups.push((mi, locale, prefix, Vec::new()));
                groups.len() - 1
            }
        }
    };
    let mut singletons: Vec<(usize, String, String)> = Vec::new();
    // In a folder of notes, `media` may be any folder.
    let in_media = |f: &str| {
        if opts.collection.is_some() {
            is_exported_media(f)
        } else {
            f.starts_with("media/")
        }
    };
    if let Some(name) = &opts.collection {
        let i = models
            .iter()
            .position(|m| &m.name == name && !m.is_singleton())
            .ok_or_else(|| ImportError::Invalid(format!("there is no shared collection `{name}`")))?;
        let g = group_of(&mut groups, i, locale_of(models[i], None), String::new());
        groups[g].3 = files
            .iter()
            .filter(|f| f.ends_with(".md") && !in_media(f))
            .cloned()
            .collect();
    } else {
        for f in files.iter().filter(|f| f.ends_with(".md") && !in_media(f)) {
            // Export puts localized entries under a folder per language: de/pages/….
            let (folder, inner) = match f.split_once('/') {
                Some((l, rest)) if state.locales().iter().any(|c| c == l) && !models.iter().any(|m| m.name == l) => {
                    (Some(l), rest)
                }
                _ => (None, f.as_str()),
            };
            let shown_prefix = folder.map(|l| format!("{l}/")).unwrap_or_default();
            let (head, rest) = inner.split_once('/').unwrap_or(("", inner));
            if head.is_empty() {
                let stem = inner.trim_end_matches(".md");
                match models.iter().position(|m| m.name == stem && m.is_singleton()) {
                    Some(i) if folder.is_none() || models[i].localized => {
                        singletons.push((i, f.clone(), locale_of(models[i], folder)))
                    }
                    Some(i) => report.skipped.push(ImportProblem {
                        file: f.clone(),
                        message: format!("{} is not localized, so it has no language folders", models[i].name),
                    }),
                    None => report.skipped.push(ImportProblem {
                        file: f.clone(),
                        message: "not in a collection folder; use --collection to import a plain folder".into(),
                    }),
                }
                continue;
            }
            match models.iter().position(|m| m.name == head && !m.is_singleton()) {
                Some(i) if folder.is_some() && !models[i].localized => report.skipped.push(ImportProblem {
                    file: f.clone(),
                    message: format!("{} is not localized, so it has no language folders", models[i].name),
                }),
                Some(i) => {
                    let g = group_of(
                        &mut groups,
                        i,
                        locale_of(models[i], folder),
                        format!("{shown_prefix}{head}/"),
                    );
                    groups[g].3.push(rest.to_owned());
                }
                None => report.skipped.push(ImportProblem {
                    file: f.clone(),
                    message: format!("`{head}` is not a shared collection"),
                }),
            }
        }
    }

    // Plan every entry: read its file, find the entry it updates, give it an id.
    let mut plan: Vec<Planned> = Vec::new();
    // Trees: folder key → index into `plan`, per group.
    let mut folders: Vec<HashMap<String, usize>> = vec![HashMap::new(); groups.len()];
    for (gi, (mi, locale, prefix, list)) in groups.iter().enumerate() {
        let (mi, prefix) = (*mi, prefix.clone());
        let prefix = |_: usize| prefix.clone();
        let m = models[mi];
        let mut keys: BTreeMap<String, String> = BTreeMap::new(); // folder key → file
        for f in list {
            let key = if m.is_tree() {
                let k = f.trim_end_matches(".md");
                k.strip_suffix("/index")
                    .unwrap_or(if k == "index" { "" } else { k })
                    .to_owned()
            } else {
                f.trim_end_matches(".md").to_owned()
            };
            if !m.is_tree() && key.contains('/') {
                report.skipped.push(ImportProblem {
                    file: format!("{}{f}", prefix(mi)),
                    message: format!("{} is not a tree, so it has no folders", m.name),
                });
                continue;
            }
            if key.is_empty() {
                report.skipped.push(ImportProblem {
                    file: format!("{}{f}", prefix(mi)),
                    message: "a top-level index.md has no page to be; name the file".into(),
                });
                continue;
            }
            if let Some(other) = keys.insert(key.clone(), f.clone()) {
                report.skipped.push(ImportProblem {
                    file: format!("{}{other}", prefix(mi)),
                    message: format!("`{f}` is the same page"),
                });
            }
        }
        // Folders without a page of their own get one.
        if m.is_tree() {
            let parents: Vec<String> = keys
                .keys()
                .flat_map(|k| {
                    let mut out = Vec::new();
                    let mut cur = k.as_str();
                    while let Some((up, _)) = cur.rsplit_once('/') {
                        out.push(up.to_owned());
                        cur = up;
                    }
                    out
                })
                .collect();
            for p in parents {
                keys.entry(p).or_default();
            }
        }
        for (key, f) in keys {
            let shown = if f.is_empty() {
                format!("{}{key}/", prefix(mi))
            } else {
                format!("{}{f}", prefix(mi))
            };
            match plan_entry(
                state,
                who,
                m,
                (mi, gi),
                locale,
                from,
                &prefix(mi),
                &key,
                &f,
                opts.collection.is_some(),
                &mut report,
            )
            .await
            {
                Ok(Some(p)) => {
                    folders[gi].insert(key, plan.len());
                    plan.push(p);
                }
                Ok(None) => {}
                Err(msg) => report.skipped.push(ImportProblem {
                    file: shown,
                    message: msg,
                }),
            }
        }
    }
    for (mi, f, locale) in &singletons {
        let m = models[*mi];
        match plan_entry(
            state,
            who,
            m,
            (*mi, usize::MAX),
            locale,
            from,
            "",
            "",
            f,
            opts.collection.is_some(),
            &mut report,
        )
        .await
        {
            Ok(Some(p)) => plan.push(p),
            Ok(None) => {}
            Err(msg) => report.skipped.push(ImportProblem {
                file: f.clone(),
                message: msg,
            }),
        }
    }

    // Paths and placement in the trees, parents first.
    let mut order: Vec<usize> = (0..plan.len()).collect();
    order.sort_by_key(|&i| {
        let depth = plan[i].parent_key.as_ref().map_or(0, |k| k.matches('/').count() + 1);
        (depth, plan[i].place.unwrap_or(i64::MAX))
    });
    let mut dropped: HashSet<usize> = HashSet::new();
    for &i in &order {
        let m = models[plan[i].model];
        if !m.is_tree() {
            continue;
        }
        let parent = plan[i]
            .parent_key
            .as_ref()
            .and_then(|k| folders[plan[i].group].get(k).copied());
        if parent.is_some_and(|p| dropped.contains(&p)) {
            dropped.insert(i);
            report.skipped.push(ImportProblem {
                file: plan[i].file.clone(),
                message: "its parent page was not imported".into(),
            });
            continue;
        }
        let parent_type = parent.and_then(|p| plan[p].page_type.clone());
        if let Some(t) = &plan[i].page_type
            && !m.may_place(parent_type.as_deref(), t)
        {
            dropped.insert(i);
            let label = |t: &str| m.page_type(t).map_or(t.to_owned(), |x| x.label.clone());
            report.skipped.push(ImportProblem {
                file: plan[i].file.clone(),
                message: match &parent_type {
                    None => format!("a {} cannot be a top-level page", label(t)),
                    Some(p) => format!("a {} cannot go under a {}", label(t), label(p)),
                },
            });
            continue;
        }
        let slug = m
            .slug_field
            .as_ref()
            .and_then(|f| plan[i].data.get(f))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let path = match parent.and_then(|p| plan[p].path.clone()) {
            Some(pp) => format!("{pp}/{slug}"),
            None => slug,
        };
        plan[i].path = Some(path);
    }

    // Files without an id update the entry already at their path (trees) or slug.
    for &i in &order {
        if dropped.contains(&i) || plan[i].existing.is_some() || !plan[i].id.is_empty() {
            continue;
        }
        let m = models[plan[i].model];
        let locale = plan[i].locale.clone();
        let found = if let Some(p) = &plan[i].path {
            state.store().get_entry(m.key(), &locale, Lookup::Path(p)).await?
        } else if m.is_singleton() {
            state.store().get_entry(m.key(), &locale, Lookup::Singleton).await?
        } else {
            let slug = m
                .slug_field
                .as_ref()
                .and_then(|f| plan[i].data.get(f))
                .and_then(Value::as_str);
            match slug {
                Some(s) => state.store().get_entry(m.key(), &locale, Lookup::Slug(s)).await?,
                None => None,
            }
        };
        match found {
            Some(e) => {
                plan[i].id = e.id.clone();
                plan[i].existing = Some(e);
            }
            None => plan[i].id = hazel_cms_core::entry::new_id(),
        }
    }

    // What a file calls an entry or a media item that has another id here.
    let mut renamed: HashMap<String, String> = plan
        .iter()
        .filter_map(|p| Some((p.file_id.clone()?, p.id.clone())))
        .filter(|(old, new)| old != new)
        .collect();

    // Media from media/<id>/<file>.
    let mut uploaded: Uploaded = HashMap::new();
    let mut media_ids: HashSet<String> = HashSet::new();
    for f in files.iter().filter(|f| in_media(f)) {
        let parts: Vec<&str> = f.split('/').collect();
        let [_, id, name] = parts[..] else {
            report.notes.push(ImportProblem {
                file: f.clone(),
                message: "media files go in media/<id>/<file>; ignored".into(),
            });
            continue;
        };
        if !valid_id(id) || media_ids.contains(id) {
            continue;
        }
        media_ids.insert(id.to_owned());
        let known = state.store().get_media(id).await?;
        if let Some(m) = known.filter(|m| m.space.is_none() || m.space == who.scope)
            && (m.space == who.scope || may_use(state, who, &m).await)
        {
            if !opts.dry_run {
                still_wanted(state, &m).await?;
            }
            uploaded.insert(f.clone(), Some(m));
            continue;
        }
        if who.scope.is_some() {
            if let Some(m) = media_for(state, who, from, f, opts.dry_run, &mut uploaded, &mut report).await? {
                renamed.insert(id.to_owned(), m.id);
            }
            continue;
        }
        if opts.dry_run {
            report.media += 1;
            uploaded.insert(f.clone(), None);
            continue;
        }
        let content = content(state, from, f, false).map_err(io(Path::new(f)))?;
        match add_media(state, who, Some(id.to_owned()), name, content).await {
            Ok(m) => {
                report.media += 1;
                uploaded.insert(f.clone(), Some(m));
            }
            Err(msg) => {
                uploaded.insert(f.clone(), None);
                report.skipped.push(ImportProblem {
                    file: f.clone(),
                    message: msg,
                });
            }
        }
    }

    // Links between imported files, by file and by name.
    let mut by_file: HashMap<String, (String, Option<String>)> = HashMap::new();
    let mut by_name: HashMap<String, Vec<(String, Option<String>)>> = HashMap::new();
    for (i, p) in plan.iter().enumerate() {
        if dropped.contains(&i) {
            continue;
        }
        let m = models[p.model];
        let slug = m
            .slug_field
            .as_ref()
            .and_then(|f| p.data.get(f))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let target = (p.id.clone(), slug);
        if !p.file.ends_with('/') {
            by_file.insert(p.file.clone(), target.clone());
        }
        let dir = p
            .file
            .strip_suffix("index.md")
            .filter(|_| m.is_tree())
            .or_else(|| p.file.strip_suffix('/'));
        if let Some(d) = dir {
            by_file.insert(d.trim_end_matches('/').to_owned(), target.clone());
        }
        let mut names: Vec<String> = vec![composed(&p.title).to_lowercase(), p.stem.to_lowercase()];
        if let Some(path) = &p.path {
            names.push(path.clone());
        }
        names.dedup();
        for n in names {
            let list = by_name.entry(n).or_default();
            if !list.iter().any(|(id, _)| *id == target.0) {
                list.push(target.clone());
            }
        }
    }
    let other_files: HashMap<String, Vec<String>> =
        files
            .iter()
            .filter(|f| !f.ends_with(".md") && !in_media(f))
            .fold(HashMap::new(), |mut acc, f| {
                let name = f.rsplit('/').next().unwrap_or(f).to_lowercase();
                acc.entry(name).or_default().push(f.clone());
                acc
            });
    let all_files: HashSet<&str> = files.iter().map(String::as_str).collect();

    // Write, parents first.
    let any_published = plan.iter().any(|p| p.published_at);
    for &i in &order {
        if dropped.contains(&i) {
            continue;
        }
        let m = models[plan[i].model];
        let file = plan[i].file.clone();
        let dir = file.rsplit_once('/').map_or("", |(d, _)| d).to_owned();
        let dir = if file.ends_with('/') {
            file.trim_end_matches('/')
                .rsplit_once('/')
                .map_or("", |(d, _)| d)
                .to_owned()
        } else {
            dir
        };
        let mut data = plan[i].data.clone();
        if !renamed.is_empty() {
            data.values_mut().for_each(|v| rename_ids(v, &renamed));
        }
        // Markdown fields, and those of block items (from the front matter).
        let spots: Vec<String> = m.markdown_values(&data).into_iter().map(|v| v.pointer).collect();
        for pointer in spots {
            // The text as the file has it: its links name the files by their ids there.
            let Some(Value::String(src)) = crate::wiki::data_at(&plan[i].data, &pointer) else {
                continue;
            };
            let ctx = LinkCtx {
                who,
                from,
                dir: &dir,
                file: &file,
                by_file: &by_file,
                by_name: &by_name,
                other_files: &other_files,
                files: &all_files,
                renamed: &renamed,
            };
            match rewrite_links(state, &ctx, src, opts.dry_run, &mut uploaded, &mut report).await {
                Ok(new) => {
                    if let Some(v) = crate::wiki::data_at_mut(&mut data, &pointer) {
                        *v = Value::String(new);
                    }
                }
                Err(e) => return Err(e),
            }
        }
        let parent_id = if m.is_tree() {
            plan[i]
                .parent_key
                .as_ref()
                .and_then(|k| folders[plan[i].group].get(k))
                .map(|&p| plan[p].id.clone())
        } else {
            None
        };
        let publish = opts.publish && (plan[i].published_at || !any_published || who.publish_all);
        match write_entry(state, who, m, &plan[i], data, parent_id, publish, opts.dry_run).await {
            Ok(outcome) => {
                match outcome.0 {
                    ImportChange::Created => report.created += 1,
                    ImportChange::Updated => report.updated += 1,
                    ImportChange::Unchanged => report.unchanged += 1,
                }
                report.entries.push(ImportedEntry {
                    file,
                    title: plan[i].title.clone(),
                    path: plan[i].path.clone(),
                    change: outcome.0,
                });
                report.published += usize::from(outcome.1);
            }
            Err(msg) => {
                dropped.insert(i);
                report.skipped.push(ImportProblem { file, message: msg });
            }
        }
    }
    Ok(report)
}

/// The place of a tree page among its siblings, in the front matter.
pub(crate) const PLACE: &str = "order";

/// Puts the new id wherever `value` has the old one of an entry or file: relations, media fields, URLs in HTML.
fn rename_ids(value: &mut Value, renamed: &HashMap<String, String>) {
    match value {
        Value::String(s) => {
            if let Cow::Owned(new) = with_new_ids(s, renamed) {
                *s = new;
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| rename_ids(v, renamed)),
        Value::Object(fields) => fields.values_mut().for_each(|v| rename_ids(v, renamed)),
        _ => {}
    }
}

/// `text` with the new id wherever it has an old one. Each is replaced once: a new id may be another entry's old one.
fn with_new_ids<'a>(text: &'a str, renamed: &HashMap<String, String>) -> Cow<'a, str> {
    const LEN: usize = 26;
    let (mut out, mut done, mut at) = (String::new(), 0, 0);
    while !renamed.is_empty() && at + LEN <= text.len() {
        match text.get(at..at + LEN).and_then(|id| renamed.get(id)) {
            Some(new) => {
                out.push_str(&text[done..at]);
                out.push_str(new);
                at += LEN;
                done = at;
            }
            None => at += 1,
        }
    }
    if done == 0 {
        return Cow::Borrowed(text);
    }
    out.push_str(&text[done..]);
    Cow::Owned(out)
}

/// Whether the importer may use a file of the shared library.
async fn may_use(state: &AppState, who: &Importer<'_>, m: &hazel_cms_store::Media) -> bool {
    match who.access {
        Some(a) => crate::media::may_fetch(state, Ok(a.clone()), m).await.unwrap_or(false),
        None => true,
    }
}

/// Reads one file (or makes up a folder's page) into a [`Planned`] entry.
#[allow(clippy::too_many_arguments)]
async fn plan_entry(
    state: &AppState,
    who: &Importer<'_>,
    m: &Model,
    (mi, group): (usize, usize),
    locale: &str,
    from: &dyn Files,
    prefix: &str,
    key: &str,
    file: &str,
    notes: bool,
    report: &mut ImportReport,
) -> Result<Option<Planned>, String> {
    let shown = if file.is_empty() {
        format!("{prefix}{key}/")
    } else {
        format!("{prefix}{file}")
    };
    let (mut front, body) = if file.is_empty() {
        (Map::new(), String::new())
    } else {
        let bytes = from.read(&shown).map_err(|e| format!("cannot read it: {e}"))?;
        let text = String::from_utf8(bytes).map_err(|_| "cannot read it: it is not UTF-8 text".to_owned())?;
        split_front_matter(&text)?
    };
    let mut body = clean_body(&body);
    let name = key.rsplit('/').next().unwrap_or(key);
    let stem = if file.is_empty() || m.is_singleton() {
        name.to_owned()
    } else {
        file.rsplit('/')
            .next()
            .unwrap_or(file)
            .trim_end_matches(".md")
            .to_owned()
    };
    let stem = if stem == "index" { name.to_owned() } else { stem };

    // System keys.
    let id = match front.remove("id") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) if valid_id(&id) => Some(id),
        // What another program calls its note.
        Some(_) if notes => None,
        Some(_) => return Err("`id` must be an entry id (26 characters, as export writes it)".into()),
    };
    front.remove("path");
    // The folder decides the language (export writes it as a hint).
    front.remove("locale");
    let place = match m.is_tree() && !m.fields.iter().any(|f| f.name == PLACE) {
        true => front.remove(PLACE).and_then(|v| v.as_i64()),
        false => None,
    };
    let published_at = front.remove("published_at").is_some_and(|v| !v.is_null());
    let page_type = match front.remove("type") {
        None | Some(Value::Null) => m.default_type().map(str::to_owned),
        Some(Value::String(t)) if m.page_type(&t).is_some() => Some(t),
        Some(Value::String(t)) if m.has_types() => {
            return Err(format!(
                "`type: {t}` is not a type of {}; use one of: {}",
                m.name,
                m.types.iter().map(|t| t.name.as_str()).collect::<Vec<_>>().join(", ")
            ));
        }
        Some(_) if m.has_types() => return Err("`type` must be a type name".into()),
        Some(_) => None,
    };
    let allowed: HashSet<String> = m
        .fields_for(page_type.as_deref())
        .iter()
        .map(|f| f.name.clone())
        .collect();
    let ignored: Vec<String> = front.keys().filter(|k| !allowed.contains(*k)).cloned().collect();
    if !ignored.is_empty() {
        report.notes.push(ImportProblem {
            file: shown.clone(),
            message: format!("ignored front matter that is not a field: {}", ignored.join(", ")),
        });
    }
    let mut data: Map<String, Value> = front.into_iter().filter(|(k, _)| allowed.contains(k)).collect();

    // Title: the field, else a leading `# heading` (taken out of the body), else the name.
    let title_field = m.title_field.clone();
    let mut title = title_field
        .as_ref()
        .and_then(|t| data.get(t))
        .and_then(Value::as_str)
        .map(str::to_owned);
    if title.is_none()
        && title_field.is_some()
        && let Some((t, rest)) = leading_heading(&body)
    {
        title = Some(t);
        body = rest;
    }
    let title = title.unwrap_or_else(|| title_from_name(&stem));
    if let Some(t) = &title_field {
        data.entry(t.clone()).or_insert(Value::String(title.clone()));
    }
    if let Some(f) = main_field(m)
        && !body.is_empty()
    {
        data.insert(f.to_owned(), Value::String(body));
    } else if !body.is_empty() {
        report.notes.push(ImportProblem {
            file: shown.clone(),
            message: format!("{} has no Markdown field; the body was ignored", m.name),
        });
    }
    // Slug: the field, else the file name (made a slug).
    if let Some(sf) = &m.slug_field {
        let given = data.get(sf).and_then(Value::as_str).is_some_and(|s| !s.is_empty());
        if !given {
            let s = slugify(&stem);
            let s = if s.is_empty() { slugify(&title) } else { s };
            data.insert(sf.clone(), Value::String(s));
        }
    }

    let existing = match &id {
        Some(id) => state
            .store()
            .get_entry(m.key(), locale, Lookup::Id(id))
            .await
            .map_err(|e| e.to_string())?,
        None => None,
    };
    let (id, file_id) = match id {
        Some(id) if existing.is_none() && who.scope.is_some() => (None, Some(id)),
        id => (id, None),
    };
    Ok(Some(Planned {
        file: shown,
        model: mi,
        group,
        locale: locale.to_owned(),
        id: id.unwrap_or_default(),
        file_id,
        place,
        existing,
        parent_key: if m.is_tree() {
            key.rsplit_once('/').map(|(p, _)| p.to_owned())
        } else {
            None
        },
        page_type,
        data,
        published_at,
        path: None,
        title,
        stem,
        made_up: file.is_empty(),
    }))
}

struct LinkCtx<'a> {
    who: &'a Importer<'a>,
    from: &'a dyn Files,
    /// The file's folder, relative to the import folder.
    dir: &'a str,
    file: &'a str,
    by_file: &'a HashMap<String, (String, Option<String>)>,
    by_name: &'a HashMap<String, Vec<(String, Option<String>)>>,
    other_files: &'a HashMap<String, Vec<String>>,
    /// Every file of the folder: no hidden ones, nothing behind a symbolic link.
    files: &'a HashSet<&'a str>,
    /// What the files call an entry or media item by, and its id here.
    renamed: &'a HashMap<String, String>,
}

impl LinkCtx<'_> {
    /// A file next to this one (or anywhere, by name, as Obsidian finds it).
    fn find_file(&self, target: &str) -> Option<String> {
        let joined = if self.dir.is_empty() {
            target.to_owned()
        } else {
            format!("{}/{target}", self.dir)
        };
        if let Some(p) = normalize(&joined)
            && self.files.contains(p.as_str())
        {
            return Some(p);
        }
        let name = target.rsplit('/').next().unwrap_or(target).to_lowercase();
        match self.other_files.get(&name).map(Vec::as_slice) {
            Some([one]) => Some(one.clone()),
            _ => None,
        }
    }
}

/// Rewrites the links of one Markdown text: relative links to imported files and `[[…]]` links
/// to imported pages become `entry:` links, embeds and relative images become media. In the rest of the text, ids that
/// are others here ([`LinkCtx::renamed`]) are replaced.
async fn rewrite_links(
    state: &AppState,
    ctx: &LinkCtx<'_>,
    src: &str,
    dry_run: bool,
    uploaded: &mut Uploaded,
    report: &mut ImportReport,
) -> Result<String, ImportError> {
    // (range, replacement), applied last first.
    let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    for d in markdown::link_dests(src) {
        let url = d.url.as_str();
        if url.contains("://")
            || url.starts_with("entry:")
            || url.starts_with('#')
            || url.starts_with('/')
            || url.starts_with("mailto:")
        {
            continue;
        }
        let (path, frag) = match url.find('#') {
            Some(i) => (&url[..i], &url[i..]),
            None => (url, ""),
        };
        let path = composed(&percent_decode(path)).into_owned();
        let joined = if ctx.dir.is_empty() {
            path.clone()
        } else {
            format!("{}/{path}", ctx.dir)
        };
        let Some(target) = normalize(&joined) else { continue };
        if !d.image
            && let Some((id, slug)) = ctx
                .by_file
                .get(&target)
                .or_else(|| ctx.by_file.get(target.trim_end_matches(".md")))
        {
            edits.push((
                d.range.clone(),
                format!("{}{frag}", markdown::entry_href(id, slug.as_deref())),
            ));
            continue;
        }
        if !path.ends_with(".md")
            && let Some(f) = ctx.find_file(&path)
            && let Some(m) = media_for(state, ctx.who, ctx.from, &f, dry_run, uploaded, report).await?
        {
            edits.push((d.range.clone(), crate::media::media_url(state, &m)));
        }
    }
    for e in markdown::wiki_embeds(src) {
        let Some(f) = ctx.find_file(&composed(&e.target)) else {
            if !e.target.contains('.') || e.target.ends_with(".md") {
                continue; // an embedded note: left as typed
            }
            report.notes.push(ImportProblem {
                file: ctx.file.to_owned(),
                message: format!("`![[{}]]`: no such file", e.target),
            });
            continue;
        };
        if let Some(m) = media_for(state, ctx.who, ctx.from, &f, dry_run, uploaded, report).await? {
            let url = crate::media::media_url(state, &m);
            let url = if url.contains([' ', ')']) {
                format!("<{url}>")
            } else {
                url
            };
            let text = markdown::escape_label(if m.mime_type.starts_with("image/") {
                &m.alt
            } else {
                &m.filename
            });
            // `![[boat.png|300]]`: how wide it is shown
            let size = match m.mime_type.starts_with("image/") && is_size(&e.label) {
                true => format!("|{}", e.label),
                false => String::new(),
            };
            let bang = if m.mime_type.starts_with("image/") { "!" } else { "" };
            edits.push((e.range.clone(), format!("{bang}[{text}{size}]({url})")));
        }
    }
    for w in markdown::wiki_links(src) {
        let key = composed(w.target.trim_matches('/'));
        let mut found = ctx.by_name.get(&key.to_lowercase()).cloned().unwrap_or_default();
        if found.is_empty() {
            found = ctx.by_name.get(&slugify(&key)).cloned().unwrap_or_default();
        }
        match found.as_slice() {
            [] => {} // left for the save, which looks at existing entries
            [(id, slug)] => {
                let label = markdown::escape_label(&w.label);
                edits.push((
                    w.range.clone(),
                    format!("[{label}]({})", markdown::entry_href(id, slug.as_deref())),
                ));
            }
            _ => report.notes.push(ImportProblem {
                file: ctx.file.to_owned(),
                message: format!("`[[{}]]` matches more than one imported page; left as typed", w.target),
            }),
        }
    }
    edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
    let mut kept: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    for (r, new) in edits {
        // One that overlaps an edit after it is left out.
        if kept.last().is_none_or(|(next, _)| r.end <= next.start) {
            kept.push((r, new));
        }
    }
    let mut out = String::with_capacity(src.len());
    let mut at = 0;
    for (r, new) in kept.into_iter().rev() {
        out.push_str(&with_new_ids(&src[at..r.start], ctx.renamed));
        out.push_str(&new);
        at = r.end;
    }
    out.push_str(&with_new_ids(&src[at..], ctx.renamed));
    Ok(out)
}

/// A file of the import folder: in memory, or on disk when it is larger than what is looked into and such files are
/// taken. In a dry run it is only read.
fn content(state: &AppState, from: &dyn Files, file: &str, dry_run: bool) -> std::io::Result<Incoming> {
    let settings = state.media_settings();
    if from.size(file)? <= settings.max_bytes || !crate::media::takes_opaque(settings) {
        return Ok(Incoming::Looked(from.read(file)?.into()));
    }
    let mut spool = Spool::new(match dry_run {
        true => None,
        false => Some(crate::transfer::scratch_file(state)?),
    });
    let mut copy = || from.copy(file, settings.largest(true), &mut spool);
    // It may take seconds: other requests go on meanwhile.
    match tokio::runtime::Handle::current().runtime_flavor() {
        tokio::runtime::RuntimeFlavor::MultiThread => tokio::task::block_in_place(copy)?,
        _ => copy()?,
    }
    Ok(Incoming::Spooled(spool))
}

/// A picture's size as Obsidian writes it: `300`, or `300x200`.
fn is_size(label: &str) -> bool {
    let (width, height) = label.split_once('x').unwrap_or((label, "1"));
    [width, height]
        .iter()
        .all(|n| (1..=4).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The media item for a file of the import folder: uploaded once per run.
async fn media_for(
    state: &AppState,
    who: &Importer<'_>,
    from: &dyn Files,
    file: &str,
    dry_run: bool,
    uploaded: &mut Uploaded,
    report: &mut ImportReport,
) -> Result<Option<hazel_cms_store::Media>, ImportError> {
    if let Some(m) = uploaded.get(file) {
        return Ok(m.clone());
    }
    let content = match content(state, from, file, dry_run).map_err(io(Path::new(file)))? {
        // As an upload: a page can be made public, and the photo with it.
        Incoming::Looked(bytes) if who.access.is_some() => {
            Incoming::Looked(crate::media::without_location(bytes.clone()).await.unwrap_or(bytes))
        }
        content => content,
    };
    let name = file.rsplit('/').next().unwrap_or(file);
    // The same file imported before: use that item.
    let hash = content.hash();
    let known = state
        .store()
        .find_media(&hash, &crate::media::clean_filename(name), who.scope.as_deref())
        .await?;
    let found = if let Some(m) = known {
        if !dry_run {
            still_wanted(state, &m).await?;
        }
        Some(m)
    } else if dry_run {
        report.media += 1;
        None
    } else {
        match add_media(state, who, None, name, content).await {
            Ok(m) => {
                report.media += 1;
                Some(m)
            }
            Err(msg) => {
                report.notes.push(ImportProblem {
                    file: file.to_owned(),
                    message: format!("not uploaded: {msg}"),
                });
                None
            }
        }
    };
    uploaded.insert(file.to_owned(), found.clone());
    Ok(found)
}

/// Keeps a file that was there before from being deleted as unused until the entries that use it are written.
async fn still_wanted(state: &AppState, m: &hazel_cms_store::Media) -> Result<(), hazel_cms_store::StoreError> {
    match state
        .store()
        .update_media(&m.id, &m.alt, &m.filename, &m.updated_at)
        .await
    {
        // Deleted a moment ago; the entries name a file that is missing, as if it had been deleted after the import.
        Ok(_) | Err(hazel_cms_store::StoreError::NotFound) => Ok(()),
        Err(e) => Err(e),
    }
}

async fn add_media(
    state: &AppState,
    who: &Importer<'_>,
    id: Option<String>,
    name: &str,
    content: Incoming,
) -> Result<hazel_cms_store::Media, String> {
    let Some(blobs) = state.blobs() else {
        return Err("media storage is not configured".into());
    };
    let name = crate::media::clean_filename(name);
    let content = crate::media::of_any_kind(state.media_settings(), content).map_err(|e| describe(&e))?;
    crate::media::store_media(state, blobs, id, name, content, "", who.by, who.scope.clone())
        .await
        .map_err(|e| describe(&e))
}

/// Saves one entry as the admin API would (validation, links, search), and publishes it.
#[allow(clippy::too_many_arguments)]
async fn write_entry(
    state: &AppState,
    who: &Importer<'_>,
    m: &Model,
    p: &Planned,
    mut data: Map<String, Value>,
    parent_id: Option<String>,
    publish: bool,
    dry_run: bool,
) -> Result<(ImportChange, bool), String> {
    let errors = m.validate_typed(p.page_type.as_deref(), &Value::Object(data.clone()), "/data");
    if !errors.is_empty() {
        return Err(describe(&ApiError::validation(errors)));
    }
    if p.existing.is_none() && m.has_types() {
        // A page has one type in every language: a new language version keeps the entry's.
        let variants = state
            .store()
            .entry_variants(m.key(), &p.id)
            .await
            .map_err(|e| e.to_string())?;
        if let Some(other) = variants
            .iter()
            .map(|v| m.type_or_default(v.page_type.as_deref()))
            .find(|t| *t != p.page_type)
        {
            return Err(format!(
                "its other languages are of type `{}`; every language has the same type",
                other.unwrap_or_default()
            ));
        }
    }
    if !dry_run {
        crate::media::check_media_fields(state, m, &data)
            .await
            .map_err(|e| describe(&e))?;
    }
    crate::wiki::prepare_save(state, who.access, m, &p.locale, &mut data)
        .await
        .map_err(|e| describe(&e))?;
    if let Some(access) = who.access {
        crate::media::check_media_reach(state, access, &data)
            .await
            .map_err(|e| describe(&e))?;
    }
    let slug = crate::admin::ensure_slug(m, &mut data).map_err(|e| describe(&e))?;
    let revision = RevisionMeta {
        by_name: who.by_name.map(str::to_owned),
        also_by: Vec::new(),
        message: Some("Imported".into()),
        keep: m.revisions_kept().unwrap_or(state.keep_revisions()),
    };
    let unchanged = p.existing.as_ref().is_some_and(|e| {
        (p.made_up || same_data(m, &e.data, &data))
            && e.parent_id == parent_id
            && m.type_or_default(e.page_type.as_deref()) == p.page_type
    });
    let wants_publish = |e: &Entry| publish && (e.published.is_none() || e.published_rev != Some(e.rev));
    if dry_run {
        let written = match (&p.existing, unchanged) {
            (None, _) => ImportChange::Created,
            (Some(_), true) => ImportChange::Unchanged,
            (Some(_), false) => ImportChange::Updated,
        };
        let pubs = publish && p.existing.as_ref().is_none_or(|e| !unchanged || wants_publish(e));
        return Ok((written, pubs));
    }
    let derived = crate::wiki::derive(state.search_mode(), m, &p.locale, &data);
    let now = hazel_cms_core::time::now();
    let (entry, written) = match &p.existing {
        Some(e) if unchanged => (e.clone(), ImportChange::Unchanged),
        Some(e) if m.is_singleton() => {
            let (e, _) = state
                .store()
                .put_singleton(SingletonPut {
                    collection: m.key().to_owned(),
                    locale: p.locale.clone(),
                    shared: crate::admin::shared_fields(state, m, &data),
                    expected_rev: Some(e.rev),
                    data,
                    by: who.by.to_owned(),
                    at: now,
                    revision,
                    derived,
                    publish: None,
                })
                .await
                .map_err(|err| describe(&crate::admin::store_error(m, err)))?;
            (e, ImportChange::Updated)
        }
        Some(e) => {
            let retyped = crate::page_types::retype_others(state, m, e, p.page_type.as_deref(), &data)
                .await
                .map_err(|err| describe(&err))?;
            let e = state
                .store()
                .update_entry(EntryUpdate {
                    retyped,
                    page_type: p.page_type.clone(),
                    locale: p.locale.clone(),
                    shared: crate::admin::shared_fields(state, m, &data),
                    collection: m.key().to_owned(),
                    id: e.id.clone(),
                    expected_rev: Some(e.rev),
                    data,
                    slug,
                    tree: m.is_tree(),
                    parent_id: (e.parent_id != parent_id).then(|| parent_id.clone()),
                    by: who.by.to_owned(),
                    at: now,
                    revision,
                    derived,
                    publish: None,
                })
                .await
                .map_err(|err| describe(&crate::admin::store_error(m, err)))?;
            (e, ImportChange::Updated)
        }
        None if m.is_singleton() => {
            let (e, _) = state
                .store()
                .put_singleton(SingletonPut {
                    collection: m.key().to_owned(),
                    locale: p.locale.clone(),
                    shared: crate::admin::shared_fields(state, m, &data),
                    expected_rev: None,
                    data,
                    by: who.by.to_owned(),
                    at: now,
                    revision,
                    derived,
                    publish: None,
                })
                .await
                .map_err(|err| describe(&crate::admin::store_error(m, err)))?;
            (e, ImportChange::Created)
        }
        None => {
            let e = state
                .store()
                .create_entry(NewEntry {
                    id: p.id.clone(),
                    locale: p.locale.clone(),
                    collection: m.key().to_owned(),
                    slug,
                    data,
                    tree: m.is_tree(),
                    parent_id,
                    page_type: p.page_type.clone(),
                    by: who.by.to_owned(),
                    at: now,
                    revision,
                    derived,
                    publish: None,
                })
                .await
                .map_err(|err| describe(&crate::admin::store_error(m, err)))?;
            (e, ImportChange::Created)
        }
    };
    let mut published = false;
    if wants_publish(&entry) {
        state
            .store()
            .publish(hazel_cms_store::Publish {
                collection: m.key().to_owned(),
                id: entry.id.clone(),
                locale: entry.locale.clone(),
                expected_rev: entry.rev,
                by: who.by.to_owned(),
                at: hazel_cms_core::time::now(),
                derived: crate::wiki::derive(state.search_mode(), m, &entry.locale, &entry.data),
                md: crate::wiki::md_trees(m, &entry.data),
                shared: crate::admin::shared_fields(state, m, &entry.data),
            })
            .await
            .map_err(|err| {
                format!(
                    "saved, but not published: {}",
                    describe(&crate::admin::store_error(m, err))
                )
            })?;
        published = true;
    }
    Ok((written, published))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn front_matter() {
        let (f, b) = split_front_matter("---\nid: X\ntags: [a, b]\n---\n\n# Hi\n\nText\n").unwrap();
        assert_eq!(f["tags"], json!(["a", "b"]));
        assert_eq!(clean_body(&b), "# Hi\n\nText");
        let (f, b) = split_front_matter("Just text").unwrap();
        assert!(f.is_empty());
        assert_eq!(b, "Just text");
        assert!(split_front_matter("---\nid: X\n").is_err());
        assert_eq!(
            leading_heading("# Setup guide\n\nBody"),
            Some(("Setup guide".into(), "Body".into()))
        );
        assert_eq!(leading_heading("Body\n# Later"), None);
    }

    #[test]
    fn paths_and_names() {
        assert_eq!(normalize("pages/guides/../about.md").as_deref(), Some("pages/about.md"));
        assert_eq!(normalize("../x"), None);
        assert_eq!(percent_decode("Setup%20Guide.md"), "Setup Guide.md");
        assert_eq!(percent_decode("100%aä %C3%A4%"), "100%aä ä%");
        assert_eq!(percent_decode("a%29"), "a)");
        // Two entries that swap their ids.
        let (a, b) = ("01MASQ3XSJTT2BSV79KFQDVRWM", "01MASQ3XSGV00BTH8A8XREH39Y");
        let swap = HashMap::from([(a.to_owned(), b.to_owned()), (b.to_owned(), a.to_owned())]);
        assert_eq!(with_new_ids(&format!("ä {a}/{b}"), &swap), format!("ä {b}/{a}"));
        assert_eq!(title_from_name("getting-started"), "Getting started");
        assert!(valid_id("01JFZ8Q4T3V9M2K7XWYH5RB6CD"));
        assert!(!valid_id("nope"));
    }
}
