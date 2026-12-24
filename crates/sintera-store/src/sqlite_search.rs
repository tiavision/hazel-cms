//! The search index (FTS5) and link queries. SQLite only.

use sqlx::SqlitePool;

use crate::types::{Backlink, SearchHit, SearchQuery};
use crate::{Result, StoreError};

pub(crate) async fn configure(pool: &SqlitePool, mode: &str, tokenizer: &str) -> Result<bool> {
    let current: Option<String> = sqlx::query_scalar("SELECT value FROM sintera_meta WHERE key = 'search_mode'")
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
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    sqlx::query("DROP TABLE IF EXISTS sintera_search")
        .execute(&mut *tx)
        .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE VIRTUAL TABLE sintera_search USING fts5 (entry_id UNINDEXED, collection UNINDEXED, \
         state UNINDEXED, locale UNINDEXED, title UNINDEXED, lead UNINDEXED, body UNINDEXED, title_idx, \
         lead_idx, body_idx, tokenize = '{tokenizer}')"
    )))
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO sintera_meta (key, value) VALUES ('search_mode', ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
        .bind(mode)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(true)
}

#[derive(sqlx::FromRow)]
struct HitRow {
    entry_id: String,
    collection: String,
    title: String,
    lead: String,
    body: String,
    rank: f64,
}

pub(crate) async fn search(pool: &SqlitePool, q: &SearchQuery) -> Result<Vec<SearchHit>> {
    let (wt, wl, wb) = sintera_core::search::COLUMN_WEIGHTS;
    let mut qb: sqlx::QueryBuilder<sqlx::Sqlite> = sqlx::QueryBuilder::new(format!(
        "SELECT entry_id, collection, title, lead, body, \
         bm25(sintera_search, 0, 0, 0, 0, 0, 0, 0, {wt}, {wl}, {wb}) AS rank \
         FROM sintera_search WHERE sintera_search MATCH "
    ));
    qb.push_bind(q.expr.clone());
    qb.push(" AND state = ").push_bind(q.state);
    if !q.collections.is_empty() {
        qb.push(" AND collection IN (");
        let mut sep = qb.separated(", ");
        for c in &q.collections {
            sep.push_bind(c.clone());
        }
        qb.push(")");
    }
    qb.push(" ORDER BY rank, entry_id LIMIT ")
        .push_bind(i64::from(q.limit))
        .push(" OFFSET ")
        .push_bind(i64::from(q.offset));
    let rows: Vec<HitRow> = qb.build_query_as().fetch_all(pool).await?;
    Ok(rows
        .into_iter()
        .map(|r| SearchHit {
            entry_id: r.entry_id,
            collection: r.collection,
            title: r.title,
            lead: r.lead,
            body: r.body,
            rank: r.rank,
        })
        .collect())
}

pub(crate) async fn backlinks(pool: &SqlitePool, target_id: &str, state: &str) -> Result<Vec<Backlink>> {
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT l.source_id, e.collection, group_concat(DISTINCT l.field) FROM sintera_links l \
         JOIN sintera_entries e ON e.id = l.source_id \
         WHERE l.target_id = ? AND l.state = ? AND l.source_id <> l.target_id \
         GROUP BY l.source_id, e.collection ORDER BY e.collection, l.source_id",
    )
    .bind(target_id)
    .bind(state)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(source_id, collection, fields)| Backlink {
            source_id,
            collection,
            fields: fields.split(',').map(str::to_owned).collect(),
        })
        .collect())
}
