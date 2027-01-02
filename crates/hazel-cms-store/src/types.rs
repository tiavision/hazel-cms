use hazel_cms_core::{Entry, EntryStatus};
use serde_json::{Map, Value};

/// What a save records in the entry's history besides the data.
#[derive(Debug, Clone, Default)]
pub struct RevisionMeta {
    /// The author's display name, kept with the revision.
    pub by_name: Option<String>,
    /// The names of the others who typed part of it (live editing).
    pub also_by: Vec<String>,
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
    /// The names of the others who typed part of it (live editing).
    pub also_by: Vec<String>,
    pub created_at: String,
    /// Whether this revision was published at some point.
    pub published: bool,
    pub message: Option<String>,
    /// The page type it was saved as (trees with types).
    pub page_type: Option<String>,
}

/// What people are typing into one version of an entry, not saved as a revision yet.
#[derive(Debug, Clone, PartialEq)]
pub struct LiveDraft {
    /// The version's row (`Entry::row_id`).
    pub row_id: String,
    /// Its language: another version may take the row over.
    pub locale: String,
    /// Names the shared text.
    pub doc: String,
    /// The shared text, as a Yjs update.
    pub state: Vec<u8>,
    /// The same as of the last save it knows.
    pub base: Vec<u8>,
    /// What it says: `data`, `parent_id` and `type`.
    pub content: Value,
    /// Who typed in it since the last save: ids and names.
    pub people: Vec<(String, Option<String>)>,
    pub updated_at: String,
}

/// A new entry. `id`, `at` and `by` are chosen by the caller.
#[derive(Debug, Clone)]
pub struct NewEntry {
    /// The entry id. A new language of an existing entry passes that entry's id.
    pub id: String,
    /// The variant's language; empty for models that are not localized.
    pub locale: String,
    pub collection: String,
    pub slug: Option<String>,
    pub data: Map<String, Value>,
    /// Whether the collection is a tree; then `slug` is required and `parent_id` is honoured.
    pub tree: bool,
    pub parent_id: Option<String>,
    /// Trees with page types: the page's type.
    pub page_type: Option<String>,
    pub by: String,
    pub at: String,
    pub revision: RevisionMeta,
    pub derived: Derived,
    /// Publishes it in the same transaction, with what `derived` says: both happen, or neither.
    pub publish: Option<PublishWith>,
}

/// A save of an existing entry.
#[derive(Debug, Clone)]
pub struct EntryUpdate {
    pub collection: String,
    pub id: String,
    /// The variant's language; empty for models that are not localized.
    pub locale: String,
    /// Optimistic lock: the save fails with [`crate::StoreError::Conflict`] unless the entry
    /// is still at this revision.
    pub expected_rev: Option<i64>,
    pub data: Map<String, Value>,
    pub slug: Option<String>,
    pub tree: bool,
    /// `Some(new_parent)` moves a tree entry (`Some(None)` makes it a root); `None` keeps it.
    pub parent_id: Option<Option<String>>,
    /// Trees with page types: the type after the save (the current one when unchanged).
    pub page_type: Option<String>,
    /// Localized models: shared fields to write into the entry's other language variants' drafts
    /// in the same transaction.
    pub shared: SharedFields,
    /// Localized trees with page types: a page has one type in every language, so a type
    /// change rewrites the other language versions' drafts in the same transaction.
    pub retyped: Vec<Retyped>,
    pub by: String,
    pub at: String,
    pub revision: RevisionMeta,
    pub derived: Derived,
    /// Publishes it in the same transaction, with what `derived` says: both happen, or neither.
    pub publish: Option<PublishWith>,
}

/// Another language version's draft after its page changed type.
#[derive(Debug, Clone)]
pub struct Retyped {
    /// The version's row id.
    pub row_id: String,
    /// The version's revision the new data was made from; the save fails with
    /// [`crate::StoreError::Conflict`] if it changed since.
    pub rev: i64,
    pub data: Map<String, Value>,
    pub derived: Derived,
}

/// Values of a localized model's shared fields (`x-cms-localized: false`) after a save.
#[derive(Clone, Default)]
pub struct SharedFields {
    /// `null` removes a field.
    pub values: Map<String, Value>,
    /// What a variant's draft derives once it holds the values; without it the variant's links
    /// and search rows stay as they were.
    pub derive: Option<DeriveFn>,
    /// The Markdown fields as parsed trees ([`Publish::md`]), for a variant's published copy.
    pub md: Option<MdFn>,
}

/// What a copy with this data derives, in the language it is in (empty: none).
pub type DeriveFn = std::sync::Arc<dyn Fn(&str, &Map<String, Value>) -> Derived + Send + Sync>;
pub type MdFn = std::sync::Arc<dyn Fn(&Map<String, Value>) -> Option<String> + Send + Sync>;

impl std::fmt::Debug for SharedFields {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedFields")
            .field("values", &self.values)
            .finish_non_exhaustive()
    }
}

impl SharedFields {
    /// `data` with the shared values in it.
    pub fn apply(&self, data: &Map<String, Value>) -> Map<String, Value> {
        let mut data = data.clone();
        for (k, v) in &self.values {
            // A merge patch: `null` removes the field.
            if v.is_null() {
                data.remove(k);
            } else {
                data.insert(k.clone(), v.clone());
            }
        }
        data
    }
}

#[derive(Debug, Clone)]
pub struct SingletonPut {
    pub collection: String,
    /// Localized models: shared fields to write into the entry's other language variants' drafts
    /// in the same transaction.
    pub shared: SharedFields,
    /// The variant's language; empty for models that are not localized.
    pub locale: String,
    pub expected_rev: Option<i64>,
    pub data: Map<String, Value>,
    pub by: String,
    pub at: String,
    pub revision: RevisionMeta,
    pub derived: Derived,
    /// Publishes it in the same transaction, with what `derived` says: both happen, or neither.
    pub publish: Option<PublishWith>,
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
    /// A published entry by a path (trees) or slug (other collections) it was published at before. Where
    /// several were, the last one.
    OldAddress(&'a str),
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

impl Source {
    pub(crate) fn data_column(self) -> &'static str {
        match self {
            Source::Draft => "data",
            Source::Published => "published",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Filter {
    pub field: String,
    pub value: Value,
    /// Membership in an array field rather than equality.
    pub in_array: bool,
}

/// How a [`Compare`] filter compares a field with its bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompareOp {
    /// Later or greater than the bound.
    After,
    /// Later or greater than the bound, or equal to it.
    AtOrAfter,
    /// Earlier or smaller than the bound.
    Before,
}

impl CompareOp {
    pub(crate) fn sql(self) -> &'static str {
        match self {
            CompareOp::After => ">",
            CompareOp::AtOrAfter => ">=",
            CompareOp::Before => "<",
        }
    }
}

/// What a field's value is compared as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompareAs {
    /// Numbers, and dates written `YYYY-MM-DD` (which order correctly as text).
    Value,
    /// RFC 3339 timestamps, compared as points in time whatever offset they were written with.
    Instant,
}

/// Only entries whose `field` is after or before `bound`. Entries without a value for the field
/// never match.
#[derive(Debug, Clone)]
pub struct Compare {
    pub field: String,
    pub op: CompareOp,
    pub bound: Value,
    pub kind: CompareAs,
}

/// Only upcoming (or only past) entries: an entry with a value for `end` is upcoming while
/// `end` holds; otherwise, while `start` holds. Past entries are the others that have a `start`.
#[derive(Debug, Clone)]
pub struct Timeline {
    pub start: Compare,
    pub end: Option<Compare>,
    pub past: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SortKey {
    /// A system column: `created_at`, `updated_at`, `published_at`, `slug`, `path`, `position`.
    Column(String),
    /// A top-level data field. Missing values sort as `missing`.
    Field { name: String, missing: Value, by: SortBy },
}

/// What a list orders a field's values by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortBy {
    /// Text, in the order of a dictionary.
    Text,
    /// The values as they are: numbers, yes or no, and dates written `YYYY-MM-DD`.
    Value,
    /// RFC 3339 timestamps, as points in time whatever offset they were written with.
    Instant,
}

/// A field whose lists have an index ([`crate::Store::index_fields`]): `name`, `missing` and `by` as in
/// [`SortKey::Field`].
#[derive(Debug, Clone, PartialEq)]
pub struct IndexedField {
    pub name: String,
    pub missing: Value,
    pub by: SortBy,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sort {
    pub key: SortKey,
    pub desc: bool,
}

/// Where a page ended: the sort value and row key ([`Entry::row_id`]) of its last entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Position {
    pub value: Value,
    pub id: String,
}

/// How much of its entries' content a list reads.
#[derive(Debug, Clone)]
pub enum Content {
    /// Both copies and the parsed trees.
    Whole,
    /// What is shown of the copy in [`ListQuery::source`]. The other copy is an empty object, if there is one.
    Shown {
        /// Only these fields, and the one the list is sorted by.
        fields: Option<Vec<String>>,
        /// Also the parsed trees (`published_md`).
        md: bool,
    },
}

#[derive(Debug, Clone)]
pub struct ListQuery {
    pub collection: String,
    /// Only variants in this language (`""` for models that are not localized); `None` lists
    /// every variant.
    pub locale: Option<String>,
    /// With `locale`: also entries that lack that language (or, for `Published`, have not
    /// published it), in this language instead.
    pub fallback: Option<String>,
    pub source: Source,
    pub content: Content,
    pub status: Option<EntryStatus>,
    /// Only entries with a scheduled publish or unpublish.
    pub scheduled: bool,
    pub filters: Vec<Filter>,
    /// Only entries whose fields are after or before a bound (`filter[f][after]`, …).
    pub compares: Vec<Compare>,
    /// Only upcoming or only past entries.
    pub timeline: Option<Timeline>,
    /// Only entries whose `field` contains `text`, ignoring ASCII case.
    pub search: Option<Search>,
    /// Only entries with broken links, or orphans (admin list filters).
    pub links: Option<LinkFilter>,
    /// Trees with page types: only pages of these types.
    pub page_types: Option<TypeFilter>,
    /// Trees: only the children of this entry (its published children for `Published`).
    pub parent: Option<String>,
    pub sort: Sort,
    pub limit: u32,
    pub after: Option<Position>,
}

/// Which page types a list keeps.
#[derive(Debug, Clone)]
pub struct TypeFilter {
    /// The types to keep.
    pub types: Vec<String>,
    /// Also keep pages whose stored type is none of `known` (or unset): they count as the
    /// model's default type.
    pub with_untyped: bool,
    /// Every type the model has now.
    pub known: Vec<String>,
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

/// The value an entry sorts by, for a [`Position`]. (The list query reads the time zone of a [`SortBy::Instant`].)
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
        SortKey::Field { name, missing, by } => {
            let data = match source {
                Source::Draft => Some(&entry.data),
                Source::Published => entry.published.as_ref(),
            };
            match data.and_then(|d| d.get(name)) {
                Some(Value::Bool(b)) => Value::from(*b as i64),
                Some(Value::String(s)) if *by == SortBy::Text => Value::String(crate::text::sort_text(s)),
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
    /// The login provider says that the address is theirs.
    pub email_verified: bool,
    pub name: Option<String>,
    pub role: Option<hazel_cms_core::Role>,
    /// Limits an editor or author to these collections; `None` means all.
    pub collections: Option<Vec<String>>,
    /// The role came from the login provider's claim, not from an admin.
    pub role_from_claim: bool,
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

impl User {
    /// The id this person acts under: a host's people have the host's id, everyone else their user id.
    pub fn acts_as(&self) -> &str {
        if self.issuer == "host" { &self.subject } else { &self.id }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ApiKey {
    pub id: String,
    pub name: String,
    pub prefix: String,
    pub secret_hash: String,
    pub scopes: Vec<String>,
    /// The user (their row's id) it acts for, if any.
    pub user_id: Option<String>,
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
    /// `create`, `update`, `move` (a tree page's path changed), `publish`, `unpublish`, `delete`, or `model`: the
    /// content type `collection` itself was created, changed or deleted.
    pub op: String,
    pub collection: String,
    /// Empty for `model`.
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
    /// Other entries whose rendered output this change alters: pages below a moved page, and
    /// entries linking to the page (or to those below it) on a move, publish, unpublish or
    /// delete.
    pub affected: Option<Affected>,
    /// The page's type, for tree models with types.
    pub page_type: Option<String>,
    /// The variant's language, for localized models.
    pub locale: Option<String>,
}

/// The `affected` ids of an event, or all entries when there are too many to list.
#[derive(Debug, Clone, PartialEq)]
pub enum Affected {
    All,
    Ids(Vec<String>),
}

impl Affected {
    /// Reads the event log column: a JSON array of ids, or `all`.
    pub(crate) fn from_column(s: &str) -> Option<Self> {
        if s == "all" {
            return Some(Affected::All);
        }
        serde_json::from_str(s).ok().map(Affected::Ids)
    }
}

impl serde::Serialize for Affected {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            Affected::All => s.serialize_str("all"),
            Affected::Ids(ids) => ids.serialize(s),
        }
    }
}

/// What a write records in the event log (seq and time are added by the store).
#[derive(Debug, Clone)]
pub(crate) struct NewEvent<'a> {
    pub op: &'a str,
    pub collection: &'a str,
    /// The shared entry id.
    pub entry_id: &'a str,
    /// The variant's row and language.
    pub row_id: &'a str,
    pub locale: &'a str,
    pub rev: Option<i64>,
    pub path: Option<&'a str>,
    pub old_path: Option<&'a str>,
    pub by: &'a str,
    pub at: &'a str,
    pub public: bool,
}

/// A collection whose recent changes to list.
#[derive(Debug, Clone, Copy)]
pub struct ChangesOf<'a> {
    /// The key its entries are stored under (`Model::key`).
    pub collection: &'a str,
    /// The field its entries are titled by.
    pub title_field: Option<&'a str>,
}

/// An event of the log as a list of recent changes shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct RecentChange {
    pub event: ContentEvent,
    /// The title of the draft as it is now; for a deleted entry, as it was then.
    pub title: Option<String>,
    /// Whether the entry (this language version) still exists.
    pub exists: bool,
    /// The display name of who made the change, when it is known.
    pub by_name: Option<String>,
    /// The edit summary of a save.
    pub message: Option<String>,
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
    /// Images: `photo` or `graphic` (how variants are encoded). None until analysed.
    pub kind: Option<String>,
    /// Images: the dominant colour, `#rrggbb`, a placeholder while it loads. None with alpha.
    pub color: Option<String>,
    /// Images: whether any pixel is see-through. None until analysed.
    pub alpha: Option<bool>,
    /// The scope of the space it belongs to; it is never public then. `None`: the shared library.
    pub space: Option<String>,
}

/// What an image analysis found about a media file's bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaImageInfo {
    /// After EXIF orientation.
    pub width: i64,
    pub height: i64,
    pub kind: String,
    pub color: Option<String>,
    pub alpha: bool,
}

/// The media a caller limited to some collections sees: their own uploads, and what entries of
/// those collections refer to, in the draft or the published copy.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MediaScope {
    pub uploader: String,
    pub collections: Vec<String>,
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
    /// Only media this caller may see; `None` for all.
    pub scope: Option<MediaScope>,
    /// The scope of a space whose files to list beside the shared ones.
    pub space: Option<String>,
    /// Leaves out the shared library.
    pub space_only: bool,
    /// Of the space's files, only those that published copies in these collections refer to.
    pub published_in: Option<Vec<String>>,
    pub limit: u32,
    /// The id of the last item of the previous page.
    pub before: Option<String>,
}

/// What deleting spaces removed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpaceData {
    pub entries: u64,
    pub media: u64,
    /// Hashes of files no media item uses any more.
    pub unused_hashes: Vec<String>,
}

/// A shared space: a set of entries and files with members of its own. (A personal space has no
/// record; its scope is the person's id.)
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Space {
    pub id: String,
    /// What its entries and files are stored under (see `Model::in_space`). Not for the outside.
    pub scope: String,
    pub name: String,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceMember {
    /// What the person's entries have as `created_by`.
    pub user_id: String,
    pub role: hazel_cms_core::SpaceRole,
    /// Their display name when they were added or last opened a space.
    pub name: Option<String>,
    pub added_by: String,
    pub added_at: String,
}

/// A space as an operator sees it: how big it is and who has it, not what is in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceOverview {
    pub space: Space,
    pub owners: Vec<SpaceMember>,
    pub members: u64,
    pub entries: u64,
    pub media: u64,
}

/// What stands between a person and their account's deletion.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PersonSpaces {
    /// Spaces with other members that only they own.
    pub blocking: Vec<Space>,
    /// Entries in their personal space and in spaces they have to themselves.
    pub entries: u64,
    pub media: u64,
}

/// What [`Store::delete_unused_media`](crate::Store::delete_unused_media) deleted.
#[derive(Debug, Clone, Default)]
pub struct DeletedMedia {
    pub files: Vec<Media>,
    /// The bytes that no other record holds, for the caller to delete.
    pub unused_hashes: Vec<String>,
}

/// An entry that refers to a media item, in its draft or its published copy.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct MediaUse {
    pub collection: String,
    pub id: String,
    /// The variant's language, for localized models.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub locale: String,
    /// Whether the published copy refers to it (else only the draft does).
    pub published: bool,
    /// Whether the entry is in the trash.
    pub trashed: bool,
    /// The title of an entry in the trash. The others are asked for theirs.
    pub title: Option<String>,
}

/// A webhook: where to POST content changes, and which ones.
#[derive(Debug, Clone, PartialEq)]
pub struct Webhook {
    pub id: String,
    pub name: String,
    pub url: String,
    /// The signing secret, encrypted by the caller (the store never sees it in the clear).
    pub secret: String,
    /// Collections whose changes it hears; empty for all.
    pub collections: Vec<String>,
    /// Ops it hears (`create`, `update`, `move`, `publish`, `unpublish`, `delete`, `model`); empty for all.
    pub ops: Vec<String>,
    /// Also changes the public site does not see (drafts). When false, only events with
    /// `public` set are delivered.
    pub drafts: bool,
    pub active: bool,
    /// The newest event this webhook has looked at.
    pub last_seq: i64,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
}

impl Webhook {
    /// Whether this webhook delivers `event`.
    pub fn wants(&self, event: &ContentEvent) -> bool {
        // Nobody outside a space hears about its entries.
        !hazel_cms_core::is_space_key(&event.collection)
            && (self.drafts || event.public)
            && (self.collections.is_empty() || self.collections.contains(&event.collection))
            && (self.ops.is_empty() || self.ops.contains(&event.op))
    }
}

/// `pending` (waiting for its next attempt), `delivered` (a 2xx answer) or `failed` (out of
/// attempts).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryStatus {
    Pending,
    Delivered,
    Failed,
}

impl DeliveryStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            DeliveryStatus::Pending => "pending",
            DeliveryStatus::Delivered => "delivered",
            DeliveryStatus::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(DeliveryStatus::Pending),
            "delivered" => Some(DeliveryStatus::Delivered),
            "failed" => Some(DeliveryStatus::Failed),
            _ => None,
        }
    }
}

/// One POST to a webhook, with its retries.
#[derive(Debug, Clone, PartialEq)]
pub struct WebhookDelivery {
    pub id: String,
    pub webhook_id: String,
    /// The JSON body, exactly as sent.
    pub payload: String,
    pub event_count: i64,
    pub status: DeliveryStatus,
    pub attempts: i64,
    /// When a pending delivery is next tried.
    pub next_attempt_at: Option<String>,
    pub last_attempt_at: Option<String>,
    /// The HTTP status of the last answer.
    pub response_status: Option<i64>,
    /// Why the last attempt failed.
    pub error: Option<String>,
    pub created_at: String,
}

/// The outcome of one attempt to deliver.
#[derive(Debug, Clone)]
pub struct DeliveryAttempt {
    pub at: String,
    pub status: DeliveryStatus,
    /// For `pending`: when to try again.
    pub next_attempt_at: Option<String>,
    pub response_status: Option<i64>,
    pub error: Option<String>,
}

/// A tree page as navigation sees it: no content beyond the title.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct TreeNode {
    pub id: String,
    /// The language of the version read (the tree is shared; a page shows in the first
    /// language asked for that it has).
    pub locale: String,
    /// The parent in the copy read (for the published copy, the parent it was published under).
    pub parent_id: Option<String>,
    pub position: String,
    pub path: String,
    pub slug: String,
    /// The title field's value, when the model has one and it is a string.
    pub title: Option<String>,
    /// Whether the entry has a published copy.
    pub published: bool,
    /// Whether the draft differs from the published copy.
    pub changed: bool,
    /// Whether everyone may read the published copy of an entry of a space.
    pub is_public: bool,
    pub status: String,
    /// The page type (of the copy read), for models with types.
    pub page_type: Option<String>,
}

/// Moves an entry's variant to the trash.
#[derive(Debug, Clone)]
pub struct EntryDelete {
    pub collection: String,
    pub id: String,
    /// The variant's language; empty for models that are not localized.
    pub locale: String,
    pub expected_rev: Option<i64>,
    pub by: String,
    /// The display name of who deletes it.
    pub by_name: Option<String>,
    pub at: String,
}

/// The version of an entry that comments are on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentPlace {
    pub collection: String,
    pub entry_id: String,
    /// Empty for models that are not localized.
    pub locale: String,
}

/// A comment on an entry: one that starts a thread, or an answer in one.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct Comment {
    /// Later ones have greater ids.
    pub id: String,
    /// The [`Comment::id`] of the one that starts the thread: its own, when that is this one.
    pub thread_id: String,
    pub collection: String,
    pub entry_id: String,
    pub locale: String,
    /// The field that the thread is about; `None` for the whole entry, and in answers.
    pub field: Option<String>,
    /// The words of that field that the thread is about; `None` for all of it, and in answers.
    #[sqlx(json(nullable))]
    pub passage: Option<Passage>,
    /// What it suggests to put in the place of the passage; empty to take that out. `None` in answers.
    pub suggestion: Option<String>,
    /// When that was done.
    pub applied_at: Option<String>,
    /// Whether the thread is about the draft, so only those who see drafts see it. `false` in answers.
    pub on_draft: bool,
    /// The revision that the thread was started on. `None` in answers.
    pub rev: Option<i64>,
    pub resolved_at: Option<String>,
    pub resolved_by: Option<String>,
    pub resolved_by_name: Option<String>,
    /// Empty when it was deleted.
    pub body: String,
    /// Empty when the comment or the person was deleted.
    pub created_by: String,
    pub by_name: Option<String>,
    /// Whether it was written with an API key.
    pub agent: bool,
    pub created_at: String,
    pub edited_at: Option<String>,
    /// Set when it was deleted and stays only because there are answers to it.
    pub deleted_at: Option<String>,
    #[sqlx(json)]
    pub mentions: Vec<Mention>,
}

/// Words in a field, as they stood in the revision that the thread about them was started on.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Passage {
    /// Where they started and ended, in UTF-16 units.
    pub from: u64,
    pub to: u64,
    pub quote: String,
    /// What stood right before and after them.
    pub before: String,
    pub after: String,
}

/// Someone a comment mentions, by the name they had then.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Mention {
    pub id: String,
    pub name: String,
}

/// Why someone hears about a comment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifyReason {
    /// It mentions them.
    Mention,
    /// It is in a thread they wrote in.
    Reply,
    /// It starts a thread on what they created.
    Thread,
}

impl NotifyReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mention => "mention",
            Self::Reply => "reply",
            Self::Thread => "thread",
        }
    }
}

/// Someone to tell about a comment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notify {
    pub user: String,
    pub reason: NotifyReason,
}

/// What a person may read: a collection, or a model in one space.
#[derive(Debug, Clone)]
pub struct NotificationPlace<'a> {
    pub collection: &'a str,
    pub title_field: Option<&'a str>,
    /// Also the drafts there.
    pub drafts: bool,
}

#[derive(Debug, Clone)]
pub struct NotificationQuery<'a> {
    pub user: &'a str,
    pub places: &'a [NotificationPlace<'a>],
    /// Only threads in which something is unread.
    pub unread: bool,
    /// Only what is older than this [`Notification::seq`].
    pub before: Option<i64>,
    pub limit: u32,
}

/// A thread that a person heard about, by its newest comment that they did.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct Notification {
    pub seq: i64,
    pub thread_id: String,
    pub comment_id: String,
    pub collection: String,
    pub entry_id: String,
    pub locale: String,
    /// The entry's.
    pub title: Option<String>,
    pub field: Option<String>,
    pub on_draft: bool,
    /// `Mention` if one of the comments mentions them.
    pub reason: NotifyReason,
    /// How many comments are unread; of a thread that is read, how many they heard about.
    pub count: i64,
    pub read: bool,
    pub body: String,
    pub created_by: String,
    pub by_name: Option<String>,
    pub agent: bool,
    pub created_at: String,
}

/// That someone heard about a comment.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct NewNotification {
    /// Later ones have greater numbers.
    pub seq: i64,
    /// As in [`Comment::created_by`].
    pub user_id: String,
    pub reason: NotifyReason,
    pub read: bool,
    pub comment_id: String,
    pub thread_id: String,
    /// The key the entry is stored under: for a model kept in spaces, with the space's scope.
    pub collection: String,
    pub entry_id: String,
    pub locale: String,
    pub created_at: String,
}

/// What a person has read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadUpTo {
    /// Everything in this thread.
    Thread(String),
    /// Everything up to this [`Notification::seq`].
    Seq(i64),
}

/// How a comment is changed.
#[derive(Debug, Clone)]
pub struct CommentEdit<'a> {
    pub body: &'a str,
    /// `None` leaves them as they are. Who is not in here any more does not hear about it any more.
    pub mentions: Option<&'a [Mention]>,
    /// Whom to tell in addition.
    pub notify: &'a [Notify],
    pub at: &'a str,
}

#[derive(Debug, Clone)]
pub struct CommentWriter {
    pub id: String,
    pub name: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CommentQuery {
    pub place: CommentPlace,
    /// Also the threads about the draft.
    pub drafts: bool,
    /// Only the threads that are resolved, or only those that are not.
    pub resolved: Option<bool>,
    /// Only threads that were started after this one.
    pub after: Option<String>,
    /// How many threads; each comes with all of its comments.
    pub limit: u32,
}

#[derive(Debug, Clone, Default)]
pub struct CommentPage {
    /// The oldest first, and so are the comments of each.
    pub threads: Vec<Vec<Comment>>,
    /// How many threads there are in all that are not resolved.
    pub open: u64,
    pub resolved: u64,
}

/// A deleted variant of an entry.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct Trashed {
    /// Names it in the trash. A later one was deleted later.
    pub id: String,
    pub entry_id: String,
    /// Empty when it was not localized.
    pub locale: String,
    pub collection: String,
    pub title: Option<String>,
    pub slug: Option<String>,
    /// The revision its draft was at.
    pub rev: i64,
    pub was_published: bool,
    /// Trees: the page it was under. That may be gone by now.
    pub parent_id: Option<String>,
    pub position: Option<String>,
    pub path: Option<String>,
    pub page_type: Option<String>,
    pub created_by: String,
    pub created_at: String,
    pub deleted_by: String,
    pub deleted_by_name: Option<String>,
    pub deleted_at: String,
}

#[derive(Debug, Clone)]
pub struct TrashQuery {
    pub collection: String,
    /// Only what this person created and was not published.
    pub unpublished_of: Option<String>,
    /// Only what was deleted before this one.
    pub before: Option<String>,
    pub limit: u32,
}

/// Brings a variant back from the trash.
#[derive(Debug, Clone)]
pub struct TrashRestore {
    pub collection: String,
    /// The [`Trashed::id`].
    pub id: String,
    /// The language it comes back in; empty for models that are not localized.
    pub locale: String,
    pub slug: Option<String>,
    pub data: Map<String, Value>,
    pub tree: bool,
    /// Trees: the page it goes under. Where it was before, it gets its old place among the others if that is free,
    /// else the last one.
    pub parent_id: Option<String>,
    pub page_type: Option<String>,
    pub by: String,
    pub at: String,
    pub revision: RevisionMeta,
    pub derived: Derived,
}

/// A move of a tree page: to another parent, to another place among its siblings, or both.
#[derive(Debug, Clone)]
pub struct EntryMove {
    pub collection: String,
    pub id: String,
    /// The variant's language; empty for models that are not localized.
    pub locale: String,
    pub expected_rev: Option<i64>,
    /// The new parent; `None` for the top level.
    pub parent_id: Option<String>,
    /// The sibling to place it after; `None` for the first place.
    pub after: Option<String>,
    pub by: String,
    pub at: String,
    pub revision: RevisionMeta,
}

/// What a save or publish derives from the data, written in the same transaction.
#[derive(Debug, Clone, Default)]
pub struct Derived {
    /// The entry's outgoing links (Markdown `entry:` links and relation fields).
    pub links: Vec<LinkRow>,
    /// The search document; `None` keeps the entry out of the index.
    pub search: Option<SearchDoc>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct LinkRow {
    pub target_id: String,
    /// The Markdown or relation field the link is in.
    pub field: String,
}

/// An entry's text for the search index: the original text for snippets and the indexed text
/// (the same, or stems in a language mode).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SearchDoc {
    pub title: String,
    /// The field `title` was read from; `None` when the entry has no title there.
    pub title_field: Option<String>,
    pub lead: String,
    pub body: String,
    pub title_idx: String,
    pub lead_idx: String,
    pub body_idx: String,
}

/// A publish: the draft at `expected_rev` becomes the published copy.
#[derive(Debug, Clone)]
pub struct Publish {
    pub collection: String,
    pub id: String,
    /// The variant's language; empty for models that are not localized.
    pub locale: String,
    pub expected_rev: i64,
    pub by: String,
    pub at: String,
    pub derived: Derived,
    /// The published Markdown fields as parsed trees (JSON), or `None`.
    pub md: Option<String>,
    /// Localized models: shared fields to put online in the entry's other published language
    /// variants, in the same transaction.
    pub shared: SharedFields,
}

/// What publishing needs besides the save that it goes with.
#[derive(Debug, Clone, Default)]
pub struct PublishWith {
    /// See [`Publish::md`].
    pub md: Option<String>,
    /// See [`Publish::shared`].
    pub shared: SharedFields,
}

/// A search request.
#[derive(Debug, Clone)]
pub struct SearchQuery {
    /// Where to look for what. Collections in several languages and those in none can need different words.
    pub parts: Vec<SearchPart>,
    /// `published` or `draft`.
    pub state: &'static str,
    /// Only variants in this language (and entries of models that are not localized).
    pub locale: Option<String>,
    /// Also entries that `locale` is missing for, in another language.
    pub fallback: Option<SearchFallback>,
    pub limit: u32,
    /// Skip this many results (the cursor).
    pub offset: u32,
}

/// Where to look for the entries that have no version in the language of a [`SearchQuery`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchFallback {
    /// The language they are looked up in instead.
    pub locale: String,
    /// What to look for there, in collections with languages only.
    pub parts: Vec<SearchPart>,
}

/// The words to look for in some collections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchPart {
    /// The FTS5 `MATCH` expression (quoted words only).
    pub expr: String,
    /// Only these collections; empty for all.
    pub collections: Vec<String>,
}

/// One search result, best first.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub entry_id: String,
    /// The variant's language; empty for models that are not localized.
    pub locale: String,
    pub collection: String,
    pub title: String,
    pub lead: String,
    pub body: String,
    pub rank: f64,
    /// Where the copy that was searched is.
    pub slug: Option<String>,
    pub path: Option<String>,
    pub status: EntryStatus,
}

/// One language variant of an entry, as lists show it.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct VariantStatus {
    #[serde(skip)]
    pub entry_id: String,
    pub locale: String,
    /// `draft` or `published`.
    pub status: String,
    /// Published, and the draft has changes since.
    pub changed: bool,
}

/// An entry that links to another.
#[derive(Debug, Clone, PartialEq)]
pub struct Backlink {
    /// The linking entry's id and the language of the variant that links.
    pub source_id: String,
    pub locale: String,
    pub collection: String,
    /// Fields the links are in.
    pub fields: Vec<String>,
}

/// Admin list filters over the links of the drafts, or of the published copies when the list is of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkFilter {
    /// Entries linking to an entry that no longer exists.
    Broken,
    /// Entries nothing links to that are not the top of a tree.
    Orphans,
}

/// Sets or clears the scheduled publish and unpublish of an entry's version (M14).
#[derive(Debug, Clone)]
pub struct Schedule {
    pub collection: String,
    pub id: String,
    pub locale: String,
    pub publish_at: Option<String>,
    pub unpublish_at: Option<String>,
    /// Who sets it; the publish runs as them.
    pub by: String,
}

/// What a due schedule does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleOp {
    Publish,
    Unpublish,
}

/// A schedule that came due, taken off its entry by [`crate::Store::take_due`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DueSchedule {
    pub collection: String,
    pub entry_id: String,
    pub locale: String,
    pub op: ScheduleOp,
    /// When it was due.
    pub at: String,
    /// Who scheduled it.
    pub by: String,
}

/// What a preview token grants: reading one entry version's draft through the public API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewGrant {
    pub collection: String,
    pub entry_id: String,
    pub locale: String,
    pub created_by: String,
    pub expires_at: String,
}

/// A content type created or changed through the admin API (not one from a model file).
#[derive(Debug, Clone, PartialEq)]
pub struct StoredModel {
    pub name: String,
    /// The definition as JSON, the same shape as a model file.
    pub definition: Value,
    pub created_by: String,
    pub created_at: String,
    pub updated_by: String,
    pub updated_at: String,
}

/// How much a collection holds (see [`crate::Store::count_entries`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EntryCount {
    pub entries: u64,
    pub trashed: u64,
}

/// A change to a stored model that rewrites the content it has, in one transaction (see
/// [`crate::Store::migrate_model`]).
#[derive(Clone)]
pub struct ModelMigration {
    pub model: StoredModel,
    /// The new form of an entry variant. Called for every variant, whatever its state.
    pub entry: RewriteEntryFn,
    /// The new form of one of its revisions.
    pub revision: RewriteRevisionFn,
    /// The new form of what people typed since the last version. `None`: it stays as it is.
    pub typed: Option<RewriteTypedFn>,
    /// The fields that get another name, by the one they had: the comments on them follow.
    pub renamed: std::collections::BTreeMap<String, String>,
    /// `false` rolls everything back at the end: only the report is wanted.
    pub commit: bool,
    /// Whether the public API served the model before or serves it now.
    pub public: bool,
}

pub type RewriteEntryFn = std::sync::Arc<dyn Fn(&Entry) -> RewrittenEntry + Send + Sync>;
pub type RewriteRevisionFn = std::sync::Arc<dyn Fn(&RevisionToRewrite) -> RewrittenRevision + Send + Sync>;

pub type RewriteTypedFn = std::sync::Arc<dyn Fn(TypedText) -> TypedText + Send + Sync>;

/// The shared text of a [`LiveDraft`], which means the same here.
#[derive(Debug, Clone, PartialEq)]
pub struct TypedText {
    pub doc: String,
    pub state: Vec<u8>,
    pub base: Vec<u8>,
    pub content: Value,
}

pub struct RewrittenEntry {
    pub data: Map<String, Value>,
    pub draft: Derived,
    /// The published copy, what it derives and its parsed Markdown; `None` when the entry has
    /// no published copy.
    pub published: Option<(Map<String, Value>, Derived, Option<String>)>,
}

pub struct RevisionToRewrite {
    pub data: Map<String, Value>,
    pub page_type: Option<String>,
    /// Whether this is the entry's draft or its published copy as it is now, not an older version.
    pub current: bool,
}

pub struct RewrittenRevision {
    pub data: Map<String, Value>,
    /// Whether content of an earlier field had to give way to a renamed one.
    pub dropped: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MigrationReport {
    /// Entry variants whose draft or published copy changed.
    pub entries: u64,
    pub revisions: u64,
    /// Revisions that lost content of an earlier field.
    pub dropped: u64,
}
