use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use async_trait::async_trait;
use hazel_cms_core::{Entry, EntryStatus, fractional};
use serde_json::Value;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{QueryBuilder, Sqlite, SqliteConnection};

use crate::sqlite_fields::{Indexed, Plan, key_sql, push_of, utc_sql, value_sql};
use crate::types::*;
use crate::{Result, Store, StoreError, json_fields, json_object};

/// The table that records the CMS's applied migrations. Separate from sqlx's default
/// `_sqlx_migrations`, so a host app's own sqlx migrations in the same file never collide.
pub const MIGRATIONS_TABLE: &str = "hazel_migrations";

/// What an [`Entry`] is made of, with expressions for the content: the draft, the published copy and its parsed trees.
macro_rules! columns {
    ($data:literal, $published:literal, $md:literal) => {
        concat!(
            "hazel_entries.id AS row_id, COALESCE(entry_id, hazel_entries.id) AS id, locale, collection, \
             slug, status, rev, published_rev, parent_id, \
             position, path, created_by, updated_by, created_at, updated_at, published_at, published_slug, \
             published_parent_id, published_path, page_type, published_page_type, \
             publish_at, unpublish_at, schedule_by, schedule_failed, is_public, ",
            $data,
            " AS data, ",
            $published,
            " AS published, ",
            $md,
            " AS published_md"
        )
    };
}
/// The columns of an entry. `id` is the shared entry id (parent ids are entry ids too); the
/// row's own key is `row_id`. Only for queries whose
/// `FROM` names `hazel_entries` without an alias.
///
/// Where a query names a collection and an entry or a parent, it says `+collection`: SQLite would otherwise look
/// through the whole collection when it cannot tell which index is the better one.
const COLUMNS: &str = columns!("data", "published", "published_md");

/// The columns of a list, without the content it leaves out: most of an entry is that, and reading it takes the longest.
fn list_columns(query: &ListQuery) -> &'static str {
    match (&query.content, query.source) {
        (Content::Whole, _) => COLUMNS,
        (Content::Shown { md: true, .. }, Source::Published) => columns!("'{}'", "published", "published_md"),
        (Content::Shown { .. }, Source::Published) => columns!("'{}'", "published", "NULL"),
        (Content::Shown { .. }, Source::Draft) => columns!("data", "iif(published IS NULL, NULL, '{}')", "NULL"),
    }
}

/// The SQLite implementation of [`Store`].
#[derive(Debug, Clone)]
pub struct SqliteStore {
    pool: SqlitePool,
    changes: std::sync::Arc<tokio::sync::watch::Sender<i64>>,
    /// SQLite has one writer at a time. Writes wait for each other here, in order and without a connection:
    /// waiting in SQLite, a few of them would hold every connection of the pool, and reads would wait too.
    writer: std::sync::Arc<tokio::sync::Mutex<()>>,
    /// The default language (set by [`Store::normalize_locales`]), whose slug a tree path uses
    /// for an ancestor without a version in a page's language.
    default_locale: std::sync::Arc<std::sync::RwLock<String>>,
    /// The fields with an index (set by [`Store::index_fields`]).
    indexed: std::sync::Arc<std::sync::RwLock<Indexed>>,
}

fn changes_channel() -> std::sync::Arc<tokio::sync::watch::Sender<i64>> {
    std::sync::Arc::new(tokio::sync::watch::channel(0).0)
}

/// Starts a query that gives all rows of the one in the parentheses as a single text, each with the fields of [`Row`] in
/// their order: sqlx takes longer to hand over each row and value than SQLite to read it.
const AS_ONE: &str = "SELECT json_group_array(json_array(row_id, id, locale, collection, slug, status, data, published, \
         rev, published_rev, parent_id, position, path, created_by, updated_by, created_at, updated_at, \
         published_at, published_slug, published_parent_id, published_path, published_md, page_type, \
         published_page_type, publish_at, unpublish_at, schedule_by, schedule_failed, json(iif(is_public, \
         'true', 'false')))) FROM (";

#[derive(sqlx::FromRow, serde::Deserialize)]
struct Row {
    row_id: String,
    id: String,
    locale: String,
    collection: String,
    slug: Option<String>,
    status: String,
    data: String,
    published: Option<String>,
    rev: i64,
    published_rev: Option<i64>,
    parent_id: Option<String>,
    position: Option<String>,
    path: Option<String>,
    created_by: String,
    updated_by: String,
    created_at: String,
    updated_at: String,
    published_at: Option<String>,
    published_slug: Option<String>,
    published_parent_id: Option<String>,
    published_path: Option<String>,
    published_md: Option<String>,
    page_type: Option<String>,
    published_page_type: Option<String>,
    publish_at: Option<String>,
    unpublish_at: Option<String>,
    schedule_by: Option<String>,
    schedule_failed: Option<String>,
    is_public: bool,
}

impl TryFrom<Row> for Entry {
    type Error = StoreError;
    fn try_from(r: Row) -> Result<Entry> {
        r.entry(None)
    }
}

impl Row {
    /// The entry, with only some `fields` of its content.
    fn entry(self, fields: Option<&[&str]>) -> Result<Entry> {
        let r = self;
        let json_object = |text: &str| json_fields(text, fields);
        Ok(Entry {
            status: EntryStatus::from_str(&r.status).map_err(StoreError::Corrupt)?,
            data: json_object(&r.data)?,
            published: r.published.as_deref().map(json_object).transpose()?,
            id: r.id,
            locale: r.locale,
            row_id: r.row_id,
            collection: r.collection,
            slug: r.slug,
            rev: r.rev,
            published_rev: r.published_rev,
            parent_id: r.parent_id,
            position: r.position,
            path: r.path,
            created_by: r.created_by,
            updated_by: r.updated_by,
            created_at: r.created_at,
            updated_at: r.updated_at,
            published_at: r.published_at,
            published_slug: r.published_slug,
            published_parent_id: r.published_parent_id,
            published_path: r.published_path,
            published_md: r.published_md,
            page_type: r.page_type,
            published_page_type: r.published_page_type,
            publish_at: r.publish_at,
            unpublish_at: r.unpublish_at,
            schedule_by: r.schedule_by,
            // (written by this store only)
            schedule_failed: r.schedule_failed.and_then(|t| serde_json::from_str(&t).ok()),
            is_public: r.is_public,
        })
    }
}

/// Creates a missing database file readable by its owner only: it holds sessions and drafts.
/// SQLite gives its journal files the same mode. An existing file keeps the mode it has.
fn create_private(path: &Path) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    match options.open(path) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => Err(e),
        _ => Ok(()),
    }
}

impl SqliteStore {
    /// Opens (creating if missing) a database file of its own, in WAL mode.
    pub async fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent()
            && !dir.as_os_str().is_empty()
        {
            std::fs::create_dir_all(dir).map_err(|e| StoreError::Database(sqlx::Error::Io(e)))?;
        }
        create_private(path).map_err(|e| StoreError::Database(sqlx::Error::Io(e)))?;
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(8)
            // A file does not hang up, and asking takes a trip to the connection's thread before every query.
            .test_before_acquire(false)
            .after_connect(|conn, _| Box::pin(crate::sqlite_plans::keep_plans(conn)))
            .connect_with(options)
            .await?;
        Ok(Self {
            pool,
            changes: changes_channel(),
            writer: Default::default(),
            default_locale: Default::default(),
            indexed: Default::default(),
        })
    }

    /// An in-memory database, for tests.
    pub async fn memory() -> Result<Self> {
        let options = SqliteConnectOptions::from_str("sqlite::memory:")?.foreign_keys(true);
        // One connection: each in-memory connection would otherwise be its own database.
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .idle_timeout(None)
            .max_lifetime(None)
            .connect_with(options)
            .await?;
        Ok(Self {
            pool,
            changes: changes_channel(),
            writer: Default::default(),
            default_locale: Default::default(),
            indexed: Default::default(),
        })
    }

    /// Uses a pool the host app owns. The host decides the pool's settings; enable foreign keys
    /// (sqlx does by default) and a busy timeout. Queries run faster with SQLite's `SQLITE_DBCONFIG_ENABLE_QPSG` on, which
    /// [`SqliteStore::open`] turns on.
    pub fn from_pool(pool: SqlitePool) -> Self {
        Self {
            pool,
            changes: changes_channel(),
            writer: Default::default(),
            default_locale: Default::default(),
            indexed: Default::default(),
        }
    }

    /// How a list uses the indexes of fields.
    pub(crate) async fn plan(&self, query: &ListQuery) -> Result<Plan> {
        let model = query.collection.split('~').next().unwrap_or_default();
        let fields = self.indexed.read().ok().and_then(|i| i.get(model).cloned());
        let data_col = query.source.data_column();
        Plan::new(&self.pool, query, data_col, &fields.unwrap_or_default()).await
    }

    /// The statement of [`Store::list_entries`], after `start` (`EXPLAIN QUERY PLAN `, in a test).
    pub(crate) fn list_query(&self, start: &str, query: &ListQuery, plan: &Plan) -> Result<QueryBuilder<Sqlite>> {
        let data_col = match query.source {
            Source::Draft => "data",
            Source::Published => "published",
        };
        let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(format!(
            "{start}SELECT {} FROM hazel_entries WHERE ",
            list_columns(query)
        ));
        qb.push(if query.parent.is_some() {
            "+collection = "
        } else {
            "collection = "
        });
        qb.push_bind(query.collection.clone());
        match (&query.locale, &query.fallback) {
            (Some(locale), Some(fallback)) if fallback != locale => {
                let published = if query.source == Source::Published {
                    " AND o.published IS NOT NULL"
                } else {
                    ""
                };
                qb.push(" AND (locale = ").push_bind(locale.clone());
                qb.push(" OR (locale = ").push_bind(fallback.clone());
                qb.push(
                    " AND NOT EXISTS (SELECT 1 FROM hazel_entries o WHERE o.entry_id = hazel_entries.entry_id \
                     AND o.locale = ",
                );
                qb.push_bind(locale.clone()).push(format!("{published})))"));
            }
            (Some(locale), _) => {
                qb.push(" AND locale = ").push_bind(locale.clone());
            }
            (None, _) => {}
        }
        if query.source == Source::Published {
            qb.push(" AND published IS NOT NULL");
        }
        if let Some(status) = query.status {
            qb.push(" AND status = ").push_bind(status.as_str());
        }
        if query.scheduled {
            qb.push(" AND (publish_at IS NOT NULL OR unpublish_at IS NOT NULL OR schedule_failed IS NOT NULL)");
        }
        let (state, path, parent) = match query.source {
            Source::Draft => ("draft", "path", "parent_id"),
            Source::Published => ("published", "published_path", "published_parent_id"),
        };
        match query.links {
            Some(LinkFilter::Broken) => {
                qb.push(format!(
                    " AND EXISTS (SELECT 1 FROM hazel_links l WHERE l.source_id = hazel_entries.id \
                     AND l.state = '{state}' AND NOT EXISTS (SELECT 1 FROM hazel_entries t WHERE t.entry_id = l.target_id))",
                ));
            }
            Some(LinkFilter::Orphans) => {
                qb.push(format!(
                    " AND NOT EXISTS (SELECT 1 FROM hazel_links l JOIN hazel_entries s ON s.id = l.source_id \
                     WHERE l.target_id = hazel_entries.entry_id AND l.state = '{state}' \
                     AND s.entry_id <> hazel_entries.entry_id \
                     AND (instr(s.collection, '~') = 0 OR s.collection = hazel_entries.collection)) \
                     AND NOT ({path} IS NOT NULL AND {parent} IS NULL)",
                ));
            }
            None => {}
        }
        if let Some(tf) = &query.page_types {
            let col = match query.source {
                Source::Draft => "page_type",
                Source::Published => "COALESCE(published_page_type, page_type)",
            };
            qb.push(format!(" AND ({col} IN ("));
            let mut sep = qb.separated(", ");
            sep.push_bind("");
            for t in &tf.types {
                sep.push_bind(t.clone());
            }
            qb.push(")");
            if tf.with_untyped {
                qb.push(format!(" OR {col} IS NULL OR {col} NOT IN ("));
                let mut sep = qb.separated(", ");
                sep.push_bind("");
                for t in &tf.known {
                    sep.push_bind(t.clone());
                }
                qb.push(")");
            }
            qb.push(")");
        }
        if let Some(parent) = &query.parent {
            qb.push(match query.source {
                Source::Draft => " AND parent_id = ",
                Source::Published => " AND published_parent_id = ",
            })
            .push_bind(parent.clone());
        }
        // JSON field filters: SQLite-specific (json_extract / json_each).
        for f in &query.filters {
            check_identifier(&f.field)?;
            if f.in_array {
                qb.push(format!(
                    " AND EXISTS (SELECT 1 FROM json_each({data_col}, '$.{}') AS j WHERE j.value = ",
                    f.field
                ));
                bind_value(&mut qb, &f.value);
                qb.push(")");
            } else {
                qb.push(format!(" AND {} = ", value_sql(data_col, &f.field)));
                bind_value(&mut qb, &f.value);
            }
        }
        for c in &query.compares {
            qb.push(" AND ");
            push_compare(&mut qb, c, data_col)?;
        }
        if let Some(t) = &query.timeline {
            check_identifier(&t.start.field)?;
            qb.push(if t.past { " AND NOT " } else { " AND " });
            qb.push("COALESCE(");
            match &t.end {
                Some(end) => {
                    check_identifier(&end.field)?;
                    qb.push(format!(
                        "CASE WHEN json_extract({data_col}, '$.{}') IS NOT NULL THEN ",
                        end.field
                    ));
                    push_compare(&mut qb, end, data_col)?;
                    qb.push(" ELSE ");
                    push_compare(&mut qb, &t.start, data_col)?;
                    qb.push(" END");
                }
                None => {
                    push_compare(&mut qb, &t.start, data_col)?;
                }
            }
            // Entries without a start are neither upcoming nor past.
            qb.push(format!(
                ", {}) AND json_extract({data_col}, '$.{}') IS NOT NULL",
                if t.past { 1 } else { 0 },
                t.start.field
            ));
        }
        plan.push(&mut qb, data_col);
        if let Some(search) = &query.search {
            check_identifier(&search.field)?;
            let column = format!("json_extract({data_col}, '$.{}')", search.field);
            let (column, text) = crate::text::any_case(&column, &search.text);
            qb.push(format!(" AND instr({column}, "));
            qb.push_bind(text).push(") > 0");
        }
        if let SortKey::Field { name, .. } = &query.sort.key {
            check_identifier(name)?;
        }
        if let SortKey::Column(c) = &query.sort.key
            && !SYSTEM_COLUMNS.contains(&c.as_str())
        {
            return Err(StoreError::Corrupt(format!("cannot sort by `{c}`")));
        }
        let key = sort_expr(&query.sort.key, data_col);
        let (cmp, dir) = if query.sort.desc { ("<", "DESC") } else { (">", "ASC") };
        if let Some(after) = &query.after {
            let bind = |qb: &mut QueryBuilder<Sqlite>| match &query.sort.key {
                SortKey::Field {
                    by: SortBy::Instant, ..
                } => push_of(qb, &after.value, |v| key_sql(v, &"".into(), SortBy::Instant)),
                _ => bind_value(qb, &after.value),
            };
            // Says nothing new, but lets an index skip the pages before: SQLite finds no index of an expression by a pair.
            // (Without an index it would only work `key` out once more.)
            if !plan.find_first && (plan.sorted || matches!(query.sort.key, SortKey::Column(_))) {
                qb.push(format!(" AND {key} {cmp}= "));
                bind(&mut qb);
            }
            // (Compared as a pair, `key` is worked out once.)
            qb.push(format!(" AND ({key}, hazel_entries.id) {cmp} ("));
            bind(&mut qb);
            qb.push(", ").push_bind(after.id.clone()).push(")");
        }
        // (With a `+`, no index is used for the order.)
        let plus = if plan.find_first { "+" } else { "" };
        qb.push(format!(" ORDER BY {plus}{key} {dir}, hazel_entries.id {dir} LIMIT "));
        qb.push_bind(i64::from(query.limit) + 1);
        Ok(qb)
    }

    fn default_locale(&self) -> String {
        self.default_locale.read().map(|l| l.clone()).unwrap_or_default()
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Tells waiting streams that events up to `seq` are committed. Commits of concurrent
    /// writes can finish out of order; the value only grows.
    fn committed(&self, seq: i64) {
        self.changes.send_if_modified(|v| {
            if seq > *v {
                *v = seq;
                true
            } else {
                false
            }
        });
    }

    /// Waits until no other write of this process is under way. Every method that writes holds this meanwhile.
    async fn turn(&self) -> tokio::sync::OwnedMutexGuard<()> {
        self.writer.clone().lock_owned().await
    }

    async fn begin_write(&self) -> Result<WriteTx> {
        let turn = self.turn().await;
        // IMMEDIATE takes the write lock up front, so a read-then-write transaction never fails
        // with SQLITE_BUSY when another writer gets in between.
        let tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        Ok(WriteTx { tx, _turn: turn })
    }

    /// Records the first revision after [`insert_draft`], the event and what the draft derives, and commits.
    async fn finish_new(
        &self,
        mut tx: WriteTx,
        entry: Entry,
        revision: &RevisionMeta,
        derived: Derived,
        publish: Option<PublishWith>,
    ) -> Result<Entry> {
        record_revision(&mut tx, &entry, revision).await?;
        let seq = record_event(
            &mut tx,
            NewEvent {
                op: "create",
                collection: &entry.collection,
                entry_id: &entry.id,
                row_id: &entry.row_id,
                locale: &entry.locale,
                rev: Some(entry.rev),
                path: entry.path.as_deref(),
                old_path: None,
                by: &entry.updated_by,
                at: &entry.updated_at,
                public: false,
            },
        )
        .await?;
        let (entry, seq) = finish_save(&mut tx, entry, seq, derived, publish).await?;
        tx.commit().await?;
        self.committed(seq);
        Ok(entry)
    }
}

/// A write transaction, and its turn among the writes of this process.
struct WriteTx {
    // Dropped (and so rolled back) before the turn ends.
    tx: sqlx::Transaction<'static, Sqlite>,
    _turn: tokio::sync::OwnedMutexGuard<()>,
}

impl WriteTx {
    async fn commit(self) -> Result<()> {
        Ok(self.tx.commit().await?)
    }

    async fn rollback(self) -> Result<()> {
        Ok(self.tx.rollback().await?)
    }
}

impl std::ops::Deref for WriteTx {
    type Target = SqliteConnection;
    fn deref(&self) -> &SqliteConnection {
        &self.tx
    }
}

impl std::ops::DerefMut for WriteTx {
    fn deref_mut(&mut self) -> &mut SqliteConnection {
        &mut self.tx
    }
}

/// One variant by its row key.
async fn fetch_one_entry(conn: &mut SqliteConnection, collection: &str, id: &str) -> Result<Option<Entry>> {
    let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM hazel_entries WHERE collection = ? AND hazel_entries.id = ?"
    )))
    .bind(collection)
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?;
    row.map(Entry::try_from).transpose()
}

/// The row key of an entry's variant in `locale`.
async fn row_of(conn: &mut SqliteConnection, collection: &str, entry_id: &str, locale: &str) -> Result<Option<String>> {
    Ok(
        sqlx::query_scalar("SELECT id FROM hazel_entries WHERE +collection = ? AND entry_id = ? AND locale = ?")
            .bind(collection)
            .bind(entry_id)
            .bind(locale)
            .fetch_optional(&mut *conn)
            .await?,
    )
}

/// An entry's variant in `locale`.
async fn fetch_variant(
    conn: &mut SqliteConnection,
    collection: &str,
    entry_id: &str,
    locale: &str,
) -> Result<Option<Entry>> {
    let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM hazel_entries WHERE +collection = ? AND entry_id = ? AND locale = ?"
    )))
    .bind(collection)
    .bind(entry_id)
    .bind(locale)
    .fetch_optional(&mut *conn)
    .await?;
    row.map(Entry::try_from).transpose()
}

/// The row key for a new variant: the entry id for its first variant, else `<id>~<locale>`.
async fn new_row_id(conn: &mut SqliteConnection, entry_id: &str, locale: &str) -> Result<String> {
    let taken: Option<String> = sqlx::query_scalar("SELECT id FROM hazel_entries WHERE id = ?")
        .bind(entry_id)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(match taken {
        None => entry_id.to_owned(),
        Some(_) => format!("{entry_id}~{locale}"),
    })
}

fn join_path(parent: Option<&str>, slug: &str) -> String {
    match parent {
        Some(p) => format!("{p}/{slug}"),
        None => slug.to_owned(),
    }
}

const REVISION_COLUMNS: &str = "entry_id, collection, rev, data, slug, parent_id, created_by, by_name, also_by, created_at, published, message, page_type";

#[derive(sqlx::FromRow)]
struct RevisionRow {
    entry_id: String,
    collection: String,
    rev: i64,
    data: String,
    slug: Option<String>,
    parent_id: Option<String>,
    created_by: String,
    by_name: Option<String>,
    also_by: Option<String>,
    created_at: String,
    published: bool,
    message: Option<String>,
    page_type: Option<String>,
}

impl TryFrom<RevisionRow> for Revision {
    type Error = StoreError;
    fn try_from(r: RevisionRow) -> Result<Revision> {
        Ok(Revision {
            data: json_object(&r.data)?,
            entry_id: r.entry_id,
            collection: r.collection,
            rev: r.rev,
            slug: r.slug,
            parent_id: r.parent_id,
            created_by: r.created_by,
            by_name: r.by_name,
            also_by: r
                .also_by
                .and_then(|n| serde_json::from_str(&n).ok())
                .unwrap_or_default(),
            created_at: r.created_at,
            published: r.published,
            message: r.message,
            page_type: r.page_type,
        })
    }
}

/// A revision row, named by the shared entry id (the table keys revisions by the variant's row;
/// the parent is stored as an entry id).
fn revision_of(r: RevisionRow, entry_id: &str) -> Result<Revision> {
    let mut rev = Revision::try_from(r)?;
    rev.entry_id = entry_id.to_owned();
    Ok(rev)
}

/// Records the entry's current draft as its revision `rev`, then drops the revisions beyond
/// what `meta.keep` allows (never one that was published).
async fn record_revision(conn: &mut SqliteConnection, e: &Entry, meta: &RevisionMeta) -> Result<()> {
    let data = serde_json::to_string(&e.data).expect("JSON serializes");
    sqlx::query(
        "INSERT INTO hazel_revisions (entry_id, collection, rev, data, slug, parent_id, created_by, by_name, \
         also_by, created_at, message, page_type) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&e.row_id)
    .bind(&e.collection)
    .bind(e.rev)
    .bind(&data)
    .bind(&e.slug)
    .bind(&e.parent_id)
    .bind(&e.updated_by)
    .bind(&meta.by_name)
    .bind((!meta.also_by.is_empty()).then(|| serde_json::to_string(&meta.also_by).expect("JSON serializes")))
    .bind(&e.updated_at)
    .bind(&meta.message)
    .bind(&e.page_type)
    .execute(&mut *conn)
    .await?;
    if let Some(keep) = meta.keep {
        // Those with comments on a passage stay, too: where it stands by now is worked out from them.
        sqlx::query(
            "DELETE FROM hazel_revisions WHERE entry_id = ?1 AND published = 0 AND rev <= ?2 AND NOT EXISTS \
               (SELECT 1 FROM hazel_comments c WHERE c.collection = ?3 AND c.entry_id = ?4 AND c.locale = ?5 \
                 AND c.trash_id IS NULL AND c.passage IS NOT NULL AND c.rev = hazel_revisions.rev)",
        )
        .bind(&e.row_id)
        .bind(e.rev - i64::from(keep.max(1)))
        .bind(&e.collection)
        .bind(&e.id)
        .bind(&e.locale)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Rewrites the links and search rows of a variant's copies in `states` (`draft`, `published`), all of which derive
/// `derived`. Links name the variant's row as their source; the search index names the entry id and locale.
async fn write_derived(conn: &mut SqliteConnection, e: &Entry, states: &[&str], derived: &Derived) -> Result<()> {
    let mut links: Vec<(&str, &str)> = derived
        .links
        .iter()
        .map(|l| (l.target_id.as_str(), l.field.as_str()))
        .collect();
    links.sort_unstable();
    links.dedup();
    sqlx::query(
        "DELETE FROM hazel_links WHERE source_id = ?1 AND state IN (SELECT value FROM json_each(?2)); \
         INSERT INTO hazel_links (source_id, target_id, field, state, locale) \
         SELECT ?1, json_extract(l.value, '$[0]'), json_extract(l.value, '$[1]'), s.value, ?3 \
         FROM json_each(?2) s CROSS JOIN json_each(?4) l",
    )
    .bind(&e.row_id)
    .bind(serde_json::to_string(states).expect("strings serialize"))
    .bind(&e.locale)
    .bind(serde_json::to_string(&links).expect("strings serialize"))
    .execute(&mut *conn)
    .await?;
    if let Some(d) = &derived.search {
        return crate::sqlite_search::put(conn, &e.id, &e.collection, states, &e.locale, d).await;
    }
    for state in states {
        crate::sqlite_search::remove(conn, &e.id, &e.locale, Some(state)).await?;
    }
    Ok(())
}

/// Writes shared field values into the drafts of an entry's other language variants. Each variant
/// whose draft changes gets a new revision (so a published one shows as changed) and an `update`
/// event, and its draft's links and search rows follow.
async fn write_shared(
    conn: &mut SqliteConnection,
    e: &Entry,
    shared: &SharedFields,
    meta: &RevisionMeta,
) -> Result<()> {
    if shared.values.is_empty() || e.locale.is_empty() {
        return Ok(());
    }
    let others: Vec<String> =
        sqlx::query_scalar("SELECT id FROM hazel_entries WHERE entry_id = ? AND id <> ? ORDER BY locale")
            .bind(&e.id)
            .bind(&e.row_id)
            .fetch_all(&mut *conn)
            .await?;
    let meta = RevisionMeta {
        message: Some(format!("Shared fields changed in the `{}` version", e.locale)),
        ..meta.clone()
    };
    for row in others {
        let Some(other) = fetch_one_entry(conn, &e.collection, &row).await? else {
            continue;
        };
        let data = shared.apply(&other.data);
        if data == other.data {
            continue;
        }
        sqlx::query("UPDATE hazel_entries SET data = ?, rev = rev + 1, updated_by = ?, updated_at = ? WHERE id = ?")
            .bind(serde_json::to_string(&data).expect("JSON serializes"))
            .bind(&e.updated_by)
            .bind(&e.updated_at)
            .bind(&row)
            .execute(&mut *conn)
            .await?;
        let other = fetch_one_entry(conn, &e.collection, &row)
            .await?
            .ok_or(StoreError::NotFound)?;
        record_revision(conn, &other, &meta).await?;
        if let Some(derive) = &shared.derive {
            write_derived(conn, &other, &["draft"], &derive(&other.locale, &other.data)).await?;
        }
        record_event(
            conn,
            NewEvent {
                op: "update",
                collection: &other.collection,
                entry_id: &other.id,
                row_id: &other.row_id,
                locale: &other.locale,
                rev: Some(other.rev),
                path: other.path.as_deref(),
                old_path: None,
                by: &e.updated_by,
                at: &e.updated_at,
                public: false,
            },
        )
        .await?;
    }
    Ok(())
}

/// Copies the draft of `current`, which is as it is stored, to the published copy. `derived` are the copies whose links
/// and search rows are to be written. Returns the entry and the last event.
async fn publish_draft(
    conn: &mut SqliteConnection,
    current: Entry,
    p: &Publish,
    derived: &[&str],
) -> Result<(Entry, i64)> {
    let (collection, id, by, at) = (p.collection.as_str(), p.id.as_str(), p.by.as_str(), p.at.as_str());
    let row = current.row_id.clone();
    if current.rev != p.expected_rev {
        return Err(StoreError::Conflict(Box::new(current)));
    }
    let tree = current.path.is_some();
    if let (true, Some(parent)) = (tree, &current.parent_id) {
        crate::sqlite_tree::check_not_published_below(&mut *conn, collection, &current.locale, id, parent).await?;
    }
    // A tree page's public path: under its parent's public path (its draft path while the
    // parent was never published).
    let published_path = match (&current.path, &current.slug) {
        (Some(_), Some(slug)) => {
            let parent = match &current.parent_id {
                Some(p) => {
                    let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
                        "SELECT published_path, path FROM hazel_entries WHERE +collection = ? AND entry_id = ? \
                         AND locale = ?",
                    )
                    .bind(collection)
                    .bind(p)
                    .bind(&current.locale)
                    .fetch_optional(&mut *conn)
                    .await?;
                    match row {
                        Some((pp, path)) => Some(
                            pp.or(path)
                                .ok_or(StoreError::Corrupt(format!("tree entry {p} has no path")))?,
                        ),
                        // A parent without this language: the draft path's (other languages' slugs).
                        None => current
                            .path
                            .as_deref()
                            .and_then(|own| own.rsplit_once('/'))
                            .map(|(dir, _)| dir.to_owned()),
                    }
                }
                None => None,
            };
            Some(join_path(parent.as_deref(), slug))
        }
        _ => None,
    };
    let moves = if tree {
        current.published_path != published_path
    } else {
        current.published_slug != current.slug
    };
    if moves {
        crate::sqlite_addresses::remember(&mut *conn, &current).await?;
    }
    let entry: Row = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE hazel_revisions SET published = 1 WHERE entry_id = ?1 AND rev = ?2; \
         UPDATE hazel_entries SET published = data, published_rev = rev, status = 'published', \
         published_at = ?3, updated_by = ?4, published_slug = slug, published_parent_id = parent_id, \
         published_path = ?5, published_md = ?6, published_page_type = page_type, publish_at = NULL, \
         schedule_failed = NULL WHERE id = ?1 RETURNING {COLUMNS}"
    )))
    .bind(&row)
    .bind(current.rev)
    .bind(at)
    .bind(by)
    .bind(&published_path)
    .bind(&p.md)
    .fetch_one(&mut *conn)
    .await
    .map_err(|e| map_unique(e, tree))?;
    let entry = Entry::try_from(entry)?;
    if let Some(path) = &published_path {
        crate::sqlite_tree::lead_published(&mut *conn, collection, &current.locale, id, path, moves).await?;
    }
    let seq = record_event(
        &mut *conn,
        NewEvent {
            op: "publish",
            collection,
            entry_id: id,
            row_id: &row,
            locale: &entry.locale,
            rev: Some(current.rev),
            path: published_path.as_deref(),
            old_path: current
                .published_path
                .as_deref()
                .filter(|old| Some(*old) != published_path.as_deref()),
            by,
            at,
            public: true,
        },
    )
    .await?;
    let shared = publish_shared(&mut *conn, &entry, &p.shared, by, at).await?;
    write_derived(&mut *conn, &entry, derived, &p.derived).await?;
    Ok((entry, shared.unwrap_or(seq)))
}

/// Writes what a saved draft derives, and publishes it when the save asks for it. `seq` is the save's event.
async fn finish_save(
    conn: &mut SqliteConnection,
    entry: Entry,
    seq: i64,
    derived: Derived,
    with: Option<PublishWith>,
) -> Result<(Entry, i64)> {
    let Some(with) = with else {
        write_derived(conn, &entry, &["draft"], &derived).await?;
        return Ok((entry, seq));
    };
    let p = Publish {
        collection: entry.collection.clone(),
        id: entry.id.clone(),
        locale: entry.locale.clone(),
        expected_rev: entry.rev,
        by: entry.updated_by.clone(),
        at: entry.updated_at.clone(),
        derived,
        md: with.md,
        shared: with.shared,
    };
    publish_draft(conn, entry, &p, &["draft", "published"]).await
}

/// Puts shared field values online in the entry's other published language variants, after `e` was
/// published: only those fields, whatever else their drafts hold. A variant with nothing else to
/// publish is up to date then. Returns the last event's number.
async fn publish_shared(
    conn: &mut SqliteConnection,
    e: &Entry,
    shared: &SharedFields,
    by: &str,
    at: &str,
) -> Result<Option<i64>> {
    if shared.values.is_empty() || e.locale.is_empty() {
        return Ok(None);
    }
    let others: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM hazel_entries WHERE entry_id = ? AND id <> ? AND published IS NOT NULL ORDER BY locale",
    )
    .bind(&e.id)
    .bind(&e.row_id)
    .fetch_all(&mut *conn)
    .await?;
    let mut last = None;
    for row in others {
        let Some(other) = fetch_one_entry(conn, &e.collection, &row).await? else {
            continue;
        };
        let Some(before) = &other.published else { continue };
        let published = shared.apply(before);
        if published == *before {
            continue;
        }
        let md = match &shared.md {
            Some(md) => md(&published),
            None => {
                sqlx::query_scalar("SELECT published_md FROM hazel_entries WHERE id = ?")
                    .bind(&row)
                    .fetch_one(&mut *conn)
                    .await?
            }
        };
        sqlx::query("UPDATE hazel_entries SET published = ?, published_md = ?, published_at = ? WHERE id = ?")
            .bind(serde_json::to_string(&published).expect("JSON serializes"))
            .bind(&md)
            .bind(at)
            .bind(&row)
            .execute(&mut *conn)
            .await?;
        // Nothing else is waiting in its draft: that is what is online now.
        let current = sqlx::query(
            "UPDATE hazel_entries SET published_rev = rev WHERE id = ? AND slug IS published_slug \
             AND parent_id IS published_parent_id AND page_type IS published_page_type AND ?",
        )
        .bind(&row)
        .bind(published == other.data)
        .execute(&mut *conn)
        .await?
        .rows_affected()
            > 0;
        if current {
            sqlx::query("UPDATE hazel_revisions SET published = 1 WHERE entry_id = ? AND rev = ?")
                .bind(&row)
                .bind(other.rev)
                .execute(&mut *conn)
                .await?;
        }
        if let Some(derive) = &shared.derive {
            write_derived(conn, &other, &["published"], &derive(&other.locale, &published)).await?;
        }
        last = Some(
            record_event(
                conn,
                NewEvent {
                    op: "publish",
                    collection: &other.collection,
                    entry_id: &other.id,
                    row_id: &other.row_id,
                    locale: &other.locale,
                    rev: if current { Some(other.rev) } else { other.published_rev },
                    path: other.published_path.as_deref(),
                    old_path: None,
                    by,
                    at,
                    public: true,
                },
            )
            .await?,
        );
    }
    Ok(last)
}

/// A page has one type in every language: writes the other versions' drafts after `e`'s type
/// changed, each as a new revision with an update event.
async fn write_retyped(conn: &mut SqliteConnection, e: &Entry, retyped: &[Retyped], meta: &RevisionMeta) -> Result<()> {
    let meta = RevisionMeta {
        message: Some(format!("Type changed in the `{}` version", e.locale)),
        ..meta.clone()
    };
    for r in retyped {
        let done = sqlx::query(
            "UPDATE hazel_entries SET data = ?, page_type = ?, rev = rev + 1, updated_by = ?, updated_at = ? \
             WHERE id = ? AND entry_id = ? AND rev = ?",
        )
        .bind(serde_json::to_string(&r.data).expect("JSON serializes"))
        .bind(&e.page_type)
        .bind(&e.updated_by)
        .bind(&e.updated_at)
        .bind(&r.row_id)
        .bind(&e.id)
        .bind(r.rev)
        .execute(&mut *conn)
        .await?;
        if done.rows_affected() == 0 {
            // Another save landed on that version since the caller read it: try again.
            return Err(StoreError::Conflict(Box::new(e.clone())));
        }
        let other = fetch_one_entry(conn, &e.collection, &r.row_id)
            .await?
            .ok_or(StoreError::NotFound)?;
        record_revision(conn, &other, &meta).await?;
        write_derived(conn, &other, &["draft"], &r.derived).await?;
        record_event(
            conn,
            NewEvent {
                op: "update",
                collection: &other.collection,
                entry_id: &other.id,
                row_id: &other.row_id,
                locale: &other.locale,
                rev: Some(other.rev),
                path: other.path.as_deref(),
                old_path: None,
                by: &e.updated_by,
                at: &e.updated_at,
                public: false,
            },
        )
        .await?;
    }
    Ok(())
}

/// Another language version of a tree page, as it was before a move.
#[derive(sqlx::FromRow)]
struct Version {
    id: String,
    path: Option<String>,
    rev: i64,
}

/// The other language versions of a tree page.
async fn other_versions(conn: &mut SqliteConnection, e: &Entry) -> Result<Vec<Version>> {
    Ok(
        sqlx::query_as("SELECT id, path, rev FROM hazel_entries WHERE +collection = ? AND entry_id = ? AND id <> ?")
            .bind(&e.collection)
            .bind(&e.id)
            .bind(&e.row_id)
            .fetch_all(&mut *conn)
            .await?,
    )
}

/// Gives the other language versions of `e` its new parent and position (the tree is shared). For a new parent,
/// [`followed_move`] makes that a change of their drafts.
async fn move_versions(
    conn: &mut SqliteConnection,
    e: &Entry,
    parent: Option<&str>,
    position: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "UPDATE hazel_entries SET parent_id = ?, position = ? WHERE +collection = ? AND entry_id = ? AND id <> ?",
    )
    .bind(parent)
    .bind(position)
    .bind(&e.collection)
    .bind(&e.id)
    .bind(&e.row_id)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// After the other language versions followed a move (and `repath`): with `reparented`, a new `rev` and revision of
/// each that the same save did not give one already; and a `move` event each.
async fn followed_move(
    conn: &mut SqliteConnection,
    collection: &str,
    others: &[Version],
    reparented: bool,
    meta: &RevisionMeta,
    by: &str,
    at: &str,
) -> Result<()> {
    for was in others {
        if reparented {
            let changed = sqlx::query(
                "UPDATE hazel_entries SET rev = rev + 1, updated_by = ?, updated_at = ? WHERE id = ? AND rev = ?",
            )
            .bind(by)
            .bind(at)
            .bind(&was.id)
            .bind(was.rev)
            .execute(&mut *conn)
            .await?;
            if changed.rows_affected() > 0
                && let Some(e) = fetch_one_entry(conn, collection, &was.id).await?
            {
                let meta = RevisionMeta {
                    message: Some("Moved together with its other languages".into()),
                    ..meta.clone()
                };
                record_revision(conn, &e, &meta).await?;
            }
        }
        let Some(e) = fetch_one_entry(conn, collection, &was.id).await? else {
            continue;
        };
        record_event(
            conn,
            NewEvent {
                op: "move",
                collection,
                entry_id: &e.id,
                row_id: &e.row_id,
                locale: &e.locale,
                rev: Some(e.rev),
                path: e.path.as_deref(),
                old_path: was.path.as_deref(),
                by,
                at,
                public: !reparented && e.published.is_some(),
            },
        )
        .await?;
    }
    Ok(())
}

/// Ends that everyone may read an entry of which nothing is published any more, so that publishing it again
/// opens it to nobody who was not asked about.
async fn close_unpublished(conn: &mut SqliteConnection, collection: &str, id: &str) -> Result<()> {
    sqlx::query(
        "UPDATE hazel_entries SET is_public = 0 WHERE +collection = ?1 AND entry_id = ?2 AND is_public \
         AND NOT EXISTS (SELECT 1 FROM hazel_entries o \
           WHERE +o.collection = ?1 AND o.entry_id = ?2 AND o.published IS NOT NULL)",
    )
    .bind(collection)
    .bind(id)
    .execute(conn)
    .await?;
    Ok(())
}

/// Deletes the version in an entry's first row (whose id is the entry id, which `parent_id`
/// references) by moving another version into that row: the default language's if there, else
/// the first by language. Revisions, links and what is being typed follow the moved version.
async fn keep_first_row(conn: &mut SqliteConnection, collection: &str, id: &str, default_locale: &str) -> Result<()> {
    let other: String = sqlx::query_scalar(
        "SELECT id FROM hazel_entries WHERE +collection = ? AND entry_id = ? AND id <> ? \
         ORDER BY locale <> ?, locale LIMIT 1",
    )
    .bind(collection)
    .bind(id)
    .bind(id)
    .bind(default_locale)
    .fetch_one(&mut *conn)
    .await?;
    // What belonged to the deleted version.
    for table in [
        "hazel_revisions WHERE entry_id = ?",
        "hazel_links WHERE source_id = ?",
        "hazel_live_drafts WHERE entry_id = ?",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM {table}")))
            .bind(id)
            .execute(&mut *conn)
            .await?;
    }
    let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('hazel_entries')")
        .fetch_all(&mut *conn)
        .await?;
    let columns: Vec<&str> = columns
        .iter()
        .map(String::as_str)
        .filter(|c| !matches!(*c, "id" | "entry_id" | "collection" | "locale"))
        .collect();
    let list = columns.join(", ");
    let locale: String = sqlx::query_scalar("SELECT locale FROM hazel_entries WHERE id = ?")
        .bind(&other)
        .fetch_one(&mut *conn)
        .await?;
    // Both rows out of the way of the unique keys (language, slug, path) while they trade.
    for (row, mark) in [(&other, "\u{1}"), (&id.to_owned(), "\u{2}")] {
        sqlx::query("UPDATE hazel_entries SET locale = ? || locale WHERE id = ?")
            .bind(mark)
            .bind(row)
            .execute(&mut *conn)
            .await?;
    }
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE hazel_entries SET ({list}) = (SELECT {list} FROM hazel_entries o WHERE o.id = ?) WHERE id = ?"
    )))
    .bind(&other)
    .bind(id)
    .execute(&mut *conn)
    .await?;
    for table in [
        "hazel_revisions SET entry_id",
        "hazel_links SET source_id",
        "hazel_live_drafts SET entry_id",
    ] {
        let (t, col) = table.split_once(" SET ").expect("table and column");
        sqlx::query(sqlx::AssertSqlSafe(format!("UPDATE {t} SET {col} = ? WHERE {col} = ?")))
            .bind(id)
            .bind(&other)
            .execute(&mut *conn)
            .await?;
    }
    sqlx::query("DELETE FROM hazel_entries WHERE id = ?")
        .bind(&other)
        .execute(&mut *conn)
        .await?;
    sqlx::query("UPDATE hazel_entries SET locale = ? WHERE id = ?")
        .bind(&locale)
        .bind(id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// A row to add to `hazel_entries`: an entry, or another language of one.
struct Draft<'a> {
    id: &'a str,
    locale: &'a str,
    collection: &'a str,
    slug: Option<&'a str>,
    data: &'a serde_json::Map<String, Value>,
    tree: bool,
    parent_id: Option<&'a str>,
    /// Its place among the pages under its parent, if that is free; else it goes last.
    position: Option<&'a str>,
    page_type: Option<&'a str>,
    rev: i64,
    /// By whom and when.
    created: (&'a str, &'a str),
    updated: (&'a str, &'a str),
}

/// Whether no page under `parent` has this position.
async fn is_free(conn: &mut SqliteConnection, collection: &str, parent: Option<&str>, position: &str) -> Result<bool> {
    let taken: bool = sqlx::query_scalar(match parent {
        Some(_) => {
            "SELECT EXISTS (SELECT 1 FROM hazel_entries WHERE +collection = ? AND parent_id = ? AND position = ?)"
        }
        None => {
            "SELECT EXISTS (SELECT 1 FROM hazel_entries INDEXED BY hazel_entries_tree \
             WHERE collection = ? AND parent_id IS ? AND path IS NOT NULL AND position = ?)"
        }
    })
    .bind(collection)
    .bind(parent)
    .bind(position)
    .fetch_one(&mut *conn)
    .await?;
    Ok(!taken)
}

/// A version that a new one joins.
#[derive(sqlx::FromRow)]
struct Existing {
    id: String,
    collection: String,
    parent_id: Option<String>,
    position: Option<String>,
    path: Option<String>,
    page_type: Option<String>,
    is_public: bool,
}

/// Adds the row, in its place in the tree.
async fn insert_draft(conn: &mut SqliteConnection, new: Draft<'_>, default_locale: &str) -> Result<Entry> {
    if let Some(scope) = hazel_cms_core::scope_of_key(new.collection) {
        crate::sqlite_spaces::check_exists(conn, scope, new.updated.0).await?;
    }
    let versions: Vec<Existing> = sqlx::query_as(
        "SELECT id, collection, parent_id, position, path, page_type, is_public FROM hazel_entries \
         WHERE entry_id = ? ORDER BY id",
    )
    .bind(new.id)
    .fetch_all(&mut *conn)
    .await?;
    let row_id = if versions.iter().any(|v| v.id == new.id) {
        format!("{}~{}", new.id, new.locale)
    } else {
        new.id.to_owned()
    };
    let versions: Vec<Existing> = versions
        .into_iter()
        .filter(|v| v.collection == new.collection)
        .collect();
    // The tree is shared by every language: a new language version takes the entry's place;
    // a new entry goes last under its parent.
    let mut repath = false;
    let (parent_id, path, position) = if new.tree {
        let Some(slug) = new.slug else {
            return Err(StoreError::Corrupt("a tree entry needs a slug".into()));
        };
        let (parent_id, path, position) = match versions.iter().find(|v| v.path.is_some()) {
            Some(v) => (v.parent_id.clone(), None, v.position.clone()),
            None => {
                let path = match new.parent_id {
                    Some(p) => crate::sqlite_tree::path_below(conn, new.collection, p, new.locale, slug).await?,
                    None => Some(slug.to_owned()),
                };
                let position = match new.position {
                    Some(p) if is_free(conn, new.collection, new.parent_id, p).await? => p.to_owned(),
                    _ => {
                        let last = crate::sqlite_tree::last_position(conn, new.collection, new.parent_id).await?;
                        fractional::key_after(last.as_deref())
                    }
                };
                (new.parent_id.map(str::to_owned), path, Some(position))
            }
        };
        repath = path.is_none();
        // Until `repath` below fills it in.
        let path = path.unwrap_or_else(|| format!("\u{1}{row_id}"));
        (parent_id, Some(path), position)
    } else {
        (None, None, None)
    };
    // A page has one type in every language: a new language version takes the entry's.
    let page_type = match versions.first() {
        Some(v) => v.page_type.clone(),
        None => new.page_type.map(str::to_owned),
    };
    // Nor does it matter in which language someone made it public.
    let is_public = versions.iter().any(|v| v.is_public);
    let data = serde_json::to_string(new.data).expect("JSON serializes");
    let entry: Row = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO hazel_entries (id, entry_id, locale, collection, slug, status, data, rev, parent_id, position, \
         path, created_by, updated_by, created_at, updated_at, page_type, is_public) \
         VALUES (?, ?, ?, ?, ?, 'draft', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING {COLUMNS}"
    )))
    .bind(&row_id)
    .bind(new.id)
    .bind(new.locale)
    .bind(new.collection)
    .bind(new.slug)
    .bind(&data)
    .bind(new.rev)
    .bind(&parent_id)
    .bind(&position)
    .bind(&path)
    .bind(new.created.0)
    .bind(new.updated.0)
    .bind(new.created.1)
    .bind(new.updated.1)
    .bind(&page_type)
    .bind(is_public)
    .fetch_one(&mut *conn)
    .await
    .map_err(|e| map_unique(e, new.tree))?;
    if repath {
        crate::sqlite_tree::repath(conn, new.collection, default_locale, Some(new.id)).await?;
        return fetch_one_entry(conn, new.collection, &row_id)
            .await?
            .ok_or(StoreError::NotFound);
    }
    Entry::try_from(entry)
}

/// Removes what the published copy derived (on unpublish).
async fn clear_published(conn: &mut SqliteConnection, e: &Entry) -> Result<()> {
    sqlx::query("DELETE FROM hazel_links WHERE source_id = ? AND state = 'published'")
        .bind(&e.row_id)
        .execute(&mut *conn)
        .await?;
    crate::sqlite_search::remove(conn, &e.id, &e.locale, Some("published")).await
}

/// Above this many ids, `affected` is `"all"`.
pub const MAX_AFFECTED: usize = 500;

/// Entries whose rendered output an event changes without changing them: on a tree, the
/// pages below a moved page (their paths and breadcrumbs change), and entries linking to the
/// page or to those below it (their link URLs or titles change). `None` when there are none,
/// `"all"` above [`MAX_AFFECTED`].
async fn affected(conn: &mut SqliteConnection, ev: &NewEvent<'_>) -> Result<Option<String>> {
    // Draft moves change draft paths and draft links; the rest change what the public sees.
    let (state, path_col, subtree) = match ev.op {
        "move" => ("draft", "path", ev.old_path.is_some() && ev.old_path != ev.path),
        "publish" | "unpublish" | "delete" => ("published", "published_path", true),
        _ => return Ok(None),
    };
    if ev.op == "move" && !subtree {
        // A reorder: only the order among siblings changes.
        return Ok(None);
    }
    // Every path below it is between `path/` and `path0`, as `0` comes right after `/`: a range of the index.
    let below = ev.path.filter(|_| subtree).map(|p| (format!("{p}/"), format!("{p}0")));
    let (from, to) = below.unzip();
    // Pages below it in the same language, and entries (of any language) linking to any of them.
    // Entries of a space (`~` in the key) are named only in events of their own collection.
    let sql = format!(
        "WITH t(eid) AS (SELECT ?1 UNION SELECT entry_id FROM hazel_entries \
           WHERE collection = ?3 AND locale = ?5 AND {path_col} > ?2 AND {path_col} < ?6) \
         SELECT eid FROM t WHERE eid <> ?1 \
         UNION SELECT s.entry_id FROM hazel_links l JOIN hazel_entries s ON s.id = l.source_id \
           WHERE l.state = ?4 AND l.target_id IN (SELECT eid FROM t) AND s.entry_id <> ?1 \
           AND (instr(s.collection, '~') = 0 OR s.collection = ?3) \
         LIMIT {}",
        MAX_AFFECTED + 1
    );
    let mut ids: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(ev.entry_id)
        .bind(from)
        .bind(ev.collection)
        .bind(state)
        .bind(ev.locale)
        .bind(to)
        .fetch_all(&mut *conn)
        .await?;
    Ok(match ids.len() {
        0 => None,
        n if n > MAX_AFFECTED => Some("all".into()),
        _ => {
            ids.sort();
            Some(serde_json::to_string(&ids).expect("strings serialize"))
        }
    })
}

/// Appends an event to the log inside the write's transaction; returns its `seq`.
async fn record_event(conn: &mut SqliteConnection, ev: NewEvent<'_>) -> Result<i64> {
    let affected = affected(conn, &ev).await?;
    let seq: i64 = sqlx::query_scalar(
        "INSERT INTO hazel_events (at, op, collection, entry_id, rev, path, old_path, by, public, affected, page_type, \
           locale) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, \
           (SELECT CASE WHEN ?2 IN ('publish', 'unpublish', 'delete') THEN COALESCE(published_page_type, page_type) \
                   ELSE page_type END FROM hazel_entries WHERE id = ?11), ?12) RETURNING seq",
    )
    .bind(ev.at)
    .bind(ev.op)
    .bind(ev.collection)
    .bind(ev.entry_id)
    .bind(ev.rev)
    .bind(ev.path)
    .bind(ev.old_path)
    .bind(ev.by)
    .bind(ev.public)
    .bind(affected)
    .bind(ev.row_id)
    .bind(ev.locale)
    .fetch_one(&mut *conn)
    .await?;
    Ok(seq)
}

#[derive(sqlx::FromRow)]
pub(crate) struct EventRow {
    seq: i64,
    at: String,
    op: String,
    collection: String,
    entry_id: String,
    rev: Option<i64>,
    path: Option<String>,
    old_path: Option<String>,
    by: String,
    public: bool,
    affected: Option<String>,
    page_type: Option<String>,
    locale: String,
}

impl From<EventRow> for ContentEvent {
    fn from(r: EventRow) -> Self {
        ContentEvent {
            seq: r.seq,
            at: r.at,
            op: r.op,
            collection: r.collection,
            entry_id: r.entry_id,
            rev: r.rev,
            path: r.path,
            old_path: r.old_path,
            by: r.by,
            public: r.public,
            affected: r.affected.as_deref().and_then(Affected::from_column),
            page_type: r.page_type,
            locale: Some(r.locale).filter(|l| !l.is_empty()),
        }
    }
}

/// One variant per entry id: the first of `locales` it has, else its language-neutral row.
/// Keeps the order in which entries first appear.
fn best_variants(entries: Vec<Entry>, locales: &[String]) -> Vec<Entry> {
    let rank = |e: &Entry| locales.iter().position(|l| *l == e.locale).unwrap_or(locales.len());
    let mut out: Vec<Entry> = Vec::new();
    for e in entries {
        match out.iter_mut().find(|o| o.id == e.id) {
            Some(o) if rank(&e) < rank(o) => *o = e,
            Some(_) => {}
            None => out.push(e),
        }
    }
    out
}

/// Maps a unique-index violation to the field it concerns.
pub(crate) fn map_unique(e: sqlx::Error, tree: bool) -> StoreError {
    if let sqlx::Error::Database(db) = &e
        && db.is_unique_violation()
    {
        let msg = db.message();
        return StoreError::Duplicate(if tree || msg.contains(".path") { "path" } else { "slug" });
    }
    StoreError::Database(e)
}

pub(crate) fn bind_value(qb: &mut QueryBuilder<Sqlite>, v: &Value) {
    match v {
        Value::Bool(b) => qb.push_bind(*b as i64),
        Value::Number(n) => match n.as_i64() {
            Some(i) => qb.push_bind(i),
            None => qb.push_bind(n.as_f64().unwrap_or(0.0)),
        },
        Value::String(s) => qb.push_bind(s.clone()),
        other => qb.push_bind(other.to_string()),
    };
}

/// `field <op> bound`, NULL when the entry has no value for the field. SQLite-specific.
fn push_compare(qb: &mut QueryBuilder<Sqlite>, c: &Compare, data_col: &str) -> Result<()> {
    check_identifier(&c.field)?;
    let op = c.op.sql();
    let value = value_sql(data_col, &c.field);
    match c.kind {
        CompareAs::Value => {
            qb.push(format!("({value} {op} "));
            bind_value(qb, &c.bound);
        }
        CompareAs::Instant => {
            qb.push(format!("({} {op} ", utc_sql(&value)));
            push_of(qb, &c.bound, utc_sql);
        }
    }
    qb.push(")");
    Ok(())
}

/// The SQL expression a list sorts by. SQLite-specific for data fields (`json_extract`).
fn sort_expr(key: &SortKey, data_col: &str) -> String {
    match key {
        SortKey::Column(c) => {
            debug_assert!(SYSTEM_COLUMNS.contains(&c.as_str()));
            // The published copy lists by the slug and path it was published with.
            let col = match (data_col, c.as_str()) {
                ("published", "slug" | "path") => format!("published_{c}"),
                _ => c.clone(),
            };
            match c.as_str() {
                // Never null: as they are, an index has them in order.
                "created_at" | "updated_at" => col,
                _ => format!("COALESCE({col}, '')"),
            }
        }
        SortKey::Field { name, missing, by } => key_sql(&value_sql(data_col, name), missing, *by),
    }
}

pub(crate) fn check_identifier(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if ok {
        Ok(())
    } else {
        Err(StoreError::Corrupt(format!("invalid field name `{name}`")))
    }
}

#[async_trait]
impl Store for SqliteStore {
    async fn migrate(&self) -> Result<()> {
        let mut migrator = sqlx::migrate!("./migrations/sqlite");
        migrator.dangerous_set_table_name(MIGRATIONS_TABLE);
        migrator.run(&self.pool).await?;
        let _turn = self.turn().await;
        while crate::sqlite_media::read_refs(&self.pool).await? {}
        Ok(())
    }

    async fn create_entry(&self, new: NewEntry) -> Result<Entry> {
        let mut tx = self.begin_write().await?;
        let entry = insert_draft(
            &mut tx,
            Draft {
                id: &new.id,
                locale: &new.locale,
                collection: &new.collection,
                slug: new.slug.as_deref(),
                data: &new.data,
                tree: new.tree,
                parent_id: new.parent_id.as_deref(),
                position: None,
                page_type: new.page_type.as_deref(),
                rev: 1,
                created: (&new.by, &new.at),
                updated: (&new.by, &new.at),
            },
            &self.default_locale(),
        )
        .await?;
        self.finish_new(tx, entry, &new.revision, new.derived, new.publish)
            .await
    }

    async fn get_entry(&self, collection: &str, locale: &str, lookup: Lookup<'_>) -> Result<Option<Entry>> {
        let (cond, arg) = match lookup {
            Lookup::Id(id) => ("entry_id = ?3", Some(id)),
            Lookup::Slug(s) => ("slug = ?3 AND path IS NULL", Some(s)),
            Lookup::Path(p) => ("path = ?3", Some(p)),
            Lookup::PublishedSlug(s) => (
                "published_slug = ?3 AND published_path IS NULL AND published IS NOT NULL",
                Some(s),
            ),
            Lookup::PublishedPath(p) => ("published_path = ?3 AND published IS NOT NULL", Some(p)),
            Lookup::OldAddress(a) => (
                "entry_id = (SELECT o.entry_id FROM hazel_old_addresses o \
                 WHERE o.collection = ?1 AND o.locale = ?2 AND o.address = ?3) AND published IS NOT NULL",
                Some(a),
            ),
            Lookup::Singleton => ("1 = 1", None),
        };
        let sql = format!(
            "SELECT {COLUMNS} FROM hazel_entries WHERE collection = ?1 AND locale = ?2 AND {cond} \
             ORDER BY created_at, hazel_entries.id LIMIT 1"
        );
        let mut q = sqlx::query_as::<_, Row>(sqlx::AssertSqlSafe(sql))
            .bind(collection)
            .bind(locale);
        if let Some(a) = arg {
            q = q.bind(a);
        }
        q.fetch_optional(&self.pool).await?.map(Entry::try_from).transpose()
    }

    async fn space_keys(&self, prefix: &str) -> Result<Vec<String>> {
        Ok(sqlx::query_scalar(
            "SELECT DISTINCT collection FROM hazel_entries WHERE collection >= ?1 \
             AND substr(collection, 1, length(?1)) = ?1 ORDER BY collection",
        )
        .bind(prefix)
        .fetch_all(&self.pool)
        .await?)
    }

    async fn create_space(&self, space: &Space, owner: &SpaceMember) -> Result<()> {
        let _turn = self.turn().await;
        crate::sqlite_spaces::create(&self.pool, space, owner).await
    }

    async fn get_space(&self, id: &str) -> Result<Option<Space>> {
        crate::sqlite_spaces::get(&self.pool, id).await
    }

    async fn space_by_scope(&self, scope: &str) -> Result<Option<Space>> {
        crate::sqlite_spaces::by_scope(&self.pool, scope).await
    }

    async fn list_spaces(&self, user: &str) -> Result<Vec<(Space, hazel_cms_core::SpaceRole)>> {
        crate::sqlite_spaces::list(&self.pool, user).await
    }

    async fn shared_spaces(&self) -> Result<Vec<SpaceOverview>> {
        crate::sqlite_spaces::shared(&self.pool).await
    }

    async fn rename_space(&self, id: &str, name: &str, at: &str) -> Result<Space> {
        let _turn = self.turn().await;
        crate::sqlite_spaces::rename(&self.pool, id, name, at).await
    }

    async fn count_space(&self, scope: &str) -> Result<(u64, u64)> {
        crate::sqlite_spaces::count(&self.pool, scope).await
    }

    async fn delete_space(&self, scope: &str) -> Result<SpaceData> {
        let _turn = self.turn().await;
        crate::sqlite_spaces::delete_scope(&self.pool, scope).await
    }

    async fn space_members(&self, id: &str) -> Result<Vec<SpaceMember>> {
        crate::sqlite_spaces::members(&self.pool, id).await
    }

    async fn space_member(&self, id: &str, user: &str) -> Result<Option<SpaceMember>> {
        crate::sqlite_spaces::member(&self.pool, id, user).await
    }

    async fn add_space_member(&self, id: &str, member: &SpaceMember) -> Result<()> {
        let _turn = self.turn().await;
        crate::sqlite_spaces::add_member(&self.pool, id, member).await
    }

    async fn set_space_role(&self, id: &str, user: &str, role: hazel_cms_core::SpaceRole) -> Result<SpaceMember> {
        let _turn = self.turn().await;
        crate::sqlite_spaces::set_role(&self.pool, id, user, role).await
    }

    async fn remove_space_member(&self, id: &str, user: &str) -> Result<()> {
        let _turn = self.turn().await;
        crate::sqlite_spaces::remove_member(&self.pool, id, user).await
    }

    async fn set_member_name(&self, user: &str, name: &str) -> Result<()> {
        let _turn = self.turn().await;
        crate::sqlite_spaces::set_member_name(&self.pool, user, name).await
    }

    async fn person_spaces(&self, user: &str) -> Result<PersonSpaces> {
        crate::sqlite_spaces::held_by(&self.pool, user).await
    }

    async fn delete_person(&self, user: &str) -> Result<SpaceData> {
        let _turn = self.turn().await;
        crate::sqlite_spaces::delete_person(&self.pool, user).await
    }

    async fn index_fields(&self, models: &BTreeMap<String, Vec<IndexedField>>) -> Result<usize> {
        let (indexed, changed) = crate::sqlite_fields::sync(&self.pool, &self.writer, models).await?;
        if let Ok(mut i) = self.indexed.write() {
            *i = indexed;
        }
        Ok(changed)
    }

    async fn list_entries(&self, query: &ListQuery) -> Result<Page> {
        let plan = self.plan(query).await?;
        let rows: Vec<Row> = match query.content {
            // These can be too large for one text.
            Content::Whole => {
                let mut qb = self.list_query("", query, &plan)?;
                qb.build_query_as().fetch_all(&self.pool).await?
            }
            Content::Shown { .. } => {
                let mut qb = self.list_query(AS_ONE, query, &plan)?;
                let rows: String = qb.push(")").build_query_scalar().fetch_one(&self.pool).await?;
                crate::sqlite_tree::read_rows(&rows)?
            }
        };
        let fields = match &query.content {
            Content::Shown { fields: Some(f), .. } => {
                let sorted_by = match &query.sort.key {
                    SortKey::Field { name, .. } => Some(name),
                    SortKey::Column(_) => None,
                };
                Some(f.iter().chain(sorted_by).map(String::as_str).collect::<Vec<_>>())
            }
            _ => None,
        };
        let mut items = rows
            .into_iter()
            .map(|r| r.entry(fields.as_deref()))
            .collect::<Result<Vec<_>>>()?;
        let next = if items.len() > query.limit as usize {
            items.truncate(query.limit as usize);
            items.last().map(|e| Position {
                value: sort_value(e, &query.sort.key, query.source),
                id: e.row_id.clone(),
            })
        } else {
            None
        };
        Ok(Page { items, next })
    }

    async fn update_entry(&self, u: EntryUpdate) -> Result<Entry> {
        let mut tx = self.begin_write().await?;
        let current = fetch_variant(&mut tx, &u.collection, &u.id, &u.locale)
            .await?
            .ok_or(StoreError::NotFound)?;
        if let Some(rev) = u.expected_rev
            && rev != current.rev
        {
            return Err(StoreError::Conflict(Box::new(current)));
        }
        // The tree is shared by every language: a new parent moves every version of the entry.
        let (mut parent_id, mut position) = (current.parent_id.clone(), current.position.clone());
        let mut moved = false;
        if u.tree {
            if u.slug.is_none() {
                return Err(StoreError::Corrupt("a tree entry needs a slug".into()));
            }
            moved = matches!(&u.parent_id, Some(p) if *p != current.parent_id);
            if moved {
                parent_id = u.parent_id.clone().flatten();
                if let Some(p) = &parent_id {
                    crate::sqlite_tree::parent_exists(&mut tx, &u.collection, p).await?;
                    if crate::sqlite_tree::is_in_subtree(&mut tx, &u.collection, p, &current.id).await? {
                        return Err(StoreError::Cycle);
                    }
                }
                let last = crate::sqlite_tree::last_position(&mut tx, &u.collection, parent_id.as_deref()).await?;
                position = Some(fractional::key_after(last.as_deref()));
            }
        }
        let others = if moved {
            other_versions(&mut tx, &current).await?
        } else {
            Vec::new()
        };
        let data = serde_json::to_string(&u.data).expect("JSON serializes");
        let entry: Row = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "UPDATE hazel_entries SET data = ?, slug = ?, rev = rev + 1, parent_id = ?, position = ?, \
             updated_by = ?, updated_at = ?, page_type = ? WHERE id = ? AND rev = ? RETURNING {COLUMNS}"
        )))
        .bind(&data)
        .bind(&u.slug)
        .bind(&parent_id)
        .bind(&position)
        .bind(&u.by)
        .bind(&u.at)
        .bind(&u.page_type)
        .bind(&current.row_id)
        .bind(current.rev)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| map_unique(e, u.tree))?;
        let mut entry = Entry::try_from(entry)?;
        if moved {
            move_versions(&mut tx, &current, parent_id.as_deref(), position.as_deref()).await?;
        }
        // Only these change where pages are.
        if u.tree && (moved || u.slug != current.slug) {
            crate::sqlite_tree::repath(&mut tx, &u.collection, &self.default_locale(), Some(&u.id)).await?;
            entry = fetch_one_entry(&mut tx, &u.collection, &current.row_id)
                .await?
                .ok_or(StoreError::NotFound)?;
        }
        record_revision(&mut tx, &entry, &u.revision).await?;
        write_retyped(&mut tx, &entry, &u.retyped, &u.revision).await?;
        write_shared(&mut tx, &entry, &u.shared, &u.revision).await?;
        followed_move(&mut tx, &u.collection, &others, true, &u.revision, &u.by, &u.at).await?;
        let moved = entry.path != current.path;
        let seq = record_event(
            &mut tx,
            NewEvent {
                op: if moved { "move" } else { "update" },
                collection: &entry.collection,
                entry_id: &entry.id,
                row_id: &entry.row_id,
                locale: &entry.locale,
                rev: Some(entry.rev),
                path: entry.path.as_deref(),
                old_path: if moved { current.path.as_deref() } else { None },
                by: &u.by,
                at: &u.at,
                public: false,
            },
        )
        .await?;
        let (entry, seq) = finish_save(&mut tx, entry, seq, u.derived, u.publish).await?;
        tx.commit().await?;
        self.committed(seq);
        Ok(entry)
    }

    async fn put_singleton(&self, put: SingletonPut) -> Result<(Entry, bool)> {
        let mut tx = self.begin_write().await?;
        // A singleton is one entry; each language is a variant of it.
        let first: Option<(String, String)> = sqlx::query_as(
            "SELECT COALESCE(entry_id, id), id FROM hazel_entries WHERE collection = ? ORDER BY created_at, id LIMIT 1",
        )
        .bind(&put.collection)
        .fetch_optional(&mut *tx)
        .await?;
        let entry_id = first.map(|(e, _)| e);
        let existing = match &entry_id {
            Some(e) => row_of(&mut tx, &put.collection, e, &put.locale).await?,
            None => None,
        };
        let data = serde_json::to_string(&put.data).expect("JSON serializes");
        let (id, created) = match existing {
            Some(id) => {
                let current = fetch_one_entry(&mut tx, &put.collection, &id)
                    .await?
                    .ok_or(StoreError::NotFound)?;
                if let Some(rev) = put.expected_rev
                    && rev != current.rev
                {
                    return Err(StoreError::Conflict(Box::new(current)));
                }
                sqlx::query(
                    "UPDATE hazel_entries SET data = ?, rev = rev + 1, updated_by = ?, updated_at = ? WHERE id = ?",
                )
                .bind(&data)
                .bind(&put.by)
                .bind(&put.at)
                .bind(&id)
                .execute(&mut *tx)
                .await?;
                (id, false)
            }
            None => {
                if let Some(rev) = put.expected_rev
                    && rev != 0
                {
                    return Err(StoreError::NotFound);
                }
                let eid = entry_id.unwrap_or_else(hazel_cms_core::entry::new_id);
                let id = new_row_id(&mut tx, &eid, &put.locale).await?;
                sqlx::query(
                    "INSERT INTO hazel_entries (id, entry_id, locale, collection, status, data, rev, created_by, \
                     updated_by, created_at, updated_at) VALUES (?, ?, ?, ?, 'draft', ?, 1, ?, ?, ?, ?)",
                )
                .bind(&id)
                .bind(&eid)
                .bind(&put.locale)
                .bind(&put.collection)
                .bind(&data)
                .bind(&put.by)
                .bind(&put.by)
                .bind(&put.at)
                .bind(&put.at)
                .execute(&mut *tx)
                .await?;
                (id, true)
            }
        };
        let entry = fetch_one_entry(&mut tx, &put.collection, &id)
            .await?
            .ok_or(StoreError::NotFound)?;
        record_revision(&mut tx, &entry, &put.revision).await?;
        write_shared(&mut tx, &entry, &put.shared, &put.revision).await?;
        let seq = record_event(
            &mut tx,
            NewEvent {
                op: if created { "create" } else { "update" },
                collection: &entry.collection,
                entry_id: &entry.id,
                row_id: &entry.row_id,
                locale: &entry.locale,
                rev: Some(entry.rev),
                path: None,
                old_path: None,
                by: &put.by,
                at: &put.at,
                public: false,
            },
        )
        .await?;
        let (entry, seq) = finish_save(&mut tx, entry, seq, put.derived, put.publish).await?;
        tx.commit().await?;
        self.committed(seq);
        Ok((entry, created))
    }

    async fn delete_entry(&self, d: EntryDelete) -> Result<()> {
        let (collection, id, locale) = (d.collection.as_str(), d.id.as_str(), d.locale.as_str());
        let (expected_rev, by, at) = (d.expected_rev, d.by.as_str(), d.at.as_str());
        let mut tx = self.begin_write().await?;
        let current = fetch_variant(&mut tx, collection, id, locale)
            .await?
            .ok_or(StoreError::NotFound)?;
        if let Some(rev) = expected_rev
            && rev != current.rev
        {
            return Err(StoreError::Conflict(Box::new(current)));
        }
        // The tree is shared: subpages keep a page with other languages, not its last version.
        let versions: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM hazel_entries WHERE +collection = ? AND entry_id = ?")
                .bind(collection)
                .bind(id)
                .fetch_one(&mut *tx)
                .await?;
        let children: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM hazel_entries WHERE +collection = ? AND parent_id = ?")
                .bind(collection)
                .bind(id)
                .fetch_one(&mut *tx)
                .await?;
        if versions <= 1 && children > 0 {
            return Err(StoreError::HasChildren);
        }
        // The recent changes name a deleted entry, in all it had, by its last title.
        let title: Option<String> = sqlx::query_scalar(
            "SELECT title FROM hazel_search_docs WHERE entry_id = ? AND locale = ? AND state = 'draft' LIMIT 1",
        )
        .bind(id)
        .bind(locale)
        .fetch_optional(&mut *tx)
        .await?;
        let title = title.filter(|t| !t.is_empty());
        let deleted = crate::sqlite_trash::Deleted {
            title: title.as_deref(),
            by,
            by_name: d.by_name.as_deref(),
            at,
        };
        crate::sqlite_trash::put(&mut tx, &current, deleted).await?;
        // It may come back and be published under another address.
        crate::sqlite_addresses::remember(&mut tx, &current).await?;
        crate::sqlite_search::remove(&mut tx, id, locale, None).await?;
        if versions > 1 && current.row_id == id {
            // Subpages point at the entry's first row (a foreign key): another version takes it over.
            keep_first_row(&mut tx, collection, id, &self.default_locale()).await?;
        } else {
            sqlx::query("DELETE FROM hazel_entries WHERE id = ?")
                .bind(&current.row_id)
                .execute(&mut *tx)
                .await?;
        }
        close_unpublished(&mut tx, collection, id).await?;
        if current.path.is_some() {
            // Subpages in this language fall back to another language's slug for this page.
            crate::sqlite_tree::repath(&mut tx, collection, &self.default_locale(), Some(id)).await?;
        }
        let published = current.published.is_some();
        let seq = record_event(
            &mut tx,
            NewEvent {
                op: "delete",
                collection,
                entry_id: id,
                row_id: &current.row_id,
                locale,
                rev: Some(current.rev),
                // A published page is gone from its public path; a draft from its draft path.
                path: if published {
                    current.published_path.as_deref()
                } else {
                    current.path.as_deref()
                },
                old_path: None,
                by,
                at,
                public: published,
            },
        )
        .await?;
        sqlx::query("UPDATE hazel_events SET title = ? WHERE entry_id = ? AND locale = ? AND collection = ?")
            .bind(title)
            .bind(id)
            .bind(locale)
            .bind(collection)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        self.committed(seq);
        Ok(())
    }

    async fn list_trash(&self, query: &TrashQuery) -> Result<Vec<Trashed>> {
        crate::sqlite_trash::list(&self.pool, query).await
    }

    async fn get_trashed(
        &self,
        collection: &str,
        id: &str,
    ) -> Result<Option<(Trashed, serde_json::Map<String, Value>)>> {
        let found = crate::sqlite_trash::get(&mut *self.pool.acquire().await?, collection, id).await?;
        let Some(item) = found else { return Ok(None) };
        match crate::sqlite_trash::data(&self.pool, &item).await {
            Ok(data) => Ok(Some((item, data))),
            Err(StoreError::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn restore_entry(&self, r: TrashRestore) -> Result<Entry> {
        let mut tx = self.begin_write().await?;
        let item = crate::sqlite_trash::get(&mut tx, &r.collection, &r.id)
            .await?
            .ok_or(StoreError::NotFound)?;
        // The id is that of one entry in one collection.
        let taken: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM hazel_entries WHERE entry_id = ? AND (locale = ? OR collection <> ?))",
        )
        .bind(&item.entry_id)
        .bind(&r.locale)
        .bind(&r.collection)
        .fetch_one(&mut *tx)
        .await?;
        if taken {
            return Err(StoreError::Exists);
        }
        let entry = insert_draft(
            &mut tx,
            Draft {
                id: &item.entry_id,
                locale: &r.locale,
                collection: &r.collection,
                slug: r.slug.as_deref(),
                data: &r.data,
                tree: r.tree,
                parent_id: r.parent_id.as_deref(),
                position: item.position.as_deref().filter(|_| r.parent_id == item.parent_id),
                page_type: r.page_type.as_deref(),
                rev: item.rev + 1,
                created: (&item.created_by, &item.created_at),
                updated: (&r.by, &r.at),
            },
            &self.default_locale(),
        )
        .await?;
        crate::sqlite_trash::take(&mut tx, &item.id, &entry.row_id, &r.locale, &r.collection, &r.at).await?;
        self.finish_new(tx, entry, &r.revision, r.derived, None).await
    }

    async fn delete_trashed(&self, collection: &str, id: &str) -> Result<()> {
        let mut tx = self.begin_write().await?;
        if !crate::sqlite_trash::delete(&mut tx, collection, id).await? {
            return Err(StoreError::NotFound);
        }
        crate::sqlite_addresses::forget_deleted(&mut tx).await?;
        tx.commit().await
    }

    async fn prune_trash(&self, before: &str) -> Result<u64> {
        let mut tx = self.begin_write().await?;
        let n = crate::sqlite_trash::prune(&mut tx, before).await?;
        if n > 0 {
            crate::sqlite_addresses::forget_deleted(&mut tx).await?;
        }
        tx.commit().await?;
        Ok(n)
    }

    async fn comments(&self, query: &CommentQuery) -> Result<CommentPage> {
        crate::sqlite_comments::list(&self.pool, query).await
    }

    async fn comment_thread(&self, place: &CommentPlace, id: &str) -> Result<Option<Vec<Comment>>> {
        crate::sqlite_comments::thread(&self.pool, place, id).await
    }

    async fn add_comments(&self, comments: &[(Comment, Vec<Notify>)], limit: u32) -> Result<()> {
        let mut tx = self.begin_write().await?;
        for (comment, notify) in comments {
            crate::sqlite_comments::add(&mut tx, comment, limit).await?;
            if !comment.agent {
                let thread = ReadUpTo::Thread(comment.thread_id.clone());
                crate::sqlite_notifications::read(&mut tx, &comment.created_by, &thread, &comment.created_at).await?;
            }
            crate::sqlite_notifications::add(&mut tx, &comment.id, notify).await?;
        }
        tx.commit().await
    }

    async fn edit_comment(&self, id: &str, edit: &CommentEdit<'_>) -> Result<Vec<String>> {
        let mut tx = self.begin_write().await?;
        crate::sqlite_comments::edit(&mut tx, id, edit).await?;
        let gone = match edit.mentions {
            Some(mentions) => crate::sqlite_notifications::keep_mentioned(&mut tx, id, mentions).await?,
            None => vec![],
        };
        crate::sqlite_notifications::add(&mut tx, id, edit.notify).await?;
        tx.commit().await?;
        Ok(gone)
    }

    async fn resolve_comments(&self, thread: &str, by: Option<&CommentWriter>, at: &str) -> Result<()> {
        let mut tx = self.begin_write().await?;
        crate::sqlite_comments::resolve(&mut tx, thread, by, at).await?;
        tx.commit().await
    }

    async fn comment_applied(&self, thread: &str, by: &CommentWriter, at: &str) -> Result<()> {
        let mut tx = self.begin_write().await?;
        crate::sqlite_comments::applied(&mut tx, thread, by, at).await?;
        tx.commit().await
    }

    async fn delete_comment(&self, id: &str, at: &str) -> Result<Vec<String>> {
        let mut tx = self.begin_write().await?;
        let told = crate::sqlite_notifications::forget(&mut tx, "id = ?", id).await?;
        crate::sqlite_comments::delete(&mut tx, id, at).await?;
        tx.commit().await?;
        Ok(told)
    }

    async fn delete_comment_thread(&self, thread: &str) -> Result<Vec<String>> {
        let mut tx = self.begin_write().await?;
        let told = crate::sqlite_notifications::forget(&mut tx, "thread_id = ?", thread).await?;
        crate::sqlite_comments::delete_thread(&mut tx, thread).await?;
        tx.commit().await?;
        Ok(told)
    }

    async fn notifications(&self, query: &NotificationQuery<'_>) -> Result<(Vec<Notification>, u64)> {
        crate::sqlite_notifications::list(&self.pool, query).await
    }

    async fn read_notifications(&self, user: &str, what: &ReadUpTo, at: &str) -> Result<bool> {
        let mut tx = self.begin_write().await?;
        let read = crate::sqlite_notifications::read(&mut tx, user, what, at).await?;
        tx.commit().await?;
        Ok(read)
    }

    async fn notifications_after(&self, seq: i64, limit: u32) -> Result<Vec<NewNotification>> {
        crate::sqlite_notifications::after(&self.pool, seq, limit).await
    }

    async fn prune_notifications(&self, read_before: &str) -> Result<u64> {
        crate::sqlite_notifications::prune(&self.pool, read_before).await
    }

    async fn publish(&self, p: Publish) -> Result<Entry> {
        let mut tx = self.begin_write().await?;
        let current = fetch_variant(&mut tx, &p.collection, &p.id, &p.locale)
            .await?
            .ok_or(StoreError::NotFound)?;
        let (entry, seq) = publish_draft(&mut tx, current, &p, &["published"]).await?;
        tx.commit().await?;
        self.committed(seq);
        Ok(entry)
    }

    async fn list_revisions(
        &self,
        collection: &str,
        entry_id: &str,
        locale: &str,
        published_only: bool,
        before: Option<i64>,
        limit: u32,
    ) -> Result<Vec<Revision>> {
        let mut conn = self.pool.acquire().await?;
        let Some(row) = row_of(&mut conn, collection, entry_id, locale).await? else {
            return Ok(Vec::new());
        };
        let rows: Vec<RevisionRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {REVISION_COLUMNS} FROM hazel_revisions WHERE +collection = ? AND entry_id = ? AND rev < ? \
             AND (published OR NOT ?) ORDER BY rev DESC LIMIT ?"
        )))
        .bind(collection)
        .bind(&row)
        .bind(before.unwrap_or(i64::MAX))
        .bind(published_only)
        .bind(i64::from(limit))
        .fetch_all(&mut *conn)
        .await?;
        rows.into_iter().map(|r| revision_of(r, entry_id)).collect()
    }

    async fn get_revision(&self, collection: &str, entry_id: &str, locale: &str, rev: i64) -> Result<Option<Revision>> {
        let mut conn = self.pool.acquire().await?;
        let Some(row) = row_of(&mut conn, collection, entry_id, locale).await? else {
            return Ok(None);
        };
        let found: Option<RevisionRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {REVISION_COLUMNS} FROM hazel_revisions WHERE +collection = ? AND entry_id = ? AND rev = ?"
        )))
        .bind(collection)
        .bind(&row)
        .bind(rev)
        .fetch_optional(&mut *conn)
        .await?;
        found.map(|r| revision_of(r, entry_id)).transpose()
    }

    async fn live_draft(&self, row_id: &str) -> Result<Option<LiveDraft>> {
        crate::sqlite_live::get(&self.pool, row_id).await
    }

    async fn put_live_draft(&self, draft: LiveDraft) -> Result<()> {
        let mut tx = self.begin_write().await?;
        crate::sqlite_live::put(&mut tx, &draft).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn delete_live_draft(&self, row_id: &str, locale: &str) -> Result<()> {
        let mut tx = self.begin_write().await?;
        crate::sqlite_live::delete(&mut tx, row_id, locale).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn published_ids(&self, ids: &[String]) -> Result<std::collections::HashSet<String>> {
        let mut out = std::collections::HashSet::new();
        // Bounded batches keep under SQLite's variable limit.
        for chunk in ids.chunks(500) {
            let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(
                "SELECT DISTINCT entry_id FROM hazel_entries WHERE published IS NOT NULL AND entry_id IN (",
            );
            let mut sep = qb.separated(", ");
            for id in chunk {
                sep.push_bind(id.clone());
            }
            qb.push(")");
            let found: Vec<String> = qb.build_query_scalar().fetch_all(&self.pool).await?;
            out.extend(found);
        }
        Ok(out)
    }

    async fn set_derived(
        &self,
        collection: &str,
        id: &str,
        locale: &str,
        draft: &Derived,
        published: Option<(&Derived, Option<&str>)>,
    ) -> Result<()> {
        let mut tx = self.begin_write().await?;
        let e = fetch_variant(&mut tx, collection, id, locale)
            .await?
            .ok_or(StoreError::NotFound)?;
        write_derived(&mut tx, &e, &["draft"], draft).await?;
        if let Some((d, md)) = published {
            write_derived(&mut tx, &e, &["published"], d).await?;
            sqlx::query("UPDATE hazel_entries SET published_md = ? WHERE id = ? AND published IS NOT NULL")
                .bind(md)
                .bind(&e.row_id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn configure_search(&self, mode: &str, tokenizer: &str) -> Result<bool> {
        let _turn = self.turn().await;
        crate::sqlite_search::configure(&self.pool, mode, tokenizer).await
    }

    async fn search_rebuilt(&self, mode: &str) -> Result<()> {
        let _turn = self.turn().await;
        crate::sqlite_search::rebuilt(&self.pool, mode).await
    }

    async fn tidy_search(&self) -> Result<()> {
        // Other writes can go between the steps.
        loop {
            let mut tx = self.begin_write().await?;
            let more = crate::sqlite_search::merge_some(&mut tx).await?;
            tx.commit().await?;
            if !more {
                return Ok(());
            }
        }
    }

    async fn search(&self, q: &SearchQuery) -> Result<Vec<SearchHit>> {
        crate::sqlite_search::search(&self.pool, q).await
    }

    async fn backlinks(&self, target_id: &str, state: &str, locale: Option<&str>) -> Result<Vec<Backlink>> {
        crate::sqlite_search::backlinks(&self.pool, target_id, state, locale).await
    }

    async fn get_entries(&self, ids: &[String], locales: &[String]) -> Result<Vec<Entry>> {
        let mut out = Vec::new();
        for chunk in ids.chunks(400) {
            let mut qb: QueryBuilder<Sqlite> =
                QueryBuilder::new(format!("SELECT {COLUMNS} FROM hazel_entries WHERE entry_id IN ("));
            let mut sep = qb.separated(", ");
            for id in chunk {
                sep.push_bind(id.clone());
            }
            qb.push(") AND locale IN (''");
            for l in locales {
                qb.push(", ").push_bind(l.clone());
            }
            qb.push(")");
            let rows: Vec<Row> = qb.build_query_as().fetch_all(&self.pool).await?;
            out.extend(rows.into_iter().map(Entry::try_from).collect::<Result<Vec<_>>>()?);
        }
        Ok(best_variants(out, locales))
    }

    async fn entry_variants(&self, collection: &str, id: &str) -> Result<Vec<Entry>> {
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM hazel_entries WHERE +collection = ? AND entry_id = ? ORDER BY locale"
        )))
        .bind(collection)
        .bind(id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(Entry::try_from).collect()
    }

    async fn find_by_title(&self, collections: &[(&str, &str)], title: &str, locales: &[String]) -> Result<Vec<Entry>> {
        let mut out = Vec::new();
        for (collection, field) in collections {
            check_identifier(field)?;
            let mut qb: QueryBuilder<Sqlite> =
                QueryBuilder::new(format!("SELECT {COLUMNS} FROM hazel_entries WHERE collection = "));
            qb.push_bind(collection.to_string());
            let (column, title) = crate::text::any_case(&format!("json_extract(data, '$.{field}')"), title);
            qb.push(format!(" AND {column} = "));
            qb.push_bind(title).push(" AND locale IN (''");
            for l in locales {
                qb.push(", ").push_bind(l.clone());
            }
            qb.push(") LIMIT 20");
            let rows: Vec<Row> = qb.build_query_as().fetch_all(&self.pool).await?;
            out.extend(rows.into_iter().map(Entry::try_from).collect::<Result<Vec<_>>>()?);
        }
        Ok(best_variants(out, locales))
    }

    async fn variant_status(&self, collection: &str, ids: &[String]) -> Result<Vec<VariantStatus>> {
        let mut out = Vec::new();
        for chunk in ids.chunks(500) {
            let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(
                "SELECT entry_id, locale, status, COALESCE(published_rev <> rev, 0) FROM hazel_entries \
                 WHERE locale <> '' AND collection = ",
            );
            qb.push_bind(collection.to_owned()).push(" AND entry_id IN (");
            let mut sep = qb.separated(", ");
            for id in chunk {
                sep.push_bind(id.clone());
            }
            qb.push(") ORDER BY entry_id, locale");
            let rows: Vec<(String, String, String, bool)> = qb.build_query_as().fetch_all(&self.pool).await?;
            out.extend(
                rows.into_iter()
                    .map(|(entry_id, locale, status, changed)| VariantStatus {
                        entry_id,
                        locale,
                        status,
                        changed,
                    }),
            );
        }
        Ok(out)
    }

    async fn normalize_locales(&self, collection: &str, localized: bool, default_locale: &str) -> Result<u64> {
        if !default_locale.is_empty()
            && let Ok(mut d) = self.default_locale.write()
        {
            *d = default_locale.to_owned();
        }
        let mut tx = self.begin_write().await?;
        // Localized: entries saved before get the default language. No longer localized: the
        // default language's variant becomes the entry (other variants stay, unused).
        let (from, to) = if localized {
            ("", default_locale)
        } else {
            (default_locale, "")
        };
        let done = sqlx::query(
            "UPDATE hazel_entries SET locale = ?1 WHERE collection = ?3 AND locale = ?2 \
             AND NOT EXISTS (SELECT 1 FROM hazel_entries o WHERE o.entry_id = hazel_entries.entry_id \
             AND o.locale = ?1)",
        )
        .bind(to)
        .bind(from)
        .bind(collection)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if done > 0 {
            sqlx::query(
                "UPDATE hazel_links SET locale = (SELECT e.locale FROM hazel_entries e WHERE e.id = source_id) \
                 WHERE source_id IN (SELECT id FROM hazel_entries WHERE collection = ?)",
            )
            .bind(collection)
            .execute(&mut *tx)
            .await?;
            sqlx::query("UPDATE hazel_search_docs SET locale = ? WHERE collection = ? AND locale = ?")
                .bind(to)
                .bind(collection)
                .bind(from)
                .execute(&mut *tx)
                .await?;
            // Of versions that could not take over the language, the comments stay with them.
            sqlx::query(
                "UPDATE hazel_comments SET locale = ?1 WHERE collection = ?2 AND locale = ?3 AND trash_id IS NULL \
                 AND NOT EXISTS (SELECT 1 FROM hazel_entries e WHERE e.entry_id = hazel_comments.entry_id AND e.locale = ?3)",
            )
            .bind(to)
            .bind(collection)
            .bind(from)
            .execute(&mut *tx)
            .await?;
            sqlx::query("UPDATE OR REPLACE hazel_old_addresses SET locale = ? WHERE collection = ? AND locale = ?")
                .bind(to)
                .bind(collection)
                .bind(from)
                .execute(&mut *tx)
                .await?;
        }
        // Paths follow the shared tree (and the default language's slugs where a version is
        // missing); this also brings older databases in line.
        crate::sqlite_tree::repath(&mut tx, collection, default_locale, None).await?;
        tx.commit().await?;
        Ok(done)
    }

    async fn locales(&self) -> Result<Vec<String>> {
        let kept: Option<String> = sqlx::query_scalar("SELECT value FROM hazel_meta WHERE key = 'locales'")
            .fetch_optional(&self.pool)
            .await?;
        kept.map_or(Ok(Vec::new()), |v| {
            serde_json::from_str(&v).map_err(|e| StoreError::Corrupt(format!("locales: {e}")))
        })
    }

    async fn set_locales(&self, added: &[String], default_locale: &str) -> Result<()> {
        let _turn = self.turn().await;
        sqlx::query(
            "INSERT INTO hazel_meta (key, value) VALUES ('locales', ?) \
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        )
        .bind(serde_json::to_string(added).expect("JSON serializes"))
        .execute(&self.pool)
        .await?;
        if let Ok(mut d) = self.default_locale.write() {
            *d = default_locale.to_owned();
        }
        Ok(())
    }

    async fn count_locale(&self, collections: &[String], locale: &str) -> Result<u64> {
        let n: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM hazel_entries WHERE locale = ? AND collection IN (SELECT value FROM json_each(?))",
        )
        .bind(locale)
        .bind(serde_json::to_string(collections).expect("JSON serializes"))
        .fetch_one(&self.pool)
        .await?;
        Ok(n as u64)
    }

    async fn move_entry(&self, mv: EntryMove) -> Result<Entry> {
        let mut tx = self.begin_write().await?;
        let current = fetch_variant(&mut tx, &mv.collection, &mv.id, &mv.locale)
            .await?
            .ok_or(StoreError::NotFound)?;
        let row = current.row_id.clone();
        if let Some(rev) = mv.expected_rev
            && rev != current.rev
        {
            return Err(StoreError::Conflict(Box::new(current)));
        }
        let Some(own_path) = current.path.clone() else {
            return Err(StoreError::Corrupt(format!("entry {} is not a tree page", mv.id)));
        };
        // The tree is shared by every language: the move applies to all of the entry's versions.
        if let Some(p) = &mv.parent_id {
            crate::sqlite_tree::parent_exists(&mut tx, &mv.collection, p).await?;
            if crate::sqlite_tree::is_in_subtree(&mut tx, &mv.collection, p, &mv.id).await? {
                return Err(StoreError::Cycle);
            }
        }
        // The new place among the new siblings (this page left out), one row per sibling entry.
        let q = match &mv.parent_id {
            Some(_) => {
                "SELECT entry_id, MIN(position) FROM hazel_entries WHERE +collection = ? AND parent_id = ? \
                 AND entry_id <> ? GROUP BY entry_id ORDER BY MIN(position), entry_id"
            }
            None => {
                "SELECT entry_id, MIN(position) FROM hazel_entries INDEXED BY hazel_entries_tree WHERE collection = ? AND parent_id IS NULL \
                 AND path IS NOT NULL AND ? IS NULL AND entry_id <> ? GROUP BY entry_id ORDER BY MIN(position), entry_id"
            }
        };
        let siblings: Vec<(String, Option<String>)> = sqlx::query_as(q)
            .bind(&mv.collection)
            .bind(&mv.parent_id)
            .bind(&mv.id)
            .fetch_all(&mut *tx)
            .await?;
        let index = match &mv.after {
            Some(a) => {
                siblings
                    .iter()
                    .position(|(id, _)| id == a)
                    .ok_or(StoreError::NotASibling)?
                    + 1
            }
            None => 0,
        };
        let before = index.checked_sub(1).and_then(|i| siblings[i].1.as_deref());
        let next = siblings.get(index).and_then(|s| s.1.as_deref());
        let position = fractional::key_between(before, next);
        let reparent = mv.parent_id != current.parent_id;
        let others = other_versions(&mut tx, &current).await?;
        if reparent {
            sqlx::query(
                "UPDATE hazel_entries SET parent_id = ?, position = ?, rev = rev + 1, updated_by = ?, \
                 updated_at = ? WHERE id = ?",
            )
            .bind(&mv.parent_id)
            .bind(&position)
            .bind(&mv.by)
            .bind(&mv.at)
            .bind(&row)
            .execute(&mut *tx)
            .await?;
        } else {
            sqlx::query("UPDATE hazel_entries SET position = ? WHERE id = ?")
                .bind(&position)
                .bind(&row)
                .execute(&mut *tx)
                .await?;
        }
        move_versions(&mut tx, &current, mv.parent_id.as_deref(), Some(&position)).await?;
        if reparent {
            crate::sqlite_tree::repath(&mut tx, &mv.collection, &self.default_locale(), Some(&mv.id)).await?;
        }
        let entry = fetch_one_entry(&mut tx, &mv.collection, &row)
            .await?
            .ok_or(StoreError::NotFound)?;
        if reparent {
            record_revision(&mut tx, &entry, &mv.revision).await?;
        }
        followed_move(&mut tx, &mv.collection, &others, reparent, &mv.revision, &mv.by, &mv.at).await?;
        let seq = record_event(
            &mut tx,
            NewEvent {
                op: "move",
                collection: &entry.collection,
                entry_id: &entry.id,
                row_id: &entry.row_id,
                locale: &entry.locale,
                rev: Some(entry.rev),
                path: entry.path.as_deref(),
                old_path: Some(own_path.as_str()),
                by: &mv.by,
                at: &mv.at,
                // The order of published siblings changes at once; a new parent waits for publish.
                public: !reparent && entry.published.is_some(),
            },
        )
        .await?;
        tx.commit().await?;
        self.committed(seq);
        Ok(entry)
    }

    async fn tree_nodes(
        &self,
        collection: &str,
        locales: &[String],
        source: Source,
        title_field: Option<&str>,
    ) -> Result<Vec<TreeNode>> {
        crate::sqlite_tree::nodes(&self.pool, collection, locales, source, title_field).await
    }

    async fn ancestors(
        &self,
        collection: &str,
        id: &str,
        locales: &[String],
        source: Source,
        title_field: Option<&str>,
    ) -> Result<Vec<TreeNode>> {
        crate::sqlite_tree::ancestors(&self.pool, collection, id, locales, source, title_field).await
    }

    async fn unpublish_entry(&self, collection: &str, id: &str, locale: &str, by: &str, at: &str) -> Result<Entry> {
        let mut tx = self.begin_write().await?;
        let current = fetch_variant(&mut tx, collection, id, locale)
            .await?
            .ok_or(StoreError::NotFound)?;
        let row = current.row_id.clone();
        crate::sqlite_addresses::remember(&mut tx, &current).await?;
        sqlx::query(
            "UPDATE hazel_entries SET published = NULL, published_rev = NULL, status = 'draft', \
             published_at = NULL, published_slug = NULL, published_parent_id = NULL, published_path = NULL, \
             published_md = NULL, published_page_type = NULL, unpublish_at = NULL, \
             schedule_failed = NULL, updated_by = ? \
             WHERE collection = ? AND id = ?",
        )
        .bind(by)
        .bind(collection)
        .bind(&row)
        .execute(&mut *tx)
        .await?;
        clear_published(&mut tx, &current).await?;
        close_unpublished(&mut tx, collection, id).await?;
        let entry = fetch_one_entry(&mut tx, collection, &row)
            .await?
            .ok_or(StoreError::NotFound)?;
        // Unpublishing a draft changes nothing anyone can see: no event.
        let seq = if current.published.is_some() {
            Some(
                record_event(
                    &mut tx,
                    NewEvent {
                        op: "unpublish",
                        collection,
                        entry_id: id,
                        row_id: &row,
                        locale,
                        rev: Some(current.rev),
                        path: current.published_path.as_deref(),
                        old_path: None,
                        by,
                        at,
                        public: true,
                    },
                )
                .await?,
            )
        } else {
            None
        };
        tx.commit().await?;
        if let Some(seq) = seq {
            self.committed(seq);
        }
        Ok(entry)
    }

    async fn set_public(&self, collection: &str, id: &str, public: bool) -> Result<bool> {
        let mut tx = self.begin_write().await?;
        let done = sqlx::query(
            "UPDATE hazel_entries SET is_public = ?1 WHERE +collection = ?2 AND entry_id = ?3 AND is_public <> ?1 \
             AND (NOT ?1 OR EXISTS (SELECT 1 FROM hazel_entries o \
               WHERE +o.collection = ?2 AND o.entry_id = ?3 AND o.published IS NOT NULL))",
        )
        .bind(public)
        .bind(collection)
        .bind(id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(done.rows_affected() > 0)
    }

    async fn set_schedule(&self, sc: &Schedule) -> Result<Entry> {
        let mut tx = self.begin_write().await?;
        let row = row_of(&mut tx, &sc.collection, &sc.id, &sc.locale)
            .await?
            .ok_or(StoreError::NotFound)?;
        let by = (sc.publish_at.is_some() || sc.unpublish_at.is_some()).then_some(&sc.by);
        sqlx::query(
            "UPDATE hazel_entries SET publish_at = ?, unpublish_at = ?, schedule_by = ?, schedule_failed = NULL WHERE id = ?",
        )
            .bind(&sc.publish_at)
            .bind(&sc.unpublish_at)
            .bind(by)
            .bind(&row)
            .execute(&mut *tx)
            .await?;
        let entry = fetch_one_entry(&mut tx, &sc.collection, &row)
            .await?
            .ok_or(StoreError::NotFound)?;
        tx.commit().await?;
        Ok(entry)
    }

    async fn take_due(&self, now: &str, limit: u32) -> Result<Vec<DueSchedule>> {
        let mut tx = self.begin_write().await?;
        let rows: Vec<(String, String, String, String, String, String)> = sqlx::query_as(
            "SELECT id, collection, COALESCE(entry_id, id), locale, op, at FROM ( \
               SELECT id, collection, entry_id, locale, 'publish' AS op, publish_at AS at FROM hazel_entries \
               WHERE publish_at IS NOT NULL AND publish_at <= ?1 \
               UNION ALL \
               SELECT id, collection, entry_id, locale, 'unpublish', unpublish_at FROM hazel_entries \
               WHERE unpublish_at IS NOT NULL AND unpublish_at <= ?1) \
             ORDER BY at, op LIMIT ?2",
        )
        .bind(now)
        .bind(i64::from(limit))
        .fetch_all(&mut *tx)
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for (row, collection, entry_id, locale, op, at) in rows {
            let column = if op == "publish" { "publish_at" } else { "unpublish_at" };
            let by: Option<String> = sqlx::query_scalar("SELECT schedule_by FROM hazel_entries WHERE id = ?")
                .bind(&row)
                .fetch_one(&mut *tx)
                .await?;
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE hazel_entries SET {column} = NULL WHERE id = ?"
            )))
            .bind(&row)
            .execute(&mut *tx)
            .await?;
            out.push(DueSchedule {
                collection,
                entry_id,
                locale,
                op: if op == "publish" {
                    ScheduleOp::Publish
                } else {
                    ScheduleOp::Unpublish
                },
                at,
                by: by.unwrap_or_default(),
            });
        }
        tx.commit().await?;
        Ok(out)
    }

    async fn schedule_failed(&self, due: &DueSchedule, why: &Value) -> Result<()> {
        let _turn = self.turn().await;
        sqlx::query(
            "UPDATE hazel_entries SET schedule_failed = ? WHERE +collection = ? AND entry_id = ? AND locale = ?",
        )
        .bind(why.to_string())
        .bind(&due.collection)
        .bind(&due.entry_id)
        .bind(&due.locale)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn create_preview(&self, token_hash: &str, g: &PreviewGrant, at: &str) -> Result<()> {
        let _turn = self.turn().await;
        sqlx::query(
            "INSERT INTO hazel_previews (token_hash, collection, entry_id, locale, created_by, created_at, \
             expires_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(token_hash)
        .bind(&g.collection)
        .bind(&g.entry_id)
        .bind(&g.locale)
        .bind(&g.created_by)
        .bind(at)
        .bind(&g.expires_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn get_preview(&self, token_hash: &str, now: &str) -> Result<Option<PreviewGrant>> {
        let row: Option<(String, String, String, String, String)> = sqlx::query_as(
            "SELECT collection, entry_id, locale, created_by, expires_at FROM hazel_previews \
             WHERE token_hash = ? AND expires_at > ?",
        )
        .bind(token_hash)
        .bind(now)
        .fetch_optional(&self.pool)
        .await?;
        Ok(
            row.map(|(collection, entry_id, locale, created_by, expires_at)| PreviewGrant {
                collection,
                entry_id,
                locale,
                created_by,
                expires_at,
            }),
        )
    }

    async fn prune_previews(&self, now: &str) -> Result<u64> {
        let _turn = self.turn().await;
        Ok(sqlx::query("DELETE FROM hazel_previews WHERE expires_at <= ?")
            .bind(now)
            .execute(&self.pool)
            .await?
            .rows_affected())
    }

    async fn events_after(&self, seq: i64, limit: u32) -> Result<Vec<ContentEvent>> {
        let rows: Vec<EventRow> = sqlx::query_as(
            "SELECT seq, at, op, collection, entry_id, rev, path, old_path, by, public, affected, page_type, locale \
             FROM hazel_events \
             WHERE seq > ? ORDER BY seq LIMIT ?",
        )
        .bind(seq)
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(ContentEvent::from).collect())
    }

    async fn event_bounds(&self) -> Result<Option<(i64, i64)>> {
        // Asked for together in one SELECT, SQLite would read the whole log.
        let (min, max): (Option<i64>, Option<i64>) =
            sqlx::query_as("SELECT (SELECT MIN(seq) FROM hazel_events), (SELECT MAX(seq) FROM hazel_events)")
                .fetch_one(&self.pool)
                .await?;
        Ok(min.zip(max))
    }

    async fn recent_changes(
        &self,
        collections: &[ChangesOf<'_>],
        published_only: bool,
        before: Option<i64>,
        limit: u32,
    ) -> Result<Vec<RecentChange>> {
        crate::sqlite_changes::recent(&self.pool, collections, published_only, before, limit).await
    }

    async fn prune_events(&self, before: &str) -> Result<u64> {
        let _turn = self.turn().await;
        let done = sqlx::query("DELETE FROM hazel_events WHERE at < ? AND seq < (SELECT MAX(seq) FROM hazel_events)")
            .bind(before)
            .execute(&self.pool)
            .await?;
        Ok(done.rows_affected())
    }

    fn changes(&self) -> tokio::sync::watch::Receiver<i64> {
        self.changes.subscribe()
    }

    async fn upsert_user(
        &self,
        issuer: &str,
        subject: &str,
        email: Option<&str>,
        email_verified: bool,
        name: Option<&str>,
        at: &str,
    ) -> Result<User> {
        let _turn = self.turn().await;
        crate::sqlite_auth::upsert_user(&self.pool, issuer, subject, email, email_verified, name, at).await
    }

    async fn find_user_by_email(&self, email: &str) -> Result<Option<User>> {
        crate::sqlite_auth::find_by_email(&self.pool, email).await
    }

    async fn get_user(&self, id: &str) -> Result<Option<User>> {
        crate::sqlite_auth::get_user(&self.pool, id).await
    }

    async fn find_user(&self, issuer: &str, subject: &str) -> Result<Option<User>> {
        crate::sqlite_auth::find_user(&self.pool, issuer, subject).await
    }

    async fn list_users(&self) -> Result<Vec<User>> {
        crate::sqlite_auth::list_users(&self.pool).await
    }

    async fn set_user_role(
        &self,
        id: &str,
        role: Option<hazel_cms_core::Role>,
        collections: Option<Vec<String>>,
    ) -> Result<User> {
        let _turn = self.turn().await;
        crate::sqlite_auth::set_user_role(&self.pool, id, role, collections).await
    }

    async fn set_claim_role(&self, id: &str, role: Option<hazel_cms_core::Role>) -> Result<User> {
        let _turn = self.turn().await;
        crate::sqlite_auth::set_claim_role(&self.pool, id, role).await
    }

    async fn delete_user(&self, id: &str) -> Result<()> {
        let _turn = self.turn().await;
        crate::sqlite_auth::delete_user(&self.pool, id).await
    }

    async fn touch_user(&self, id: &str, at: &str) -> Result<()> {
        let _turn = self.turn().await;
        crate::sqlite_auth::touch_user(&self.pool, id, at).await
    }

    async fn create_session(&self, session: NewSession) -> Result<()> {
        let _turn = self.turn().await;
        crate::sqlite_auth::create_session(&self.pool, session).await
    }

    async fn get_session(&self, token_hash: &str) -> Result<Option<Session>> {
        crate::sqlite_auth::get_session(&self.pool, token_hash).await
    }

    async fn touch_session(&self, token_hash: &str, at: &str) -> Result<()> {
        let _turn = self.turn().await;
        crate::sqlite_auth::touch_session(&self.pool, token_hash, at).await
    }

    async fn delete_session(&self, token_hash: &str) -> Result<()> {
        let _turn = self.turn().await;
        crate::sqlite_auth::delete_session(&self.pool, token_hash).await
    }

    async fn prune_sessions(&self, now: &str, idle_before: &str) -> Result<u64> {
        let _turn = self.turn().await;
        crate::sqlite_auth::prune_sessions(&self.pool, now, idle_before).await
    }

    async fn put_login_state(&self, state: LoginState) -> Result<()> {
        let _turn = self.turn().await;
        crate::sqlite_auth::put_login_state(&self.pool, state).await
    }

    async fn take_login_state(&self, state: &str) -> Result<Option<LoginState>> {
        let _turn = self.turn().await;
        crate::sqlite_auth::take_login_state(&self.pool, state).await
    }

    async fn prune_login_states(&self, created_before: &str) -> Result<u64> {
        let _turn = self.turn().await;
        crate::sqlite_auth::prune_login_states(&self.pool, created_before).await
    }

    async fn create_media(&self, media: Media) -> Result<()> {
        let _turn = self.turn().await;
        crate::sqlite_media::create(&self.pool, media).await
    }

    async fn media_hash_is_used(&self, hash: &str) -> Result<bool> {
        crate::sqlite_media::hash_is_used(&self.pool, hash).await
    }

    async fn get_media(&self, id: &str) -> Result<Option<Media>> {
        crate::sqlite_media::get(&self.pool, id).await
    }

    async fn find_media(&self, hash: &str, filename: &str, space: Option<&str>) -> Result<Option<Media>> {
        crate::sqlite_media::find(&self.pool, hash, filename, space).await
    }

    async fn get_media_many(&self, ids: &[String]) -> Result<Vec<Media>> {
        crate::sqlite_media::get_many(&self.pool, ids).await
    }

    async fn list_media(&self, query: &MediaQuery) -> Result<Vec<Media>> {
        crate::sqlite_media::list(&self.pool, query).await
    }

    async fn update_media(&self, id: &str, alt: &str, filename: &str, at: &str) -> Result<Media> {
        let _turn = self.turn().await;
        crate::sqlite_media::update(&self.pool, id, alt, filename, at).await
    }

    async fn delete_media(&self, id: &str) -> Result<bool> {
        let _turn = self.turn().await;
        crate::sqlite_media::delete(&self.pool, id).await
    }

    async fn delete_unused_media(&self, before: &str, now: &str) -> Result<DeletedMedia> {
        let found = crate::sqlite_media::find_unused(&self.pool, before).await?;
        let _turn = self.turn().await;
        crate::sqlite_media::delete_unused(&self.pool, found, before, now).await
    }

    async fn media_uses(&self, id: &str) -> Result<Vec<MediaUse>> {
        crate::sqlite_media::uses(&self.pool, id).await
    }

    async fn media_is_used(&self, id: &str, collections: &[String]) -> Result<bool> {
        crate::sqlite_media::is_used(&self.pool, id, collections).await
    }

    async fn media_is_published(&self, id: &str, collections: &[&str], to_everyone: bool) -> Result<bool> {
        // What was published since is read by whoever asks first, unless someone is writing: the answer is right either way.
        if crate::sqlite_media::refs_are_due(&self.pool).await?
            && let Ok(_turn) = self.writer.clone().try_lock_owned()
            && let Err(e) = crate::sqlite_media::read_refs(&self.pool).await
        {
            tracing::debug!(error = %e, "could not note which files published entries use");
        }
        crate::sqlite_media::is_published(&self.pool, id, collections, to_everyone).await
    }

    async fn set_media_image_info(&self, hash: &str, info: &MediaImageInfo) -> Result<()> {
        let _turn = self.turn().await;
        crate::sqlite_media::set_image_info(&self.pool, hash, info).await
    }

    async fn media_variant_count(&self, hash: &str) -> Result<u64> {
        crate::sqlite_media::variant_count(&self.pool, hash).await
    }

    async fn add_media_variant(&self, hash: &str, key: &str, size: i64, at: &str) -> Result<()> {
        let _turn = self.turn().await;
        crate::sqlite_media::add_variant(&self.pool, hash, key, size, at).await
    }

    async fn take_media_variants(&self, hash: &str) -> Result<Vec<String>> {
        let _turn = self.turn().await;
        crate::sqlite_media::take_variants(&self.pool, hash).await
    }

    async fn list_models(&self) -> Result<Vec<StoredModel>> {
        crate::sqlite_models::list(&self.pool).await
    }

    async fn put_model(&self, model: StoredModel, public: bool) -> Result<StoredModel> {
        let mut tx = self.begin_write().await?;
        let (by, at) = (model.updated_by.clone(), model.updated_at.clone());
        let saved = crate::sqlite_models::put(&mut tx, model).await?;
        let seq = crate::sqlite_models::log(&mut tx, &saved.name, &by, &at, public).await?;
        tx.commit().await?;
        self.committed(seq);
        Ok(saved)
    }

    async fn migrate_model(&self, migration: ModelMigration) -> Result<MigrationReport> {
        let ModelMigration {
            model,
            entry: rewrite_entry,
            revision: rewrite_revision,
            typed: rewrite_typed,
            renamed,
            commit,
            public,
        } = migration;
        let to_text = |m: &serde_json::Map<String, Value>| serde_json::to_string(m).expect("JSON serializes");
        let mut report = MigrationReport::default();
        let mut tx = self.begin_write().await?;
        let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM hazel_entries WHERE collection = ? ORDER BY id")
            .bind(&model.name)
            .fetch_all(&mut *tx)
            .await?;
        for id in ids {
            let e = fetch_one_entry(&mut tx, &model.name, &id)
                .await?
                .ok_or(StoreError::NotFound)?;
            let new = rewrite_entry(&e);
            let published = new.published.as_ref().map(|(data, ..)| data);
            if new.data != e.data || published != e.published.as_ref() {
                report.entries += 1;
            }
            sqlx::query("UPDATE hazel_entries SET data = ?, published = ?, published_md = ? WHERE id = ?")
                .bind(to_text(&new.data))
                .bind(published.map(to_text))
                .bind(new.published.as_ref().and_then(|(_, _, md)| md.as_deref()))
                .bind(&e.row_id)
                .execute(&mut *tx)
                .await?;
            write_derived(&mut tx, &e, &["draft"], &new.draft).await?;
            if let Some((_, derived, _)) = &new.published {
                write_derived(&mut tx, &e, &["published"], derived).await?;
            }
            let revs: Vec<i64> = sqlx::query_scalar("SELECT rev FROM hazel_revisions WHERE entry_id = ?")
                .bind(&e.row_id)
                .fetch_all(&mut *tx)
                .await?;
            for rev in revs {
                let (text, page_type): (String, Option<String>) =
                    sqlx::query_as("SELECT data, page_type FROM hazel_revisions WHERE entry_id = ? AND rev = ?")
                        .bind(&e.row_id)
                        .bind(rev)
                        .fetch_one(&mut *tx)
                        .await?;
                let old = RevisionToRewrite {
                    data: json_object(&text)?,
                    page_type,
                    current: rev == e.rev || Some(rev) == e.published_rev,
                };
                let new = rewrite_revision(&old);
                report.dropped += u64::from(new.dropped);
                if new.data == old.data {
                    continue;
                }
                report.revisions += 1;
                sqlx::query("UPDATE hazel_revisions SET data = ? WHERE entry_id = ? AND rev = ?")
                    .bind(to_text(&new.data))
                    .bind(&e.row_id)
                    .bind(rev)
                    .execute(&mut *tx)
                    .await?;
            }
        }
        crate::sqlite_trash::migrate(&mut tx, &model.name, &rewrite_revision).await?;
        crate::sqlite_comments::rename_fields(&mut tx, &model.name, &renamed).await?;
        if let Some(rewrite) = rewrite_typed {
            crate::sqlite_live::migrate(&mut tx, &model.name, &rewrite).await?;
        }
        let saved = crate::sqlite_models::put(&mut tx, model).await?;
        if commit {
            let (by, at) = (&saved.updated_by, &saved.updated_at);
            let seq = crate::sqlite_models::log(&mut tx, &saved.name, by, at, public).await?;
            tx.commit().await?;
            self.committed(seq);
        } else {
            tx.rollback().await?;
        }
        Ok(report)
    }

    async fn delete_model(&self, name: &str, by: &str, public: bool) -> Result<()> {
        let mut tx = self.begin_write().await?;
        crate::sqlite_models::delete(&mut tx, name).await?;
        // Nobody can look into it any more, and another type of the same name is not where it came from.
        crate::sqlite_trash::clear(&mut tx, name).await?;
        crate::sqlite_addresses::forget_deleted(&mut tx).await?;
        let seq = crate::sqlite_models::log(&mut tx, name, by, &hazel_cms_core::time::now(), public).await?;
        tx.commit().await?;
        self.committed(seq);
        Ok(())
    }

    async fn release_model(&self, name: &str) -> Result<()> {
        let _turn = self.turn().await;
        crate::sqlite_models::delete(&mut *self.pool.acquire().await?, name).await
    }

    async fn count_entries(&self, collections: &[&str]) -> Result<HashMap<String, EntryCount>> {
        crate::sqlite_models::count(&self.pool, collections).await
    }

    async fn create_webhook(&self, webhook: Webhook) -> Result<()> {
        let _turn = self.turn().await;
        crate::sqlite_webhooks::create(&self.pool, webhook).await
    }

    async fn get_webhook(&self, id: &str) -> Result<Option<Webhook>> {
        crate::sqlite_webhooks::get(&self.pool, id).await
    }

    async fn list_webhooks(&self) -> Result<Vec<Webhook>> {
        crate::sqlite_webhooks::list(&self.pool).await
    }

    async fn update_webhook(&self, webhook: Webhook) -> Result<Webhook> {
        let _turn = self.turn().await;
        crate::sqlite_webhooks::update(&self.pool, webhook).await
    }

    async fn delete_webhook(&self, id: &str) -> Result<()> {
        let _turn = self.turn().await;
        crate::sqlite_webhooks::delete(&self.pool, id).await
    }

    async fn queue_webhook_events(
        &self,
        webhook_id: &str,
        last_seq: i64,
        delivery: Option<WebhookDelivery>,
    ) -> Result<()> {
        let _turn = self.turn().await;
        crate::sqlite_webhooks::queue(&self.pool, webhook_id, last_seq, delivery).await
    }

    async fn add_webhook_delivery(&self, delivery: WebhookDelivery) -> Result<()> {
        let _turn = self.turn().await;
        crate::sqlite_webhooks::add_delivery(&self.pool, delivery).await
    }

    async fn list_webhook_deliveries(
        &self,
        webhook_id: &str,
        before: Option<&str>,
        limit: u32,
    ) -> Result<Vec<WebhookDelivery>> {
        crate::sqlite_webhooks::list_deliveries(&self.pool, webhook_id, before, limit).await
    }

    async fn get_webhook_delivery(&self, id: &str) -> Result<Option<WebhookDelivery>> {
        crate::sqlite_webhooks::get_delivery(&self.pool, id).await
    }

    async fn due_webhook_deliveries(&self, now: &str, limit: u32) -> Result<Vec<WebhookDelivery>> {
        crate::sqlite_webhooks::due(&self.pool, now, limit).await
    }

    async fn next_webhook_attempt(&self) -> Result<Option<String>> {
        crate::sqlite_webhooks::next_due(&self.pool).await
    }

    async fn record_webhook_attempt(&self, id: &str, attempt: DeliveryAttempt) -> Result<()> {
        let _turn = self.turn().await;
        crate::sqlite_webhooks::record_attempt(&self.pool, id, attempt).await
    }

    async fn retry_webhook_delivery(&self, id: &str, at: &str) -> Result<WebhookDelivery> {
        let _turn = self.turn().await;
        crate::sqlite_webhooks::retry(&self.pool, id, at).await
    }

    async fn prune_webhook_deliveries(&self, before: &str) -> Result<u64> {
        let _turn = self.turn().await;
        crate::sqlite_webhooks::prune(&self.pool, before).await
    }

    async fn create_api_key(&self, key: ApiKey) -> Result<()> {
        let _turn = self.turn().await;
        crate::sqlite_auth::create_api_key(&self.pool, key).await
    }

    async fn find_api_key(&self, prefix: &str) -> Result<Option<ApiKey>> {
        crate::sqlite_auth::find_api_key(&self.pool, prefix).await
    }

    async fn list_api_keys(&self) -> Result<Vec<ApiKey>> {
        crate::sqlite_auth::list_api_keys(&self.pool).await
    }

    async fn revoke_api_key(&self, id: &str, at: &str) -> Result<ApiKey> {
        let _turn = self.turn().await;
        crate::sqlite_auth::revoke_api_key(&self.pool, id, at).await
    }

    async fn touch_api_key(&self, id: &str, at: &str) -> Result<()> {
        let _turn = self.turn().await;
        crate::sqlite_auth::touch_api_key(&self.pool, id, at).await
    }

    async fn append_audit(&self, entry: AuditEntry) -> Result<i64> {
        let _turn = self.turn().await;
        crate::sqlite_auth::append_audit(&self.pool, entry).await
    }

    async fn list_audit(&self, before: Option<i64>, limit: u32) -> Result<Vec<AuditEntry>> {
        crate::sqlite_auth::list_audit(&self.pool, before, limit).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The event log is made anew to allow `model`; clients resume where they were.
    #[tokio::test]
    async fn the_event_log_survives_the_model_events_migration() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(&dir.path().join("cms.db")).await.unwrap();
        let mut before = sqlx::migrate!("./migrations/sqlite");
        before.dangerous_set_table_name(MIGRATIONS_TABLE);
        before.migrations.to_mut().retain(|m| m.version < 28);
        before.run(&store.pool).await.unwrap();
        sqlx::raw_sql(
            "INSERT INTO hazel_events (seq, at, op, collection, entry_id, by, public, affected, locale, title) VALUES \
             (7, 't', 'publish', 'pages', 'e1', 'u', 1, '[\"e2\"]', 'de', 'Eins'), (9, 't', 'delete', 'pages', 'e1', 'u', 1, NULL, '', NULL)",
        )
        .execute(&store.pool)
        .await
        .unwrap();
        let old = store.events_after(0, 10).await.unwrap();
        store.migrate().await.unwrap();
        assert_eq!(store.events_after(0, 10).await.unwrap(), old);
        let title: String = sqlx::query_scalar("SELECT title FROM hazel_events WHERE seq = 7")
            .fetch_one(&store.pool)
            .await
            .unwrap();
        assert_eq!(title, "Eins");
        let mut conn = store.pool.acquire().await.unwrap();
        let seq = crate::sqlite_models::log(&mut conn, "shows", "u", "t", true)
            .await
            .unwrap();
        assert_eq!(seq, 10);
    }

    /// The role column is replaced to allow `viewer`; people keep their roles and stay signed in.
    #[tokio::test]
    async fn users_and_sessions_survive_the_viewer_migration() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(&dir.path().join("cms.db")).await.unwrap();
        let mut before = sqlx::migrate!("./migrations/sqlite");
        before.dangerous_set_table_name(MIGRATIONS_TABLE);
        before.migrations.to_mut().retain(|m| m.version < 18);
        before.run(&store.pool).await.unwrap();
        sqlx::raw_sql(
            "INSERT INTO hazel_users (id, issuer, subject, role, collections, created_at, role_from_claim) VALUES \
             ('u1', 'i', 'a', 'admin', NULL, 't', 0), ('u2', 'i', 'b', 'editor', '[\"pages\"]', 't', 1), \
             ('u3', 'i', 'c', NULL, NULL, 't', 0); \
             INSERT INTO hazel_sessions (token_hash, user_id, provider, created_at, last_seen_at, expires_at) \
             VALUES ('h', 'u2', 'p', 't', 't', 't')",
        )
        .execute(&store.pool)
        .await
        .unwrap();

        store.migrate().await.unwrap();
        let role = |u: Option<User>| u.unwrap().role;
        assert_eq!(
            role(store.get_user("u1").await.unwrap()),
            Some(hazel_cms_core::Role::Admin)
        );
        let u2 = store.get_user("u2").await.unwrap().unwrap();
        assert_eq!(u2.role, Some(hazel_cms_core::Role::Editor));
        assert!(u2.role_from_claim);
        assert_eq!(u2.collections, Some(vec!["pages".to_owned()]));
        assert_eq!(role(store.get_user("u3").await.unwrap()), None);
        assert_eq!(store.get_session("h").await.unwrap().unwrap().user_id, "u2");

        let viewer = Some(hazel_cms_core::Role::Viewer);
        assert_eq!(store.set_user_role("u3", viewer, None).await.unwrap().role, viewer);
        let bad = sqlx::query("UPDATE hazel_users SET role = 'owner' WHERE id = 'u3'")
            .execute(&store.pool)
            .await;
        assert!(bad.is_err(), "other roles are still refused");
    }
}
