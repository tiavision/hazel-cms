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

/// Puts an entry's copies in `states`, which say the same, into the index, in place of those before.
///
/// Both copies go in with one statement, and best after all others that write: a statement after it makes FTS5 write out
/// what it has collected, as a piece of the index that has to be merged with others later.
pub(crate) async fn put(
    conn: &mut SqliteConnection,
    entry_id: &str,
    collection: &str,
    states: &[&str],
    locale: &str,
    d: &SearchDoc,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO hazel_search_docs (entry_id, locale, state, collection, title, title_field) \
         SELECT ?1, ?2, value, ?4, ?5, ?6 FROM json_each(?3) WHERE true \
         ON CONFLICT (entry_id, locale, state) DO UPDATE \
         SET collection = excluded.collection, title = excluded.title, title_field = excluded.title_field; \
         REPLACE INTO hazel_search (rowid, title, lead, body, scope_idx, title_idx, lead_idx, body_idx) \
         SELECT id, ?5, ?7, ?8, CASE state WHEN 'draft' THEN ?9 ELSE ?10 END, ?11, ?12, ?13 FROM hazel_search_docs \
         WHERE entry_id = ?1 AND locale = ?2 AND state IN (SELECT value FROM json_each(?3)) ORDER BY id",
    )
    .bind(entry_id)
    .bind(locale)
    .bind(serde_json::to_string(states).expect("strings serialize"))
    .bind(collection)
    .bind(&d.title)
    .bind(&d.title_field)
    .bind(&d.lead)
    .bind(&d.body)
    .bind(scope_word(collection, "draft"))
    .bind(scope_word(collection, "published"))
    .bind(&d.title_idx)
    .bind(&d.lead_idx)
    .bind(&d.body_idx)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Merges some of the pieces of the index, which takes a few milliseconds. Returns whether there may be more to merge.
///
/// Each save adds a piece, and a search looks into all of them. By itself, FTS5 leaves up to about 20, and searches take
/// twice as long. Pieces are merged with others of about their size, so a large index is rarely written anew.
pub(crate) async fn merge_some(conn: &mut SqliteConnection) -> Result<bool> {
    let changes = "SELECT total_changes()";
    let before: i64 = sqlx::query_scalar(changes).fetch_one(&mut *conn).await?;
    // (Otherwise 4 of a size are needed. The setting stays with the index, so it is written once.)
    sqlx::query(
        "INSERT INTO hazel_search (hazel_search, rank) SELECT 'usermerge', 2 \
         WHERE NOT EXISTS (SELECT 1 FROM hazel_search_config WHERE k = 'usermerge' AND v = 2)",
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query("INSERT INTO hazel_search (hazel_search, rank) VALUES ('merge', 100)")
        .execute(&mut *conn)
        .await?;
    let after: i64 = sqlx::query_scalar(changes).fetch_one(&mut *conn).await?;
    // The statement itself counts as one.
    Ok(after - before > 1)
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
    slug: Option<String>,
    path: Option<String>,
    status: String,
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

/// The hits of some parts, for a `WHERE` that goes on; nothing when there are no parts.
fn push_hits(qb: &mut sqlx::QueryBuilder<sqlx::Sqlite>, parts: &[SearchPart], state: &'static str) -> bool {
    let (wt, wl, wb) = hazel_cms_core::search::COLUMN_WEIGHTS;
    let Some(expr) = parts
        .iter()
        .map(|p| part_expr(p, state))
        .reduce(|a, b| format!("({a}) OR ({b})"))
    else {
        return false;
    };
    qb.push(format!(
        "SELECT d.id, d.entry_id, d.locale, d.collection, \
           bm25(hazel_search, 0, 0, 0, 0, {wt}, {wl}, {wb}) AS rank \
           FROM hazel_search CROSS JOIN hazel_search_docs d ON d.id = hazel_search.rowid WHERE hazel_search MATCH "
    ));
    qb.push_bind(expr);
    qb.push(" AND d.state = ").push_bind(state);
    if parts.iter().all(|p| !p.collections.is_empty()) {
        qb.push(" AND d.collection IN (");
        let mut sep = qb.separated(", ");
        for c in parts.iter().flat_map(|p| &p.collections) {
            sep.push_bind(c.clone());
        }
        qb.push(")");
    }
    true
}

pub(crate) async fn search(pool: &SqlitePool, q: &SearchQuery) -> Result<Vec<SearchHit>> {
    // The best hits first, then their texts: sorting would otherwise carry the text of every hit.
    let mut qb: sqlx::QueryBuilder<sqlx::Sqlite> = sqlx::QueryBuilder::new("WITH hits AS MATERIALIZED (");
    let mut any = push_hits(&mut qb, &q.parts, q.state);
    if any && let Some(l) = &q.locale {
        qb.push(" AND d.locale IN ('', ").push_bind(l.clone()).push(")");
    }
    // Looked up apart, since the words can have other stems there. The ranks are those of one index.
    if let (Some(l), Some(f)) = (&q.locale, &q.fallback)
        && f.locale != *l
        && !f.parts.is_empty()
    {
        if any {
            qb.push(" UNION ALL ");
        }
        any = push_hits(&mut qb, &f.parts, q.state);
        qb.push(" AND d.locale = ").push_bind(f.locale.clone());
        qb.push(" AND NOT EXISTS (SELECT 1 FROM hazel_entries o WHERE o.entry_id = d.entry_id AND o.locale = ");
        qb.push_bind(l.clone());
        qb.push(if q.state == "published" {
            " AND o.published IS NOT NULL)"
        } else {
            ")"
        });
    }
    if !any {
        return Ok(Vec::new());
    }
    qb.push(" ORDER BY rank, entry_id LIMIT ")
        .push_bind(i64::from(q.limit))
        .push(" OFFSET ")
        .push_bind(i64::from(q.offset));
    let (slug, path) = match q.state {
        "published" => ("published_slug", "published_path"),
        _ => ("slug", "path"),
    };
    qb.push(format!(
        ") SELECT h.entry_id, h.locale, h.collection, s.title, s.lead, s.body, h.rank, e.{slug} AS slug, e.{path} AS path, \
         e.status FROM hits h CROSS JOIN hazel_search s ON s.rowid = h.id \
         CROSS JOIN hazel_entries e ON e.entry_id = h.entry_id AND e.locale = h.locale ORDER BY h.rank, h.entry_id",
    ));
    let rows: Vec<HitRow> = qb.build_query_as().fetch_all(pool).await?;
    rows.into_iter()
        .map(|r| {
            Ok(SearchHit {
                status: r.status.parse().map_err(StoreError::Corrupt)?,
                entry_id: r.entry_id,
                locale: r.locale,
                collection: r.collection,
                title: r.title,
                lead: r.lead,
                body: r.body,
                rank: r.rank,
                slug: r.slug,
                path: r.path,
            })
        })
        .collect()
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
