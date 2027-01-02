//! The search index (FTS5) and link queries. SQLite only.

use sha2::{Digest, Sha256};
use sqlx::{SqliteConnection, SqlitePool};

use crate::types::{Backlink, SearchDoc, SearchHit, SearchPart, SearchQuery};
use crate::{Result, StoreError};

pub(crate) async fn configure(pool: &SqlitePool, mode: &str, tokenizer: &str) -> Result<bool> {
    let current: Option<String> = sqlx::query_scalar("SELECT value FROM hazel_meta WHERE key = 'search_mode'")
        .fetch_optional(pool)
        .await?;
    if current.as_deref() == Some(mode) {
        return Ok(false);
    }
    if !tokenizer
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == ' ' || c == '_')
    {
        return Err(StoreError::Corrupt(format!("invalid tokenizer `{tokenizer}`")));
    }
    // People search while they type: without this, the first two or three letters of a word would be looked up as every
    // word that starts with them. (`trigram` finds parts of words as they are.)
    let prefix = if tokenizer == "trigram" { "" } else { ", prefix = '2 3'" };
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    sqlx::query("DROP TABLE IF EXISTS hazel_search")
        .execute(&mut *tx)
        .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE VIRTUAL TABLE hazel_search USING fts5 (title UNINDEXED, lead UNINDEXED, body UNINDEXED, \
         scope_idx, title_idx, lead_idx, body_idx, tokenize = '{tokenizer}'{prefix})"
    )))
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM hazel_search_docs").execute(&mut *tx).await?;
    // Not `mode` yet: see `rebuilt`.
    sqlx::query("UPDATE hazel_meta SET value = '' WHERE key = 'search_mode'")
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(true)
}

pub(crate) async fn rebuilt(pool: &SqlitePool, mode: &str) -> Result<()> {
    sqlx::query(
        "INSERT INTO hazel_meta (key, value) VALUES ('search_mode', ?) \
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
    )
    .bind(mode)
    .execute(pool)
    .await?;
    Ok(())
}

/// The word that stands for the pages of `collection` in `state` in the index. Three ideographs are one token to every
/// tokenizer, also to `trigram`. Two collections could share one, so it only narrows a search down.
fn scope_word(collection: &str, state: &str) -> String {
    let hash = Sha256::digest(format!("{state} {collection}"));
    hash.chunks(4)
        .take(3)
        .map(|b| {
            let n = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) % 20_000;
            char::from_u32(0x4E00 + n).expect("a CJK ideograph")
        })
        .collect()
}

/// Adds one copy of an entry to the index. The caller has removed the one before.
pub(crate) async fn add(
    conn: &mut SqliteConnection,
    entry_id: &str,
    collection: &str,
    state: &str,
    locale: &str,
    d: &SearchDoc,
) -> Result<()> {
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO hazel_search_docs (entry_id, locale, state, collection, title, title_field) \
         VALUES (?, ?, ?, ?, ?, ?) RETURNING id",
    )
    .bind(entry_id)
    .bind(locale)
    .bind(state)
    .bind(collection)
    .bind(&d.title)
    .bind(&d.title_field)
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query(
        "INSERT INTO hazel_search (rowid, title, lead, body, scope_idx, title_idx, lead_idx, body_idx) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(id)
    .bind(&d.title)
    .bind(&d.lead)
    .bind(&d.body)
    .bind(scope_word(collection, state))
    .bind(&d.title_idx)
    .bind(&d.lead_idx)
    .bind(&d.body_idx)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Takes an entry's copy in `state` (every copy without one) out of the index.
pub(crate) async fn remove(
    conn: &mut SqliteConnection,
    entry_id: &str,
    locale: &str,
    state: Option<&str>,
) -> Result<()> {
    let ids: Vec<i64> = sqlx::query_scalar(
        "DELETE FROM hazel_search_docs WHERE entry_id = ?1 AND locale = ?2 AND (?3 IS NULL OR state = ?3) RETURNING id",
    )
    .bind(entry_id)
    .bind(locale)
    .bind(state)
    .fetch_all(&mut *conn)
    .await?;
    for id in ids {
        sqlx::query("DELETE FROM hazel_search WHERE rowid = ?")
            .bind(id)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

#[derive(sqlx::FromRow)]
struct HitRow {
    entry_id: String,
    locale: String,
    collection: String,
    title: String,
    lead: String,
    body: String,
    rank: f64,
}

/// The words of a part, in its collections only.
fn part_expr(p: &SearchPart, state: &str) -> String {
    let words = format!("{{title_idx lead_idx body_idx}} : ({})", p.expr);
    if p.collections.is_empty() {
        return words;
    }
    let scopes: Vec<String> = p
        .collections
        .iter()
        .map(|c| format!("\"{}\"", scope_word(c, state)))
        .collect();
    format!("scope_idx : ({}) AND {words}", scopes.join(" OR "))
}

pub(crate) async fn search(pool: &SqlitePool, q: &SearchQuery) -> Result<Vec<SearchHit>> {
    let (wt, wl, wb) = hazel_cms_core::search::COLUMN_WEIGHTS;
    let Some(expr) = q
        .parts
        .iter()
        .map(|p| part_expr(p, q.state))
        .reduce(|a, b| format!("({a}) OR ({b})"))
    else {
        return Ok(Vec::new());
    };
    // The best hits first, then their texts: sorting would otherwise carry the text of every hit.
    let mut qb: sqlx::QueryBuilder<sqlx::Sqlite> = sqlx::QueryBuilder::new(format!(
        "WITH hits AS MATERIALIZED (SELECT d.id, d.entry_id, d.locale, d.collection, \
           bm25(hazel_search, 0, 0, 0, 0, {wt}, {wl}, {wb}) AS rank \
           FROM hazel_search CROSS JOIN hazel_search_docs d ON d.id = hazel_search.rowid WHERE hazel_search MATCH "
    ));
    qb.push_bind(expr);
    qb.push(" AND d.state = ").push_bind(q.state);
    if let Some(l) = &q.locale {
        qb.push(" AND d.locale IN ('', ").push_bind(l.clone()).push(")");
    }
    if q.parts.iter().all(|p| !p.collections.is_empty()) {
        qb.push(" AND d.collection IN (");
        let mut sep = qb.separated(", ");
        for c in q.parts.iter().flat_map(|p| &p.collections) {
            sep.push_bind(c.clone());
        }
        qb.push(")");
    }
    qb.push(" ORDER BY rank, d.entry_id LIMIT ")
        .push_bind(i64::from(q.limit))
        .push(" OFFSET ")
        .push_bind(i64::from(q.offset));
    qb.push(
        ") SELECT h.entry_id, h.locale, h.collection, s.title, s.lead, s.body, h.rank \
         FROM hits h CROSS JOIN hazel_search s ON s.rowid = h.id ORDER BY h.rank, h.entry_id",
    );
    let rows: Vec<HitRow> = qb.build_query_as().fetch_all(pool).await?;
    Ok(rows
        .into_iter()
        .map(|r| SearchHit {
            entry_id: r.entry_id,
            locale: r.locale,
            collection: r.collection,
            title: r.title,
            lead: r.lead,
            body: r.body,
            rank: r.rank,
        })
        .collect())
}

/// Links to `target_id` (an entry id) from other entries; with `locale`, only from variants in
/// that language and from entries that are not localized.
pub(crate) async fn backlinks(
    pool: &SqlitePool,
    target_id: &str,
    state: &str,
    locale: Option<&str>,
) -> Result<Vec<Backlink>> {
    let rows: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT COALESCE(e.entry_id, e.id), e.locale, e.collection, group_concat(DISTINCT l.field) \
         FROM hazel_links l JOIN hazel_entries e ON e.id = l.source_id \
         WHERE l.target_id = ?1 AND l.state = ?2 AND COALESCE(e.entry_id, e.id) <> l.target_id \
         AND (?3 IS NULL OR e.locale IN ('', ?3)) \
         GROUP BY e.id ORDER BY e.collection, e.entry_id, e.locale",
    )
    .bind(target_id)
    .bind(state)
    .bind(locale)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(source_id, locale, collection, fields)| Backlink {
            source_id,
            locale,
            collection,
            fields: fields.split(',').map(str::to_owned).collect(),
        })
        .collect())
}
