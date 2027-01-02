//! Comments on entries.

use std::collections::BTreeMap;

use sqlx::{SqliteConnection, SqlitePool};

use crate::types::{Comment, CommentEdit, CommentPage, CommentPlace, CommentQuery, CommentWriter, Mention};
use crate::{Result, StoreError};

const COLUMNS: &str = "id, thread_id, collection, entry_id, locale, field, passage, suggestion, applied_at, on_draft, rev, resolved_at, resolved_by, \
                       resolved_by_name, body, created_by, by_name, agent, created_at, edited_at, deleted_at, mentions";

/// The threads of a version: `?1` to `?3` are its place, `?4` is whether those on the draft count.
const THREADS: &str = "collection = ?1 AND entry_id = ?2 AND locale = ?3 AND trash_id IS NULL AND id = thread_id \
                       AND (?4 OR NOT on_draft)";

pub(crate) async fn list(pool: &SqlitePool, q: &CommentQuery) -> Result<CommentPage> {
    // One moment for all of it.
    let mut tx = pool.begin().await?;
    let (open, resolved): (i64, i64) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT COUNT(*) - COUNT(resolved_at), COUNT(resolved_at) FROM hazel_comments WHERE {THREADS}"
    )))
    .bind(&q.place.collection)
    .bind(&q.place.entry_id)
    .bind(&q.place.locale)
    .bind(q.drafts)
    .fetch_one(&mut *tx)
    .await?;
    let rows: Vec<Comment> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM hazel_comments WHERE thread_id IN (SELECT id FROM hazel_comments WHERE {THREADS} \
           AND (?5 IS NULL OR (resolved_at IS NOT NULL) = ?5) AND (?6 IS NULL OR id > ?6) ORDER BY id LIMIT ?7) \
         ORDER BY thread_id, id <> thread_id, id"
    )))
    .bind(&q.place.collection)
    .bind(&q.place.entry_id)
    .bind(&q.place.locale)
    .bind(q.drafts)
    .bind(q.resolved)
    .bind(&q.after)
    .bind(i64::from(q.limit))
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let mut threads: Vec<Vec<Comment>> = Vec::new();
    for c in rows {
        match threads.last_mut() {
            Some(t) if t[0].thread_id == c.thread_id => t.push(c),
            _ => threads.push(vec![c]),
        }
    }
    Ok(CommentPage {
        threads,
        open: open as u64,
        resolved: resolved as u64,
    })
}

/// The thread that the comment `id` is in. The one that starts it is the first.
pub(crate) async fn thread(pool: &SqlitePool, place: &CommentPlace, id: &str) -> Result<Option<Vec<Comment>>> {
    let rows: Vec<Comment> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM hazel_comments WHERE thread_id = (SELECT thread_id FROM hazel_comments \
           WHERE id = ? AND collection = ? AND entry_id = ? AND locale = ? AND trash_id IS NULL) \
         ORDER BY id <> thread_id, id"
    )))
    .bind(id)
    .bind(&place.collection)
    .bind(&place.entry_id)
    .bind(&place.locale)
    .fetch_all(pool)
    .await?;
    Ok((!rows.is_empty()).then_some(rows))
}

pub(crate) async fn add(conn: &mut SqliteConnection, c: &Comment, limit: u32) -> Result<()> {
    let there: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM hazel_entries WHERE collection = ? AND entry_id = ? AND locale = ?)",
    )
    .bind(&c.collection)
    .bind(&c.entry_id)
    .bind(&c.locale)
    .fetch_one(&mut *conn)
    .await?;
    if !there {
        return Err(StoreError::NotFound);
    }
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM hazel_comments WHERE collection = ? AND entry_id = ? AND locale = ? AND trash_id IS NULL",
    )
    .bind(&c.collection)
    .bind(&c.entry_id)
    .bind(&c.locale)
    .fetch_one(&mut *conn)
    .await?;
    if count >= i64::from(limit) {
        return Err(StoreError::TooManyComments);
    }
    if c.id != c.thread_id {
        // Someone who answers is not done with it.
        let reopened = sqlx::query(
            "UPDATE hazel_comments SET resolved_at = NULL, resolved_by = NULL, resolved_by_name = NULL \
             WHERE id = ? AND id = thread_id AND collection = ? AND entry_id = ? AND locale = ? AND trash_id IS NULL",
        )
        .bind(&c.thread_id)
        .bind(&c.collection)
        .bind(&c.entry_id)
        .bind(&c.locale)
        .execute(&mut *conn)
        .await?;
        if reopened.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
    }
    sqlx::query(
        "INSERT INTO hazel_comments (id, thread_id, collection, entry_id, locale, field, passage, suggestion, on_draft, rev, \
           body, created_by, by_name, agent, created_at, mentions) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&c.id)
    .bind(&c.thread_id)
    .bind(&c.collection)
    .bind(&c.entry_id)
    .bind(&c.locale)
    .bind(&c.field)
    .bind(
        c.passage
            .as_ref()
            .map(|p| serde_json::to_string(p).expect("JSON serializes")),
    )
    .bind(&c.suggestion)
    .bind(c.on_draft)
    .bind(c.rev)
    .bind(&c.body)
    .bind(&c.created_by)
    .bind(&c.by_name)
    .bind(c.agent)
    .bind(&c.created_at)
    .bind(json(&c.mentions))
    .execute(&mut *conn)
    .await?;
    Ok(())
}

pub(crate) async fn edit(conn: &mut SqliteConnection, id: &str, e: &CommentEdit<'_>) -> Result<()> {
    let done = sqlx::query(
        "UPDATE hazel_comments SET body = ?, mentions = COALESCE(?, mentions), edited_at = ? \
         WHERE id = ? AND deleted_at IS NULL AND trash_id IS NULL",
    )
    .bind(e.body)
    .bind(e.mentions.map(json))
    .bind(e.at)
    .bind(id)
    .execute(conn)
    .await?;
    found(done.rows_affected())
}

/// `by` resolves the thread, `None` opens it again. Who resolved it first stays.
pub(crate) async fn resolve(
    conn: &mut SqliteConnection,
    thread: &str,
    by: Option<&CommentWriter>,
    at: &str,
) -> Result<()> {
    let query = match by {
        Some(by) => sqlx::query(
            "UPDATE hazel_comments SET resolved_by = CASE WHEN resolved_at IS NULL THEN ?1 ELSE resolved_by END, \
               resolved_by_name = CASE WHEN resolved_at IS NULL THEN ?2 ELSE resolved_by_name END, \
               resolved_at = COALESCE(resolved_at, ?3) \
             WHERE id = ?4 AND id = thread_id AND trash_id IS NULL",
        )
        .bind(&by.id)
        .bind(&by.name)
        .bind(at),
        None => sqlx::query(
            "UPDATE hazel_comments SET resolved_by = NULL, resolved_by_name = NULL, resolved_at = NULL \
             WHERE id = ? AND id = thread_id AND trash_id IS NULL",
        ),
    };
    let done = query.bind(thread).execute(conn).await?;
    found(done.rows_affected())
}

/// What the thread suggests was done: that resolves it, too.
pub(crate) async fn applied(conn: &mut SqliteConnection, thread: &str, by: &CommentWriter, at: &str) -> Result<()> {
    sqlx::query("UPDATE hazel_comments SET applied_at = ? WHERE id = ? AND id = thread_id AND trash_id IS NULL")
        .bind(at)
        .bind(thread)
        .execute(&mut *conn)
        .await?;
    resolve(conn, thread, Some(by), at).await
}

pub(crate) async fn delete(conn: &mut SqliteConnection, id: &str, at: &str) -> Result<()> {
    let thread: Option<String> = sqlx::query_scalar(
        "UPDATE hazel_comments SET body = '', suggestion = NULL, created_by = '', by_name = NULL, edited_at = NULL, mentions = '[]', deleted_at = ? \
         WHERE id = ? AND deleted_at IS NULL AND trash_id IS NULL RETURNING thread_id",
    )
    .bind(at)
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?;
    let thread = thread.ok_or(StoreError::NotFound)?;
    // Only what others answered keeps its place.
    sqlx::query(
        "DELETE FROM hazel_comments WHERE thread_id = ?1 AND deleted_at IS NOT NULL AND NOT EXISTS \
           (SELECT 1 FROM hazel_comments l WHERE l.thread_id = ?1 AND l.deleted_at IS NULL \
             AND (l.id > hazel_comments.id OR hazel_comments.id = ?1))",
    )
    .bind(&thread)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

pub(crate) async fn delete_thread(conn: &mut SqliteConnection, thread: &str) -> Result<()> {
    let done = sqlx::query("DELETE FROM hazel_comments WHERE thread_id = ? AND trash_id IS NULL")
        .bind(thread)
        .execute(conn)
        .await?;
    found(done.rows_affected())
}

fn json(mentions: &[Mention]) -> String {
    serde_json::to_string(mentions).expect("JSON serializes")
}

fn found(rows: u64) -> Result<()> {
    if rows == 0 { Err(StoreError::NotFound) } else { Ok(()) }
}

/// Moves a version's comments along with it into the trash.
pub(crate) async fn put_in_trash(conn: &mut SqliteConnection, place: &CommentPlace, trash_id: &str) -> Result<()> {
    sqlx::query(
        "UPDATE hazel_comments SET trash_id = ? WHERE collection = ? AND entry_id = ? AND locale = ? AND trash_id IS NULL",
    )
    .bind(trash_id)
    .bind(&place.collection)
    .bind(&place.entry_id)
    .bind(&place.locale)
    .execute(conn)
    .await?;
    Ok(())
}

pub(crate) async fn take_from_trash(conn: &mut SqliteConnection, trash_id: &str, locale: &str) -> Result<()> {
    sqlx::query("UPDATE hazel_comments SET trash_id = NULL, locale = ? WHERE trash_id = ?")
        .bind(locale)
        .bind(trash_id)
        .execute(conn)
        .await?;
    Ok(())
}

/// Deletes those of what is no longer in the trash.
pub(crate) async fn forget_trashed(conn: &mut SqliteConnection) -> Result<()> {
    sqlx::query(
        "DELETE FROM hazel_comments WHERE trash_id IS NOT NULL AND trash_id NOT IN (SELECT id FROM hazel_trash)",
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// The comments on fields that get another name follow them.
pub(crate) async fn rename_fields(
    conn: &mut SqliteConnection,
    collection: &str,
    renamed: &BTreeMap<String, String>,
) -> Result<()> {
    if renamed.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "UPDATE hazel_comments SET field = (SELECT value FROM json_each(?1) WHERE key = field) \
         WHERE collection = ?2 AND field IN (SELECT key FROM json_each(?1))",
    )
    .bind(serde_json::to_string(renamed).expect("JSON serializes"))
    .bind(collection)
    .execute(conn)
    .await?;
    Ok(())
}

/// What a deleted person wrote to others stays, without saying who wrote it.
pub(crate) async fn forget_person(conn: &mut SqliteConnection, user: &str) -> Result<()> {
    for sql in [
        "UPDATE hazel_comments SET created_by = '', by_name = NULL WHERE created_by = ?",
        "UPDATE hazel_comments SET resolved_by = '', resolved_by_name = NULL WHERE resolved_by = ?",
    ] {
        sqlx::query(sql).bind(user).execute(&mut *conn).await?;
    }
    crate::sqlite_notifications::forget_person(conn, user).await
}
