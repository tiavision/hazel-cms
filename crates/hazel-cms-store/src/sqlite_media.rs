//! Media records in SQLite (the bytes are in a blob store).

use std::collections::HashSet;

use futures_util::TryStreamExt;
use sqlx::{QueryBuilder, Sqlite, SqlitePool};

use crate::types::*;
use crate::{Result, StoreError};

const COLUMNS: &str = "id, hash, filename, mime_type, size, width, height, alt, created_by, created_at, updated_at, kind, color, alpha, \
     space";

/// `text` for a LIKE pattern, with `%`, `_` and `\` escaped (use `ESCAPE '\'`).
fn like_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

pub(crate) async fn create(pool: &SqlitePool, m: Media) -> Result<()> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    if let Some(scope) = &m.space {
        crate::sqlite_spaces::check_exists(&mut tx, scope, &m.created_by).await?;
    }
    sqlx::query(
        "INSERT INTO hazel_media (id, hash, filename, mime_type, size, width, height, alt, created_by, created_at, updated_at, \
         kind, color, alpha, space) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&m.id)
    .bind(&m.hash)
    .bind(&m.filename)
    .bind(&m.mime_type)
    .bind(m.size)
    .bind(m.width)
    .bind(m.height)
    .bind(&m.alt)
    .bind(&m.created_by)
    .bind(&m.created_at)
    .bind(&m.updated_at)
    .bind(&m.kind)
    .bind(&m.color)
    .bind(m.alpha)
    .bind(&m.space)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn hash_is_used(pool: &SqlitePool, hash: &str) -> Result<bool> {
    let used: i64 = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM hazel_media WHERE hash = ?)")
        .bind(hash)
        .fetch_one(pool)
        .await?;
    Ok(used != 0)
}

pub(crate) async fn get(pool: &SqlitePool, id: &str) -> Result<Option<Media>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM hazel_media WHERE id = ?"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

pub(crate) async fn find(pool: &SqlitePool, hash: &str, filename: &str, space: Option<&str>) -> Result<Option<Media>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM hazel_media WHERE hash = ? AND filename = ? AND space IS ? ORDER BY created_at, id LIMIT 1"
    )))
    .bind(hash)
    .bind(filename)
    .bind(space)
    .fetch_optional(pool)
    .await?)
}

pub(crate) async fn get_many(pool: &SqlitePool, ids: &[String]) -> Result<Vec<Media>> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let mut q = QueryBuilder::<Sqlite>::new(format!("SELECT {COLUMNS} FROM hazel_media WHERE id IN ("));
    let mut sep = q.separated(", ");
    for id in ids {
        sep.push_bind(id);
    }
    q.push(")");
    Ok(q.build_query_as().fetch_all(pool).await?)
}

pub(crate) async fn list(pool: &SqlitePool, query: &MediaQuery) -> Result<Vec<Media>> {
    let mut q = QueryBuilder::<Sqlite>::new(format!("SELECT {COLUMNS} FROM hazel_media WHERE ("));
    q.push(if query.space_only { "1 = 0" } else { "space IS NULL" });
    if let Some(space) = &query.space {
        q.push(" OR space = ").push_bind(space.clone());
    }
    q.push(")");
    if let Some(s) = query.search.as_deref().filter(|s| !s.is_empty()) {
        let pattern = format!("%{}%", like_escape(&s.to_lowercase()));
        q.push(" AND (lower(filename) LIKE ")
            .push_bind(pattern.clone())
            .push(" ESCAPE '\\' OR lower(alt) LIKE ")
            .push_bind(pattern)
            .push(" ESCAPE '\\')");
    }
    if let Some(p) = query.mime_prefix.as_deref().filter(|s| !s.is_empty()) {
        q.push(" AND mime_type LIKE ")
            .push_bind(format!("{}%", like_escape(p)))
            .push(" ESCAPE '\\'");
    }
    if let Some(by) = &query.created_by {
        q.push(" AND created_by = ").push_bind(by.clone());
    }
    if let Some(scope) = &query.scope {
        let used = used_ids(pool, &scope.collections).await?;
        q.push(" AND (space IS NOT NULL OR created_by = ")
            .push_bind(scope.uploader.clone())
            .push(" OR id IN (SELECT value FROM json_each(")
            .push_bind(serde_json::to_string(&used).expect("strings serialize"))
            .push(")))");
    }
    if let Some(collections) = &query.published_in {
        let used = published_ids(pool, collections).await?;
        q.push(" AND (space IS NULL OR id IN (SELECT value FROM json_each(")
            .push_bind(serde_json::to_string(&used).expect("strings serialize"))
            .push(")))");
    }
    if let Some(before) = &query.before {
        q.push(" AND id < ").push_bind(before.clone());
    }
    q.push(" ORDER BY id DESC LIMIT ").push_bind(i64::from(query.limit));
    Ok(q.build_query_as().fetch_all(pool).await?)
}

/// Every id the entries of `collections` mention, in one pass over them: asking per media item
/// would read them all again for each.
async fn used_ids(pool: &SqlitePool, collections: &[String]) -> Result<HashSet<String>> {
    let mut out = HashSet::new();
    let mut rows = sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT data, published FROM hazel_entries WHERE collection IN (SELECT value FROM json_each(?))",
    )
    .bind(serde_json::to_string(collections).expect("strings serialize"))
    .fetch(pool);
    while let Some((data, published)) = rows.try_next().await? {
        hazel_cms_core::entry::collect_ids(&data, &mut out);
        if let Some(p) = published.filter(|p| *p != data) {
            hazel_cms_core::entry::collect_ids(&p, &mut out);
        }
    }
    Ok(out)
}

/// [`used_ids`] in the published copies only.
async fn published_ids(pool: &SqlitePool, collections: &[String]) -> Result<HashSet<String>> {
    let mut out = HashSet::new();
    let mut rows = sqlx::query_scalar::<_, String>(
        "SELECT published FROM hazel_entries WHERE published IS NOT NULL \
         AND collection IN (SELECT value FROM json_each(?))",
    )
    .bind(serde_json::to_string(collections).expect("strings serialize"))
    .fetch(pool);
    while let Some(published) = rows.try_next().await? {
        hazel_cms_core::entry::collect_ids(&published, &mut out);
    }
    Ok(out)
}

pub(crate) async fn is_used(pool: &SqlitePool, id: &str, collections: &[String]) -> Result<bool> {
    let used: i64 = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM hazel_entries WHERE collection IN (SELECT value FROM json_each(?2)) \
             AND (data LIKE ?1 ESCAPE '\\' OR published LIKE ?1 ESCAPE '\\'))",
    )
    .bind(format!("%{}%", like_escape(id)))
    .bind(serde_json::to_string(collections).expect("strings serialize"))
    .fetch_one(pool)
    .await?;
    Ok(used != 0)
}

pub(crate) async fn update(pool: &SqlitePool, id: &str, alt: &str, filename: &str, at: &str) -> Result<Media> {
    let done = sqlx::query("UPDATE hazel_media SET alt = ?, filename = ?, updated_at = ? WHERE id = ?")
        .bind(alt)
        .bind(filename)
        .bind(at)
        .bind(id)
        .execute(pool)
        .await?;
    if done.rows_affected() == 0 {
        return Err(StoreError::NotFound);
    }
    get(pool, id).await?.ok_or(StoreError::NotFound)
}

pub(crate) async fn delete(pool: &SqlitePool, id: &str) -> Result<bool> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let hash: Option<String> = sqlx::query_scalar("DELETE FROM hazel_media WHERE id = ? RETURNING hash")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(hash) = hash else {
        return Err(StoreError::NotFound);
    };
    let others: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM hazel_media WHERE hash = ?")
        .bind(&hash)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(others > 0)
}

pub(crate) async fn uses(pool: &SqlitePool, id: &str) -> Result<Vec<MediaUse>> {
    // Media ids are ULIDs: a match in the stored JSON is a reference (a media field, or a
    // `/media/<id>/…` URL in Markdown).
    let pattern = format!("%{}%", like_escape(id));
    let rows: Vec<(String, String, String, bool)> = sqlx::query_as(
        "SELECT collection, COALESCE(entry_id, id), locale, COALESCE(published LIKE ?1 ESCAPE '\\', 0) \
         FROM hazel_entries WHERE data LIKE ?1 ESCAPE '\\' OR published LIKE ?1 ESCAPE '\\' \
         ORDER BY collection, id",
    )
    .bind(pattern)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(collection, id, locale, published)| MediaUse {
            collection,
            id,
            locale,
            published,
        })
        .collect())
}

/// Whether a published entry of `collections` refers to it. Never for a file of a space: an id written
/// into some published page must not open the file.
pub(crate) async fn is_published(pool: &SqlitePool, id: &str, collections: &[&str], to_everyone: bool) -> Result<bool> {
    if collections.is_empty() {
        return Ok(false);
    }
    let marks = vec!["?"; collections.len()].join(", ");
    let sql = format!(
        "SELECT EXISTS (SELECT 1 FROM hazel_entries e WHERE e.published LIKE ? ESCAPE '\\' AND e.collection IN ({marks}) \
             AND (e.is_public OR NOT ? OR instr(e.collection, '~') = 0) \
             AND NOT EXISTS (SELECT 1 FROM hazel_media m WHERE m.id = ? AND m.space IS NOT NULL \
               AND substr(e.collection, instr(e.collection, '~') + 1) <> m.space))"
    );
    let mut q = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql)).bind(format!("%{}%", like_escape(id)));
    for c in collections {
        q = q.bind(*c);
    }
    Ok(q.bind(to_everyone).bind(id).fetch_one(pool).await? != 0)
}

pub(crate) async fn set_image_info(pool: &SqlitePool, hash: &str, info: &MediaImageInfo) -> Result<()> {
    // Per bytes, not per record: every upload of the same file gets it.
    sqlx::query("UPDATE hazel_media SET width = ?, height = ?, kind = ?, color = ?, alpha = ? WHERE hash = ?")
        .bind(info.width)
        .bind(info.height)
        .bind(&info.kind)
        .bind(&info.color)
        .bind(info.alpha)
        .bind(hash)
        .execute(pool)
        .await?;
    Ok(())
}

pub(crate) async fn variant_count(pool: &SqlitePool, hash: &str) -> Result<u64> {
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM hazel_media_variants WHERE hash = ?")
        .bind(hash)
        .fetch_one(pool)
        .await?;
    Ok(n as u64)
}

pub(crate) async fn add_variant(pool: &SqlitePool, hash: &str, key: &str, size: i64, at: &str) -> Result<()> {
    sqlx::query("INSERT OR IGNORE INTO hazel_media_variants (hash, key, size, created_at) VALUES (?, ?, ?, ?)")
        .bind(hash)
        .bind(key)
        .bind(size)
        .bind(at)
        .execute(pool)
        .await?;
    Ok(())
}

pub(crate) async fn take_variants(pool: &SqlitePool, hash: &str) -> Result<Vec<String>> {
    Ok(
        sqlx::query_scalar("DELETE FROM hazel_media_variants WHERE hash = ? RETURNING key")
            .bind(hash)
            .fetch_all(pool)
            .await?,
    )
}
