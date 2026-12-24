//! What one person owns: entries of personal models (stored under `<model>~<owner>`) and
//! personal media.

use sqlx::SqlitePool;

use crate::Result;
use crate::types::PersonalData;

/// The rows of `collection` keys that belong to the owner bound as `?1`.
const OWNED: &str = "instr(collection, '~') > 0 AND substr(collection, instr(collection, '~') + 1) = ?1";

pub(crate) async fn count(pool: &SqlitePool, owner: &str) -> Result<(u64, u64)> {
    let entries: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT COUNT(DISTINCT entry_id) FROM sintera_entries WHERE {OWNED}"
    )))
    .bind(owner)
    .fetch_one(pool)
    .await?;
    let media: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sintera_media WHERE personal = 1 AND created_by = ?")
        .bind(owner)
        .fetch_one(pool)
        .await?;
    Ok((entries as u64, media as u64))
}

pub(crate) async fn delete(pool: &SqlitePool, owner: &str) -> Result<PersonalData> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let entries: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT COUNT(DISTINCT entry_id) FROM sintera_entries WHERE {OWNED}"
    )))
    .bind(owner)
    .fetch_one(&mut *tx)
    .await?;
    // The event log keeps its rows (`seq` must not go backwards), without the pages' paths and titles.
    for sql in [
        format!("DELETE FROM sintera_search WHERE {OWNED}"),
        format!("UPDATE sintera_events SET path = NULL, old_path = NULL, affected = NULL, title = NULL WHERE {OWNED}"),
        // Named here too: a host's connection may not enforce foreign keys.
        format!("DELETE FROM sintera_revisions WHERE {OWNED}"),
        format!("DELETE FROM sintera_links WHERE source_id IN (SELECT id FROM sintera_entries WHERE {OWNED})"),
        format!("DELETE FROM sintera_entries WHERE {OWNED}"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(owner)
            .execute(&mut *tx)
            .await?;
    }
    let mut hashes: Vec<String> =
        sqlx::query_scalar("DELETE FROM sintera_media WHERE personal = 1 AND created_by = ? RETURNING hash")
            .bind(owner)
            .fetch_all(&mut *tx)
            .await?;
    let media = hashes.len() as u64;
    hashes.sort();
    hashes.dedup();
    let mut unused_hashes = Vec::new();
    for hash in hashes {
        let used: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sintera_media WHERE hash = ?")
            .bind(&hash)
            .fetch_one(&mut *tx)
            .await?;
        if used == 0 {
            unused_hashes.push(hash);
        }
    }
    tx.commit().await?;
    Ok(PersonalData {
        entries: entries as u64,
        media,
        unused_hashes,
    })
}
