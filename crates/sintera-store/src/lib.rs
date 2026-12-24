//! Storage for sintera CMS: the [`Store`] trait and its SQLite implementation.
//!
//! Everything the CMS persists goes through [`Store`]. The SQLite implementation uses sqlx with
//! SQL that also runs on Postgres wherever possible; the parts that cannot be portable (JSON
//! field filters, full-text search) are confined to clearly marked helpers, so a Postgres
//! backend later means implementing the trait, not rewriting the CMS.

mod sqlite;
mod types;

pub use sqlite::{MIGRATIONS_TABLE, SqliteStore};
pub use types::*;

use async_trait::async_trait;
use serde_json::{Map, Value};
use sintera_core::Entry;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("not found")]
    NotFound,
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
    #[error("the entry has child entries; move or delete them first")]
    HasChildren,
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
    /// Creates the CMS's own tables, recording them in `sintera_migrations`.
    async fn migrate(&self) -> Result<()>;

    /// Inserts a new entry. For a tree, computes `path` and `position` from the parent.
    async fn create_entry(&self, new: NewEntry) -> Result<Entry>;

    /// Finds one entry of a collection, whatever its status.
    async fn get_entry(&self, collection: &str, lookup: Lookup<'_>) -> Result<Option<Entry>>;

    /// One page of a collection's entries.
    async fn list_entries(&self, query: &ListQuery) -> Result<Page>;

    /// Saves new draft data (bumping `rev`); for a tree, also moves or renames the entry and
    /// rewrites the paths of its whole subtree in the same transaction.
    async fn update_entry(&self, update: EntryUpdate) -> Result<Entry>;

    /// Creates or replaces a singleton's draft. Returns the entry and whether it was created.
    async fn put_singleton(&self, put: SingletonPut) -> Result<(Entry, bool)>;

    /// Deletes an entry. Refused for a tree entry with children.
    async fn delete_entry(&self, collection: &str, id: &str, expected_rev: Option<i64>) -> Result<()>;

    /// Copies the draft to the published copy, if the draft is still at `expected_rev`.
    async fn publish_entry(&self, collection: &str, id: &str, expected_rev: i64, by: &str, at: &str) -> Result<Entry>;

    /// Clears the published copy.
    async fn unpublish_entry(&self, collection: &str, id: &str, by: &str, at: &str) -> Result<Entry>;
}

pub(crate) fn json_object(text: &str) -> Result<Map<String, Value>> {
    match serde_json::from_str(text) {
        Ok(Value::Object(m)) => Ok(m),
        Ok(_) => Err(StoreError::Corrupt("entry data is not a JSON object".into())),
        Err(e) => Err(StoreError::Corrupt(e.to_string())),
    }
}
