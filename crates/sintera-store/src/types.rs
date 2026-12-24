use serde_json::{Map, Value};
use sintera_core::{Entry, EntryStatus};

/// What a save records in the entry's history besides the data.
#[derive(Debug, Clone, Default)]
pub struct RevisionMeta {
    /// The author's display name, kept with the revision.
    pub by_name: Option<String>,
    /// An edit summary.
    pub message: Option<String>,
    /// How many revisions to keep per entry; revisions that were ever published are always
    /// kept. `None` keeps all.
    pub keep: Option<u32>,
}

/// One saved state of an entry's draft.
#[derive(Debug, Clone, PartialEq)]
pub struct Revision {
    pub entry_id: String,
    pub collection: String,
    pub rev: i64,
    pub data: Map<String, Value>,
    pub slug: Option<String>,
    pub parent_id: Option<String>,
    pub created_by: String,
    pub by_name: Option<String>,
    pub created_at: String,
    /// Whether this revision was published at some point.
    pub published: bool,
    pub message: Option<String>,
}

/// A new entry. `id`, `at` and `by` are chosen by the caller.
#[derive(Debug, Clone)]
pub struct NewEntry {
    pub id: String,
    pub collection: String,
    pub slug: Option<String>,
    pub data: Map<String, Value>,
    /// Whether the collection is a tree; then `slug` is required and `parent_id` is honoured.
    pub tree: bool,
    pub parent_id: Option<String>,
    pub by: String,
    pub at: String,
    pub revision: RevisionMeta,
}

/// A save of an existing entry.
#[derive(Debug, Clone)]
pub struct EntryUpdate {
    pub collection: String,
    pub id: String,
    /// Optimistic lock: the save fails with [`crate::StoreError::Conflict`] unless the entry
    /// is still at this revision.
    pub expected_rev: Option<i64>,
    pub data: Map<String, Value>,
    pub slug: Option<String>,
    pub tree: bool,
    /// `Some(new_parent)` moves a tree entry (`Some(None)` makes it a root); `None` keeps it.
    pub parent_id: Option<Option<String>>,
    pub by: String,
    pub at: String,
    pub revision: RevisionMeta,
}

#[derive(Debug, Clone)]
pub struct SingletonPut {
    pub collection: String,
    pub expected_rev: Option<i64>,
    pub data: Map<String, Value>,
    pub by: String,
    pub at: String,
    pub revision: RevisionMeta,
}

/// How to find one entry.
#[derive(Debug, Clone, Copy)]
pub enum Lookup<'a> {
    Id(&'a str),
    Slug(&'a str),
    Path(&'a str),
    /// A published entry by the slug it was published with (flat collections).
    PublishedSlug(&'a str),
    /// A published entry by the tree path it was published at.
    PublishedPath(&'a str),
    /// The only entry of a singleton.
    Singleton,
}

/// Which copy of the data a list reads, filters and sorts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The working drafts of all entries.
    Draft,
    /// The published copies; entries never published are left out.
    Published,
}

#[derive(Debug, Clone)]
pub struct Filter {
    pub field: String,
    pub value: Value,
    /// Membership in an array field rather than equality.
    pub in_array: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SortKey {
    /// A system column: `created_at`, `updated_at`, `published_at`, `slug`, `path`, `position`.
    Column(String),
    /// A top-level data field. Missing values sort as `missing`.
    Field { name: String, missing: Value },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sort {
    pub key: SortKey,
    pub desc: bool,
}

/// Where a page ended: the sort value and id of its last entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Position {
    pub value: Value,
    pub id: String,
}

#[derive(Debug, Clone)]
pub struct ListQuery {
    pub collection: String,
    pub source: Source,
    pub status: Option<EntryStatus>,
    pub filters: Vec<Filter>,
    /// Only entries whose `field` contains `text`, ignoring ASCII case.
    pub search: Option<Search>,
    pub sort: Sort,
    pub limit: u32,
    pub after: Option<Position>,
}

/// A substring search in one string field (the model's title field in the admin).
#[derive(Debug, Clone)]
pub struct Search {
    pub field: String,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct Page {
    pub items: Vec<Entry>,
    /// Set when more entries follow.
    pub next: Option<Position>,
}

pub const SYSTEM_COLUMNS: &[&str] = &["created_at", "updated_at", "published_at", "slug", "path", "position"];

/// The value an entry sorts by, as the list query compares it.
pub fn sort_value(entry: &Entry, key: &SortKey, source: Source) -> Value {
    match key {
        SortKey::Column(c) => {
            let published = source == Source::Published;
            let v = match c.as_str() {
                "created_at" => Some(entry.created_at.clone()),
                "updated_at" => Some(entry.updated_at.clone()),
                "published_at" => entry.published_at.clone(),
                "slug" if published => entry.published_slug.clone(),
                "path" if published => entry.published_path.clone(),
                "slug" => entry.slug.clone(),
                "path" => entry.path.clone(),
                "position" => entry.position.clone(),
                _ => None,
            };
            Value::String(v.unwrap_or_default())
        }
        SortKey::Field { name, missing } => {
            let data = match source {
                Source::Draft => Some(&entry.data),
                Source::Published => entry.published.as_ref(),
            };
            match data.and_then(|d| d.get(name)) {
                Some(Value::Bool(b)) => Value::from(*b as i64),
                Some(v @ (Value::String(_) | Value::Number(_))) => v.clone(),
                _ => missing.clone(),
            }
        }
    }
}

/// Someone who signed in (or a host principal the CMS has seen).
#[derive(Debug, Clone, PartialEq)]
pub struct User {
    pub id: String,
    pub issuer: String,
    pub subject: String,
    pub email: Option<String>,
    pub name: Option<String>,
    pub role: Option<sintera_core::Role>,
    /// Limits an editor or author to these collections; `None` means all.
    pub collections: Option<Vec<String>>,
    pub created_at: String,
    pub last_seen_at: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NewSession {
    pub token_hash: String,
    pub user_id: String,
    pub provider: String,
    pub id_token: Option<String>,
    pub at: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub token_hash: String,
    pub user_id: String,
    pub provider: String,
    pub id_token: Option<String>,
    pub created_at: String,
    pub last_seen_at: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LoginState {
    pub state: String,
    pub provider: String,
    pub nonce: String,
    pub pkce_verifier: String,
    pub return_to: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ApiKey {
    pub id: String,
    pub name: String,
    pub prefix: String,
    pub secret_hash: String,
    pub scopes: Vec<String>,
    pub created_by: String,
    pub created_at: String,
    pub last_used_at: Option<String>,
    pub revoked_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AuditEntry {
    /// Set by the store.
    pub seq: i64,
    pub at: String,
    pub actor: String,
    pub action: String,
    pub collection: Option<String>,
    pub target_id: Option<String>,
    pub detail: Option<Value>,
}

/// One change to content, as the event log records it and the SSE streams send it. Carries no
/// content: clients refetch what changed, so permission checks stay in one place.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ContentEvent {
    /// Increases with every change and never repeats: the SSE event id.
    pub seq: i64,
    pub at: String,
    /// `create`, `update`, `move` (a tree page's path changed), `publish`, `unpublish`, `delete`.
    pub op: String,
    pub collection: String,
    #[serde(rename = "id")]
    pub entry_id: String,
    /// The draft's revision, or for `publish` the published one.
    pub rev: Option<i64>,
    /// Trees: the path after the change (the public path for publish, unpublish and delete).
    pub path: Option<String>,
    /// Trees: the path before, when the change moved the page.
    pub old_path: Option<String>,
    pub by: String,
    /// Whether the public stream sends it: publish, unpublish, and delete of a published entry.
    pub public: bool,
}

/// What a write records in the event log (seq and time are added by the store).
#[derive(Debug, Clone)]
pub(crate) struct NewEvent<'a> {
    pub op: &'a str,
    pub collection: &'a str,
    pub entry_id: &'a str,
    pub rev: Option<i64>,
    pub path: Option<&'a str>,
    pub old_path: Option<&'a str>,
    pub by: &'a str,
    pub at: &'a str,
    pub public: bool,
}

/// An uploaded file's record. The bytes are in a [`crate::BlobStore`] under `hash`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct Media {
    pub id: String,
    /// SHA-256 of the bytes, lowercase hex.
    pub hash: String,
    pub filename: String,
    /// Sniffed from the bytes, never taken from the client.
    pub mime_type: String,
    pub size: i64,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub alt: String,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
}

/// Which media to list: newest first.
#[derive(Debug, Clone, Default)]
pub struct MediaQuery {
    /// Part of the filename or alt text, case-insensitive.
    pub search: Option<String>,
    /// A MIME type prefix such as `image/`, or a whole type.
    pub mime_prefix: Option<String>,
    /// Only media uploaded by this caller id.
    pub created_by: Option<String>,
    pub limit: u32,
    /// The id of the last item of the previous page.
    pub before: Option<String>,
}

/// An entry that refers to a media item, in its draft or its published copy.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct MediaUse {
    pub collection: String,
    pub id: String,
    /// Whether the published copy refers to it (else only the draft does).
    pub published: bool,
}
