//! The trash: deleted entries with their history, apart from the others, until they are restored or deleted for good.

use hazel_cms_core::Entry;
use sqlx::{SqliteConnection, SqlitePool};

use crate::types::{CommentPlace, RevisionToRewrite, RewriteRevisionFn, TrashQuery, Trashed};
use crate::{Result, StoreError, json_object};

const COLUMNS: &str = "id, entry_id, locale, collection, title, slug, rev, was_published, parent_id, position, path, page_type, \
                       created_by, created_at, deleted_by, deleted_by_name, deleted_at";

/// The columns of a revision besides the one that says whose it is.
const REVISION: &str =
    "collection, rev, data, slug, parent_id, created_by, by_name, created_at, published, message, page_type, also_by";

/// Who deleted an entry's version, and what it was called.
pub(crate) struct Deleted<'a> {
    pub title: Option<&'a str>,
    pub by: &'a str,
    pub by_name: Option<&'a str>,
    pub at: &'a str,
}

/// Copies a version with its history and what was typed into it. The caller then deletes it.
pub(crate) async fn put(conn: &mut SqliteConnection, e: &Entry, deleted: Deleted<'_>) -> Result<()> {
    let id = hazel_cms_core::entry::new_id();
    sqlx::query(
        "INSERT INTO hazel_trash (id, entry_id, locale, collection, title, slug, rev, was_published, parent_id, position, path, \
           page_type, created_by, created_at, deleted_by, deleted_by_name, deleted_at, \
           live_doc, live_state, live_base, live_content, live_people) \
         SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, \
           l.doc, l.state, l.base, l.content, l.people \
         FROM (SELECT 1) LEFT JOIN hazel_live_drafts l ON l.entry_id = ?18",
    )
    .bind(&id)
    .bind(&e.id)
    .bind(&e.locale)
    .bind(&e.collection)
    .bind(deleted.title)
    .bind(&e.slug)
    .bind(e.rev)
    .bind(e.published.is_some())
    .bind(&e.parent_id)
    .bind(&e.position)
    .bind(&e.path)
    .bind(&e.page_type)
    .bind(&e.created_by)
    .bind(&e.created_at)
    .bind(deleted.by)
    .bind(deleted.by_name)
    .bind(deleted.at)
    .bind(&e.row_id)
    .execute(&mut *conn)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO hazel_trash_revisions (trash_id, {REVISION}) SELECT ?, {REVISION} FROM hazel_revisions WHERE entry_id = ?"
    )))
    .bind(&id)
    .bind(&e.row_id)
    .execute(&mut *conn)
    .await?;
    // The history has the draft as its latest revision. Without it, the entry could not come back.
    sqlx::query(
        "INSERT OR IGNORE INTO hazel_trash_revisions \
           (trash_id, collection, rev, data, slug, parent_id, created_by, created_at, page_type) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&e.collection)
    .bind(e.rev)
    .bind(serde_json::to_string(&e.data).expect("JSON serializes"))
    .bind(&e.slug)
    .bind(&e.parent_id)
    .bind(&e.updated_by)
    .bind(&e.updated_at)
    .bind(&e.page_type)
    .execute(&mut *conn)
    .await?;
    let place = CommentPlace {
        collection: e.collection.clone(),
        entry_id: e.id.clone(),
        locale: e.locale.clone(),
    };
    crate::sqlite_comments::put_in_trash(conn, &place, &id).await
}

/// Gives the history, the comments and what was typed to the restored version in the row `row_id`, and takes the item out.
pub(crate) async fn take(
    conn: &mut SqliteConnection,
    id: &str,
    row_id: &str,
    locale: &str,
    collection: &str,
    at: &str,
) -> Result<()> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO hazel_revisions (entry_id, {REVISION}) SELECT ?, {REVISION} FROM hazel_trash_revisions WHERE trash_id = ?"
    )))
    .bind(row_id)
    .bind(id)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "INSERT INTO hazel_live_drafts (entry_id, doc, state, base, content, people, updated_at) \
         SELECT ?, live_doc, live_state, live_base, live_content, live_people, ? FROM hazel_trash \
         WHERE id = ? AND live_doc IS NOT NULL",
    )
    .bind(row_id)
    .bind(at)
    .bind(id)
    .execute(&mut *conn)
    .await?;
    crate::sqlite_comments::take_from_trash(conn, id, locale).await?;
    delete(conn, collection, id).await?;
    Ok(())
}

pub(crate) async fn get(conn: &mut SqliteConnection, collection: &str, id: &str) -> Result<Option<Trashed>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM hazel_trash WHERE id = ? AND collection = ?"
    )))
    .bind(id)
    .bind(collection)
    .fetch_optional(conn)
    .await?)
}

/// The data the draft had.
pub(crate) async fn data(pool: &SqlitePool, item: &Trashed) -> Result<serde_json::Map<String, serde_json::Value>> {
    let text: Option<String> =
        sqlx::query_scalar("SELECT data FROM hazel_trash_revisions WHERE trash_id = ? AND rev = ?")
            .bind(&item.id)
            .bind(item.rev)
            .fetch_optional(pool)
            .await?;
    // Restored or deleted for good meanwhile.
    json_object(&text.ok_or(StoreError::NotFound)?)
}

/// The latest first.
pub(crate) async fn list(pool: &SqlitePool, q: &TrashQuery) -> Result<Vec<Trashed>> {
    // The ids are ULIDs, in the order in which things were deleted.
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM hazel_trash WHERE collection = ?1 AND (?2 IS NULL OR id < ?2) \
         AND (?3 IS NULL OR (created_by = ?3 AND NOT was_published)) ORDER BY id DESC LIMIT ?4"
    )))
    .bind(&q.collection)
    .bind(&q.before)
    .bind(&q.unpublished_of)
    .bind(i64::from(q.limit))
    .fetch_all(pool)
    .await?)
}

/// Whether it was there.
pub(crate) async fn delete(conn: &mut SqliteConnection, collection: &str, id: &str) -> Result<bool> {
    // Named here too: a host's connection may not enforce foreign keys.
    sqlx::query(
        "DELETE FROM hazel_trash_revisions WHERE trash_id IN (SELECT id FROM hazel_trash WHERE id = ? AND collection = ?)",
    )
    .bind(id)
    .bind(collection)
    .execute(&mut *conn)
    .await?;
    let done = sqlx::query("DELETE FROM hazel_trash WHERE id = ? AND collection = ?")
        .bind(id)
        .bind(collection)
        .execute(&mut *conn)
        .await?;
    crate::sqlite_comments::forget_trashed(conn).await?;
    Ok(done.rows_affected() > 0)
}

/// Deletes all that a collection has here for good.
pub(crate) async fn clear(conn: &mut SqliteConnection, collection: &str) -> Result<()> {
    sqlx::query(
        "DELETE FROM hazel_trash_revisions WHERE trash_id IN (SELECT id FROM hazel_trash WHERE collection = ?)",
    )
    .bind(collection)
    .execute(&mut *conn)
    .await?;
    sqlx::query("DELETE FROM hazel_trash WHERE collection = ?")
        .bind(collection)
        .execute(&mut *conn)
        .await?;
    crate::sqlite_comments::forget_trashed(conn).await
}

pub(crate) async fn prune(conn: &mut SqliteConnection, before: &str) -> Result<u64> {
    sqlx::query(
        "DELETE FROM hazel_trash_revisions WHERE trash_id IN (SELECT id FROM hazel_trash WHERE deleted_at < ?)",
    )
    .bind(before)
    .execute(&mut *conn)
    .await?;
    let done = sqlx::query("DELETE FROM hazel_trash WHERE deleted_at < ?")
        .bind(before)
        .execute(&mut *conn)
        .await?;
    crate::sqlite_comments::forget_trashed(conn).await?;
    Ok(done.rows_affected())
}

/// Rewrites the deleted entries of a content type whose definition changes, so that they still fit when they come back.
pub(crate) async fn migrate(conn: &mut SqliteConnection, collection: &str, rewrite: &RewriteRevisionFn) -> Result<()> {
    let revisions: Vec<(String, i64, bool)> = sqlx::query_as(
        "SELECT r.trash_id, r.rev, r.rev = t.rev FROM hazel_trash_revisions r JOIN hazel_trash t ON t.id = r.trash_id \
         WHERE t.collection = ?",
    )
    .bind(collection)
    .fetch_all(&mut *conn)
    .await?;
    for (id, rev, current) in revisions {
        let (text, page_type): (String, Option<String>) =
            sqlx::query_as("SELECT data, page_type FROM hazel_trash_revisions WHERE trash_id = ? AND rev = ?")
                .bind(&id)
                .bind(rev)
                .fetch_one(&mut *conn)
                .await?;
        let old = RevisionToRewrite {
            data: json_object(&text)?,
            page_type,
            current,
        };
        let new = rewrite(&old);
        if new.data != old.data {
            sqlx::query("UPDATE hazel_trash_revisions SET data = ? WHERE trash_id = ? AND rev = ?")
                .bind(serde_json::to_string(&new.data).expect("JSON serializes"))
                .bind(&id)
                .bind(rev)
                .execute(&mut *conn)
                .await?;
        }
    }
    Ok(())
}
