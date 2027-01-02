//! What people are typing into an entry together (live editing), kept until it is saved.

use sqlx::SqlitePool;

use crate::types::{LiveDraft, RewriteTypedFn, TypedText};
use crate::{Result, StoreError};

#[derive(sqlx::FromRow)]
struct Row {
    entry_id: String,
    locale: String,
    doc: String,
    state: Vec<u8>,
    base: Vec<u8>,
    content: String,
    people: String,
    updated_at: String,
}

pub(crate) async fn get(pool: &SqlitePool, row_id: &str) -> Result<Option<LiveDraft>> {
    let row: Option<Row> = sqlx::query_as(
        "SELECT d.entry_id, e.locale, d.doc, d.state, d.base, d.content, d.people, d.updated_at \
         FROM hazel_live_drafts d JOIN hazel_entries e ON e.id = d.entry_id WHERE d.entry_id = ?",
    )
    .bind(row_id)
    .fetch_optional(pool)
    .await?;
    let corrupt = |e: serde_json::Error| StoreError::Corrupt(e.to_string());
    row.map(|r| {
        Ok(LiveDraft {
            content: serde_json::from_str(&r.content).map_err(corrupt)?,
            people: serde_json::from_str(&r.people).map_err(corrupt)?,
            row_id: r.entry_id,
            locale: r.locale,
            doc: r.doc,
            state: r.state,
            base: r.base,
            updated_at: r.updated_at,
        })
    })
    .transpose()
}

pub(crate) async fn put(conn: &mut sqlx::SqliteConnection, d: &LiveDraft) -> Result<()> {
    // Selecting the entry writes nothing for one that was deleted meanwhile, or whose row another language took over.
    let done = sqlx::query(
        "INSERT INTO hazel_live_drafts (entry_id, doc, state, base, content, people, updated_at) \
         SELECT id, ?2, ?3, ?4, ?5, ?6, ?7 FROM hazel_entries WHERE id = ?1 AND locale = ?8 \
         ON CONFLICT (entry_id) DO UPDATE SET doc = excluded.doc, state = excluded.state, base = excluded.base, \
         content = excluded.content, people = excluded.people, updated_at = excluded.updated_at",
    )
    .bind(&d.row_id)
    .bind(&d.doc)
    .bind(&d.state)
    .bind(&d.base)
    .bind(d.content.to_string())
    .bind(serde_json::to_string(&d.people).expect("JSON serializes"))
    .bind(&d.updated_at)
    .bind(&d.locale)
    .execute(conn)
    .await?;
    if done.rows_affected() == 0 {
        return Err(StoreError::NotFound);
    }
    Ok(())
}

pub(crate) async fn delete(conn: &mut sqlx::SqliteConnection, row_id: &str, locale: &str) -> Result<()> {
    let there: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM hazel_entries WHERE id = ? AND locale = ?)")
        .bind(row_id)
        .bind(locale)
        .fetch_one(&mut *conn)
        .await?;
    if !there {
        return Err(StoreError::NotFound);
    }
    sqlx::query("DELETE FROM hazel_live_drafts WHERE entry_id = ?")
        .bind(row_id)
        .execute(conn)
        .await?;
    Ok(())
}

/// Rewrites what is typed into the entries of a content type whose definition changes, those in the trash included.
pub(crate) async fn migrate(
    conn: &mut sqlx::SqliteConnection,
    collection: &str,
    rewrite: &RewriteTypedFn,
) -> Result<()> {
    type Kept = (String, String, Vec<u8>, Vec<u8>, String);
    for (select, update) in [
        (
            "SELECT entry_id, doc, state, base, content FROM hazel_live_drafts \
             WHERE entry_id IN (SELECT id FROM hazel_entries WHERE collection = ?)",
            "UPDATE hazel_live_drafts SET doc = ?, state = ?, base = ?, content = ? WHERE entry_id = ?",
        ),
        (
            "SELECT id, live_doc, live_state, live_base, live_content FROM hazel_trash \
             WHERE collection = ? AND live_doc IS NOT NULL",
            "UPDATE hazel_trash SET live_doc = ?, live_state = ?, live_base = ?, live_content = ? WHERE id = ?",
        ),
    ] {
        let kept: Vec<Kept> = sqlx::query_as(select).bind(collection).fetch_all(&mut *conn).await?;
        for (id, doc, state, base, content) in kept {
            // One that cannot be read is passed over when the entry is opened, too.
            let Ok(content) = serde_json::from_str(&content) else {
                continue;
            };
            let new = rewrite(TypedText {
                doc,
                state,
                base,
                content,
            });
            sqlx::query(update)
                .bind(&new.doc)
                .bind(&new.state)
                .bind(&new.base)
                .bind(new.content.to_string())
                .bind(&id)
                .execute(&mut *conn)
                .await?;
        }
    }
    Ok(())
}
