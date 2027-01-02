//! Storage for hazel-cms: the [`Store`] trait and its SQLite implementation.
//!
//! Everything the CMS persists goes through [`Store`]. The SQLite implementation uses sqlx with
//! SQL that also runs on Postgres wherever possible; the parts that cannot be portable (JSON
//! field filters, full-text search) are confined to clearly marked helpers, so a Postgres
//! backend later means implementing the trait, not rewriting the CMS.

mod blobs;
mod sqlite;
mod sqlite_addresses;
mod sqlite_auth;
mod sqlite_changes;
mod sqlite_comments;
mod sqlite_fields;
mod sqlite_live;
mod sqlite_media;
mod sqlite_models;
mod sqlite_notifications;
mod sqlite_plans;
mod sqlite_search;
mod sqlite_spaces;
mod sqlite_trash;
mod sqlite_tree;
mod sqlite_webhooks;
mod text;
mod types;

pub use blobs::{BlobStore, BlobStream, FsBlobStore, blob_key};
#[cfg(feature = "s3")]
pub use blobs::{S3BlobStore, S3Config};
pub use sqlite::{MIGRATIONS_TABLE, SqliteStore};
pub use types::*;

use std::collections::{BTreeMap, HashMap};

use async_trait::async_trait;
use hazel_cms_core::Entry;
use serde::Deserializer as _;
use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde_json::{Map, Value};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("not found")]
    NotFound,
    /// What would be restored from the trash is there already.
    #[error("this entry exists again; delete that one first")]
    Exists,
    /// The entry changed since the revision the caller expected. Carries the current entry.
    #[error("the entry was changed by someone else (now at rev {})", .0.rev)]
    Conflict(Box<Entry>),
    /// A unique slug or path is already taken. Carries the data field or system column.
    #[error("{0} is already in use")]
    Duplicate(&'static str),
    #[error("the parent entry does not exist in this collection")]
    ParentNotFound,
    #[error("an entry cannot be moved below itself")]
    Cycle,
    /// A page was moved below one that is still published below it.
    #[error("the page above this one is still published below it: publish that one first")]
    PublishedBelow,
    /// A move named a sibling to follow that is not a child of the new parent.
    #[error("`after` is not a page under the new parent")]
    NotASibling,
    #[error("the entry has child entries; move or delete them first")]
    HasChildren,
    #[error("this would leave the CMS without an admin")]
    LastAdmin,
    /// A shared space needs an owner while it has members.
    #[error("the space would have no owner left; make someone else an owner first")]
    LastOwner,
    #[error("the entry has as many comments as it can have; delete some first")]
    TooManyComments,
    #[error("media storage: {0}")]
    Blob(String),
    #[error("stored data is corrupt: {0}")]
    Corrupt(String),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Migrate(#[from] sqlx::migrate::MigrateError),
}

pub type Result<T, E = StoreError> = std::result::Result<T, E>;

/// Everything the CMS reads and writes. Implemented for SQLite by [`SqliteStore`].
///
/// The test suite in `tests/store.rs` runs against this trait, so a second backend can reuse it.
#[async_trait]
pub trait Store: Send + Sync + 'static {
    /// Creates the CMS's own tables, recording them in `hazel_migrations`.
    async fn migrate(&self) -> Result<()>;

    /// Inserts a new entry. For a tree, computes `path` and `position` from the parent.
    /// `NotFound` when it is for a shared space that does not exist (any more).
    async fn create_entry(&self, new: NewEntry) -> Result<Entry>;

    /// Finds one entry's variant in `locale` (`""` for models that are not localized), whatever
    /// its status.
    async fn get_entry(&self, collection: &str, locale: &str, lookup: Lookup<'_>) -> Result<Option<Entry>>;

    /// Every language variant of an entry, by locale.
    async fn entry_variants(&self, collection: &str, id: &str) -> Result<Vec<Entry>>;

    /// The language variants of these entries (of one collection): which exist, and whether
    /// each is published. Entries that are not localized are left out.
    async fn variant_status(&self, collection: &str, ids: &[String]) -> Result<Vec<VariantStatus>>;

    /// Makes a collection's stored variants match its model: a localized model's entries saved
    /// without a language get `default_locale`; a model that is no longer localized uses the
    /// default language's variants. Returns how many rows changed.
    async fn normalize_locales(&self, collection: &str, localized: bool, default_locale: &str) -> Result<u64>;

    /// Has an index for the lists of these fields, by model, and for no others, and returns how many were made or dropped.
    /// An index only makes lists faster: one that cannot be made is logged and is no error, and a store may have none.
    async fn index_fields(&self, _models: &BTreeMap<String, Vec<IndexedField>>) -> Result<usize> {
        Ok(0)
    }

    /// The languages added while the CMS runs, as [`Store::set_locales`] left them.
    async fn locales(&self) -> Result<Vec<String>>;

    /// Keeps the languages added while the CMS runs, and which one is the default from now on
    /// (`""` for none).
    async fn set_locales(&self, added: &[String], default_locale: &str) -> Result<()>;

    /// How many entries of these collections have a variant in `locale`.
    async fn count_locale(&self, collections: &[String], locale: &str) -> Result<u64>;

    /// The stored collection keys that start with `prefix` (see `Model::key`): one per space with
    /// entries in a model kept in spaces.
    async fn space_keys(&self, prefix: &str) -> Result<Vec<String>>;

    // --- Spaces ---

    /// Creates a space with its first owner.
    async fn create_space(&self, space: &Space, owner: &SpaceMember) -> Result<()>;
    async fn get_space(&self, id: &str) -> Result<Option<Space>>;
    async fn space_by_scope(&self, scope: &str) -> Result<Option<Space>>;
    /// The shared spaces `user` is in, by name.
    async fn list_spaces(&self, user: &str) -> Result<Vec<(Space, hazel_cms_core::SpaceRole)>>;
    /// Every space, for an operator.
    async fn shared_spaces(&self) -> Result<Vec<SpaceOverview>>;
    async fn rename_space(&self, id: &str, name: &str, at: &str) -> Result<Space>;
    /// How many entries and files a space has.
    async fn count_space(&self, scope: &str) -> Result<(u64, u64)>;
    /// Deletes a space with its members, every entry (with its history, links and search text) and
    /// every file's record. The files themselves are the caller's to delete.
    async fn delete_space(&self, scope: &str) -> Result<SpaceData>;
    async fn space_members(&self, id: &str) -> Result<Vec<SpaceMember>>;
    async fn space_member(&self, id: &str, user: &str) -> Result<Option<SpaceMember>>;
    /// `Duplicate` when they are in the space already.
    async fn add_space_member(&self, id: &str, member: &SpaceMember) -> Result<()>;
    /// Fails with `LastOwner` when no owner would be left.
    async fn set_space_role(&self, id: &str, user: &str, role: hazel_cms_core::SpaceRole) -> Result<SpaceMember>;
    /// Fails with `LastOwner` when no owner would be left.
    async fn remove_space_member(&self, id: &str, user: &str) -> Result<()>;
    /// The name the other members see for `user`.
    async fn set_member_name(&self, user: &str, name: &str) -> Result<()>;
    /// What [`Store::delete_person`] would delete, and what it would be refused for.
    async fn person_spaces(&self, user: &str) -> Result<PersonSpaces>;
    /// Removes a person from every space, and deletes their personal space and those nobody else
    /// is in. `LastOwner` while others are in a space that only they own.
    async fn delete_person(&self, user: &str) -> Result<SpaceData>;

    /// One page of a collection's entries.
    async fn list_entries(&self, query: &ListQuery) -> Result<Page>;

    /// Saves new draft data (bumping `rev`); for a tree, also moves or renames the entry and
    /// rewrites the paths of its whole subtree in the same transaction.
    async fn update_entry(&self, update: EntryUpdate) -> Result<Entry>;

    /// Creates or replaces a singleton's draft. Returns the entry and whether it was created.
    async fn put_singleton(&self, put: SingletonPut) -> Result<(Entry, bool)>;

    /// Moves an entry's variant in a language to the trash, with its history and what is typed into it. Refused for a
    /// tree page with children.
    async fn delete_entry(&self, delete: EntryDelete) -> Result<()>;

    // --- Trash ---

    /// The deleted variants of a collection, the latest first.
    async fn list_trash(&self, query: &TrashQuery) -> Result<Vec<Trashed>>;

    /// One of them, with the data its draft had.
    async fn get_trashed(&self, collection: &str, id: &str) -> Result<Option<(Trashed, Map<String, Value>)>>;

    /// Brings a deleted variant back under its entry id, as a draft and with its history. `NotFound` when it is not in
    /// the trash, `Exists` when the entry has a variant in that language again. When it exists in other languages, it
    /// takes their place in the tree and their type.
    async fn restore_entry(&self, restore: TrashRestore) -> Result<Entry>;

    /// Deletes something in the trash for good; `NotFound` when it is not there.
    async fn delete_trashed(&self, collection: &str, id: &str) -> Result<()>;

    /// Deletes for good what was deleted before `before`; returns how many variants.
    async fn prune_trash(&self, before: &str) -> Result<u64>;

    // --- Comments ---
    //
    // They go into the trash and come back with the version of the entry that they are on, and are not part of its
    // history.

    async fn comments(&self, query: &CommentQuery) -> Result<CommentPage>;

    /// The whole thread that the comment `id` is in, from the one that starts it.
    async fn comment_thread(&self, place: &CommentPlace, id: &str) -> Result<Option<Vec<Comment>>>;

    /// Adds all of these comments, or none. An answer opens its thread again when that was resolved. `NotFound` when the
    /// version or the thread does not exist (any more), `TooManyComments` when the version would have more than `limit`.
    ///
    /// Those named with a comment hear about it, and its writer has read the thread, unless an agent wrote it for them.
    async fn add_comments(&self, comments: &[(Comment, Vec<Notify>)], limit: u32) -> Result<()>;

    /// Notes that the draft says now what the thread suggested, and resolves it.
    async fn comment_applied(&self, thread: &str, by: &CommentWriter, at: &str) -> Result<()>;

    /// Who had heard about the comment and does not any more.
    async fn edit_comment(&self, id: &str, edit: &CommentEdit<'_>) -> Result<Vec<String>>;

    /// `by` resolves a thread, `None` opens it again.
    async fn resolve_comments(&self, thread: &str, by: Option<&CommentWriter>, at: &str) -> Result<()>;

    /// A comment that others answered stays without its text and who wrote it, until these are gone too.
    /// Nobody hears about it any more; the answer is who had.
    async fn delete_comment(&self, id: &str, at: &str) -> Result<Vec<String>>;

    /// Like [`Store::delete_comment`], with all the answers.
    async fn delete_comment_thread(&self, thread: &str) -> Result<Vec<String>>;

    /// What someone heard about comments, the newest first, in the places they may read now; and how many threads have
    /// something unread there.
    async fn notifications(&self, query: &NotificationQuery<'_>) -> Result<(Vec<Notification>, u64)>;

    /// Whether anything of it was unread.
    async fn read_notifications(&self, user: &str, what: &ReadUpTo, at: &str) -> Result<bool>;

    /// Of everyone, the oldest first, after `seq`.
    async fn notifications_after(&self, seq: i64, limit: u32) -> Result<Vec<NewNotification>>;

    /// Forgets what was read before `read_before`.
    async fn prune_notifications(&self, read_before: &str) -> Result<u64>;

    /// Copies the draft to the published copy, if the draft is still at `expected_rev`, and
    /// with it the slug, parent and path the public API serves. In a tree, published
    /// descendants' public paths follow a renamed or moved page.
    async fn publish_entry(
        &self,
        collection: &str,
        id: &str,
        locale: &str,
        expected_rev: i64,
        by: &str,
        at: &str,
    ) -> Result<Entry> {
        self.publish(Publish {
            collection: collection.to_owned(),
            id: id.to_owned(),
            locale: locale.to_owned(),
            expected_rev,
            by: by.to_owned(),
            at: at.to_owned(),
            derived: Derived::default(),
            md: None,
            shared: SharedFields::default(),
        })
        .await
    }

    /// Publishes the draft, with what it derives (links, search text, parsed Markdown).
    async fn publish(&self, p: Publish) -> Result<Entry>;

    /// Rewrites what an entry derives, for a reindex: the draft's, and the published copy's
    /// when it has one (`None` leaves the published rows as they are).
    async fn set_derived(
        &self,
        collection: &str,
        id: &str,
        locale: &str,
        draft: &Derived,
        published: Option<(&Derived, Option<&str>)>,
    ) -> Result<()>;

    /// Makes the search index use `tokenizer`, recreating it (empty) when the stored mode is
    /// not `mode`. Returns whether it did: the caller then reindexes every entry, and says so with
    /// [`Store::search_rebuilt`].
    async fn configure_search(&self, mode: &str, tokenizer: &str) -> Result<bool>;

    /// The index is complete for `mode`. Until then every start makes it anew, so one that was stopped halfway
    /// leaves no pages out.
    async fn search_rebuilt(&self, mode: &str) -> Result<()>;

    /// Tidies up the search index after many saves, so that searches stay fast. Called every 15 minutes.
    async fn tidy_search(&self) -> Result<()> {
        Ok(())
    }

    /// Full-text search, best first. SQLite: FTS5 with bm25.
    async fn search(&self, q: &SearchQuery) -> Result<Vec<SearchHit>>;

    /// The entries that link to `target_id` in their `state` copy (`draft` or `published`);
    /// with `locale`, only variants in that language and entries that are not localized.
    async fn backlinks(&self, target_id: &str, state: &str, locale: Option<&str>) -> Result<Vec<Backlink>>;

    /// Entries by id, in any collection, one variant each: the first of `locales` it has (an
    /// entry that is not localized always matches). Missing ids are left out.
    async fn get_entries(&self, ids: &[String], locales: &[String]) -> Result<Vec<Entry>>;

    /// Entries of `collections` whose draft title field (`title_field` per collection) equals
    /// `title`, ignoring case, one variant each as [`Store::get_entries`] picks. For resolving
    /// `[[Title]]` links.
    async fn find_by_title(&self, collections: &[(&str, &str)], title: &str, locales: &[String]) -> Result<Vec<Entry>>;

    /// An entry's revisions, newest first, older than `before` when given. With `published_only`, those that
    /// were published at some time.
    async fn list_revisions(
        &self,
        collection: &str,
        entry_id: &str,
        locale: &str,
        published_only: bool,
        before: Option<i64>,
        limit: u32,
    ) -> Result<Vec<Revision>>;

    /// One revision of an entry.
    async fn get_revision(&self, collection: &str, entry_id: &str, locale: &str, rev: i64) -> Result<Option<Revision>>;

    /// What is being typed into the version of an entry in the row `row_id`, when it is not all saved.
    async fn live_draft(&self, row_id: &str) -> Result<Option<LiveDraft>>;
    /// `NotFound` when the version does not exist (any more).
    async fn put_live_draft(&self, draft: LiveDraft) -> Result<()>;
    /// Removes what is being typed into the version in the row `row_id`; `NotFound` when that is not the one in `locale`
    /// (any more).
    async fn delete_live_draft(&self, row_id: &str, locale: &str) -> Result<()>;

    /// Which of these entry ids, of any collection, have a published copy (in any language).
    async fn published_ids(&self, ids: &[String]) -> Result<std::collections::HashSet<String>>;

    /// Events after `seq`, oldest first, at most `limit`.
    async fn events_after(&self, seq: i64, limit: u32) -> Result<Vec<ContentEvent>>;

    /// The oldest and newest `seq` in the event log; `None` while it is empty.
    async fn event_bounds(&self) -> Result<Option<(i64, i64)>>;

    /// The newest events of `collections` first, older than the event `before` when given, each
    /// with what people need to recognise it: the entry's title, who made it and why. With `published_only`,
    /// only what changed for those who read the published copies, with the title of these.
    async fn recent_changes(
        &self,
        collections: &[ChangesOf<'_>],
        published_only: bool,
        before: Option<i64>,
        limit: u32,
    ) -> Result<Vec<RecentChange>>;

    /// Deletes events older than `before` (RFC 3339), always keeping the newest one.
    async fn prune_events(&self, before: &str) -> Result<u64>;

    /// The `seq` of the newest committed event, updated after every write commits. Streams wait
    /// on it, then read the log, so nothing is missed between two reads.
    fn changes(&self) -> tokio::sync::watch::Receiver<i64>;

    /// Moves a tree page under another parent and/or among its siblings. A new parent is a
    /// save (a new revision, the draft path changes); a reorder only rewrites the position.
    async fn move_entry(&self, mv: EntryMove) -> Result<Entry>;

    /// Every page of a tree collection, in no particular order. `Published` reads each page's
    /// published parent, path, slug and title (pages never published keep their draft ones,
    /// so callers can walk past them).
    /// Every page of a tree once, in the first of `locales` it has.
    async fn tree_nodes(
        &self,
        collection: &str,
        locales: &[String],
        source: Source,
        title_field: Option<&str>,
    ) -> Result<Vec<TreeNode>>;

    /// The ancestors of a tree page, root first, read as [`Store::tree_nodes`] does.
    async fn ancestors(
        &self,
        collection: &str,
        id: &str,
        locales: &[String],
        source: Source,
        title_field: Option<&str>,
    ) -> Result<Vec<TreeNode>>;

    /// Clears the published copy. When no language of the entry has one left, it is not public any more
    /// either (see [`Store::set_public`]).
    async fn unpublish_entry(&self, collection: &str, id: &str, locale: &str, by: &str, at: &str) -> Result<Entry>;

    /// Whether everyone may read what is published of an entry kept in a space, in all its languages. Returns
    /// whether that changed: an entry of which nothing is published cannot be made public.
    async fn set_public(&self, collection: &str, id: &str, public: bool) -> Result<bool>;

    // --- Scheduling and preview (M14) ---

    /// Sets (or with `None`s clears) a version's scheduled publish and unpublish.
    async fn set_schedule(&self, schedule: &Schedule) -> Result<Entry>;

    /// Takes up to `limit` schedules due at `now` off their entries, oldest first, so that two
    /// processes never run the same one.
    async fn take_due(&self, now: &str, limit: u32) -> Result<Vec<DueSchedule>>;

    /// Notes on the version why a schedule that [`Store::take_due`] gave did not run (`Entry::schedule_failed`), until it is
    /// scheduled, published or unpublished again. A store that does not say how keeps nothing.
    async fn schedule_failed(&self, due: &DueSchedule, why: &serde_json::Value) -> Result<()> {
        let _ = (due, why);
        Ok(())
    }

    /// Stores a preview token (its SHA-256, hex) for a grant.
    async fn create_preview(&self, token_hash: &str, grant: &PreviewGrant, at: &str) -> Result<()>;

    /// The grant of an unexpired preview token.
    async fn get_preview(&self, token_hash: &str, now: &str) -> Result<Option<PreviewGrant>>;

    /// Deletes preview tokens that expired before `now`.
    async fn prune_previews(&self, now: &str) -> Result<u64>;

    // --- Users, sessions, API keys, audit (M2) ---

    /// Creates the user on first sight, else refreshes email, name and `last_seen_at`.
    async fn upsert_user(
        &self,
        issuer: &str,
        subject: &str,
        email: Option<&str>,
        email_verified: bool,
        name: Option<&str>,
        at: &str,
    ) -> Result<User>;
    /// Whoever last signed in with this address, if their login provider has verified it.
    async fn find_user_by_email(&self, email: &str) -> Result<Option<User>>;
    async fn get_user(&self, id: &str) -> Result<Option<User>>;
    async fn find_user(&self, issuer: &str, subject: &str) -> Result<Option<User>>;
    async fn list_users(&self) -> Result<Vec<User>>;
    /// Sets a user's role and collection limit. Refuses with [`StoreError::LastAdmin`] to leave
    /// the CMS without an admin, once it has one.
    async fn set_user_role(
        &self,
        id: &str,
        role: Option<hazel_cms_core::Role>,
        collections: Option<Vec<String>>,
    ) -> Result<User>;
    /// Sets or removes the role the login provider's claim gives, keeping the collection limit.
    /// Marks the user's role as given by the claim until [`Store::set_user_role`] sets one.
    /// Refuses to remove the last admin.
    async fn set_claim_role(&self, id: &str, role: Option<hazel_cms_core::Role>) -> Result<User>;
    /// Deletes a user and their sessions. Refuses to delete the last admin.
    async fn delete_user(&self, id: &str) -> Result<()>;
    async fn touch_user(&self, id: &str, at: &str) -> Result<()>;

    async fn create_session(&self, session: NewSession) -> Result<()>;
    async fn get_session(&self, token_hash: &str) -> Result<Option<Session>>;
    async fn touch_session(&self, token_hash: &str, at: &str) -> Result<()>;
    async fn delete_session(&self, token_hash: &str) -> Result<()>;
    /// Removes sessions whose absolute lifetime ended before `now`, or idle since `idle_before`.
    async fn prune_sessions(&self, now: &str, idle_before: &str) -> Result<u64>;

    async fn put_login_state(&self, state: LoginState) -> Result<()>;
    /// Returns and removes a login state (each can be used once).
    async fn take_login_state(&self, state: &str) -> Result<Option<LoginState>>;
    async fn prune_login_states(&self, created_before: &str) -> Result<u64>;

    async fn create_api_key(&self, key: ApiKey) -> Result<()>;
    async fn find_api_key(&self, prefix: &str) -> Result<Option<ApiKey>>;
    async fn list_api_keys(&self) -> Result<Vec<ApiKey>>;
    async fn revoke_api_key(&self, id: &str, at: &str) -> Result<ApiKey>;
    async fn touch_api_key(&self, id: &str, at: &str) -> Result<()>;

    /// Appends to the audit log; returns the entry's `seq`.
    async fn append_audit(&self, entry: AuditEntry) -> Result<i64>;
    /// Newest first, entries with `seq < before` when given.
    async fn list_audit(&self, before: Option<i64>, limit: u32) -> Result<Vec<AuditEntry>>;

    /// `NotFound` when it is for a shared space that does not exist (any more).
    async fn create_media(&self, media: Media) -> Result<()>;
    /// Whether any media item has these bytes (by SHA-256).
    async fn media_hash_is_used(&self, hash: &str) -> Result<bool>;
    async fn get_media(&self, id: &str) -> Result<Option<Media>>;
    async fn get_media_many(&self, ids: &[String]) -> Result<Vec<Media>>;
    /// The oldest media item with these bytes (by SHA-256) and this filename, in the space with the scope `space`, or
    /// for `None` in the shared library.
    async fn find_media(&self, hash: &str, filename: &str, space: Option<&str>) -> Result<Option<Media>>;
    /// Newest first.
    async fn list_media(&self, query: &MediaQuery) -> Result<Vec<Media>>;
    /// Sets the alt text and filename. The time it has been unused starts again.
    async fn update_media(&self, id: &str, alt: &str, filename: &str, at: &str) -> Result<Media>;
    /// Deletes the record, unless an entry still refers to it (`Err` with the uses then is not
    /// used: check [`Store::media_uses`] first). Returns whether another record still holds the
    /// same bytes; when none does, the caller deletes the blob.
    async fn delete_media(&self, id: &str) -> Result<bool>;
    /// Notes since when each media item is unused, and deletes the records of those unused since `before` or longer. An
    /// item is used while an entry mentions it in its draft, its published copy, a stored revision or a live draft,
    /// and while an entry in the trash does.
    async fn delete_unused_media(&self, before: &str, now: &str) -> Result<DeletedMedia>;
    /// Entries whose draft or published copy mention the media id, those in the trash too.
    async fn media_uses(&self, id: &str) -> Result<Vec<MediaUse>>;
    /// Whether an entry in one of `collections` mentions the media id, in its draft or published
    /// copy.
    async fn media_is_used(&self, id: &str, collections: &[String]) -> Result<bool>;
    /// Whether a published copy of an entry in one of `collections` mentions the media id. With
    /// the collections of the public API, this is what makes a file public. A file of a space
    /// counts only for entries of that space, and with `to_everyone`, only for those made public.
    async fn media_is_published(&self, id: &str, collections: &[&str], to_everyone: bool) -> Result<bool>;
    /// Stores what an image analysis found, on every record with these bytes.
    async fn set_media_image_info(&self, hash: &str, info: &MediaImageInfo) -> Result<()>;
    /// How many resized variants of these bytes are stored.
    async fn media_variant_count(&self, hash: &str) -> Result<u64>;
    /// Records a resized variant stored in the blob store under `key`.
    async fn add_media_variant(&self, hash: &str, key: &str, size: i64, at: &str) -> Result<()>;
    /// Forgets the variants of these bytes and returns their blob keys, for the caller to delete.
    async fn take_media_variants(&self, hash: &str) -> Result<Vec<String>>;

    // --- Webhooks (M7) ---

    async fn create_webhook(&self, webhook: Webhook) -> Result<()>;
    async fn get_webhook(&self, id: &str) -> Result<Option<Webhook>>;
    /// Oldest first.
    async fn list_webhooks(&self) -> Result<Vec<Webhook>>;
    /// Saves every field but `id`, `created_*` and `last_seq` (which only moves forward).
    async fn update_webhook(&self, webhook: Webhook) -> Result<Webhook>;
    /// Deletes a webhook and its delivery log.
    async fn delete_webhook(&self, id: &str) -> Result<()>;
    /// Moves a webhook's `last_seq` forward and, in the same transaction, queues a delivery of
    /// the events it covered (none when no event matched). So each event is queued once, even
    /// across restarts.
    async fn queue_webhook_events(
        &self,
        webhook_id: &str,
        last_seq: i64,
        delivery: Option<WebhookDelivery>,
    ) -> Result<()>;
    /// Queues a delivery outside the event log (a test ping).
    async fn add_webhook_delivery(&self, delivery: WebhookDelivery) -> Result<()>;
    /// A webhook's deliveries, newest first, older than the delivery id `before`.
    async fn list_webhook_deliveries(
        &self,
        webhook_id: &str,
        before: Option<&str>,
        limit: u32,
    ) -> Result<Vec<WebhookDelivery>>;
    async fn get_webhook_delivery(&self, id: &str) -> Result<Option<WebhookDelivery>>;
    /// Pending deliveries of active webhooks whose next attempt is due at `now`, oldest first.
    async fn due_webhook_deliveries(&self, now: &str, limit: u32) -> Result<Vec<WebhookDelivery>>;
    /// When the next pending delivery of an active webhook is due.
    async fn next_webhook_attempt(&self) -> Result<Option<String>>;
    /// Records one attempt (adds 1 to `attempts`).
    async fn record_webhook_attempt(&self, id: &str, attempt: DeliveryAttempt) -> Result<()>;
    /// Sends a delivery again from its first attempt.
    async fn retry_webhook_delivery(&self, id: &str, at: &str) -> Result<WebhookDelivery>;
    /// Deletes finished deliveries created before `before`.
    async fn prune_webhook_deliveries(&self, before: &str) -> Result<u64>;

    // --- Content types created through the admin API ---

    /// Every stored model, by name.
    async fn list_models(&self) -> Result<Vec<StoredModel>>;
    /// Creates a model or replaces its definition; `created_*` of an existing one are kept.
    /// Logs an event of the op `model`; `public` says whether the public API served or serves it.
    async fn put_model(&self, model: StoredModel, public: bool) -> Result<StoredModel>;
    /// Saves a model's new definition and rewrites its entries, their published copies, their
    /// revisions and what they derive, all or nothing. Revision numbers and dates stay.
    async fn migrate_model(&self, migration: ModelMigration) -> Result<MigrationReport>;
    /// [`StoreError::NotFound`] when there is no such stored model. Logs an event as
    /// [`Store::put_model`] does.
    async fn delete_model(&self, name: &str, by: &str, public: bool) -> Result<()>;
    /// Drops a model's stored definition because a model file has the same one now. Its entries
    /// stay, and nothing is logged.
    async fn release_model(&self, name: &str) -> Result<()>;
    /// How many entries each of these collections has, and how many are in the trash. An entry in
    /// several languages counts once.
    async fn count_entries(&self, collections: &[&str]) -> Result<HashMap<String, EntryCount>>;
}

pub(crate) fn json_object(text: &str) -> Result<Map<String, Value>> {
    json_fields(text, None)
}

/// A JSON object, with only its `fields` if given. Those left out are skipped without being built.
pub(crate) fn json_fields(text: &str, fields: Option<&[&str]>) -> Result<Map<String, Value>> {
    struct Fields<'a>(Option<&'a [&'a str]>);
    impl<'de> Visitor<'de> for Fields<'_> {
        type Value = Map<String, Value>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a JSON object")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut from: A) -> std::result::Result<Self::Value, A::Error> {
            let mut map = Map::new();
            while let Some(key) = from.next_key::<String>()? {
                if self.0.is_none_or(|f| f.contains(&key.as_str())) {
                    map.insert(key, from.next_value()?);
                } else {
                    from.next_value::<IgnoredAny>()?;
                }
            }
            Ok(map)
        }
    }
    let mut json = serde_json::Deserializer::from_str(text);
    json.deserialize_map(Fields(fields))
        .and_then(|map| json.end().map(|()| map))
        .map_err(|e| StoreError::Corrupt(format!("entry data: {e}")))
}
