//! Media records in SQLite (the bytes are in a blob store).

use std::collections::HashSet;

use futures_util::TryStreamExt;
use sqlx::{QueryBuilder, Sqlite, SqliteConnection, SqlitePool};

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
        let (filename, text) = crate::text::any_case("filename", s);
        let (alt, _) = crate::text::any_case("alt", s);
        let pattern = format!("%{}%", like_escape(&text));
        q.push(format!(" AND ({filename} LIKE "))
            .push_bind(pattern.clone())
            .push(format!(" ESCAPE '\\' OR {alt} LIKE "))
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
    let done =
        sqlx::query("UPDATE hazel_media SET alt = ?, filename = ?, updated_at = ?, unused_since = NULL WHERE id = ?")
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
    .bind(&pattern)
    .fetch_all(pool)
    .await?;
    let mut uses: Vec<MediaUse> = rows
        .into_iter()
        .map(|(collection, id, locale, published)| MediaUse {
            collection,
            id,
            locale,
            published,
            trashed: false,
            title: None,
        })
        .collect();
    // What comes back when an entry is restored: its draft, and what was typed into it.
    let trashed: Vec<(String, String, String, Option<String>)> = sqlx::query_as(
        "SELECT t.collection, t.entry_id, t.locale, t.title FROM hazel_trash t \
         LEFT JOIN hazel_trash_revisions r ON r.trash_id = t.id AND r.rev = t.rev \
         WHERE r.data LIKE ?1 ESCAPE '\\' OR t.live_content LIKE ?1 ESCAPE '\\' ORDER BY t.collection, t.id",
    )
    .bind(&pattern)
    .fetch_all(pool)
    .await?;
    uses.extend(trashed.into_iter().map(|(collection, id, locale, title)| MediaUse {
        collection,
        id,
        locale,
        published: false,
        trashed: true,
        title,
    }));
    Ok(uses)
}

/// Whether a published entry of `collections` refers to it. Never for a file of a space: an id written
/// into some published page must not open the file.
pub(crate) async fn is_published(pool: &SqlitePool, id: &str, collections: &[&str], to_everyone: bool) -> Result<bool> {
    if collections.is_empty() {
        return Ok(false);
    }
    let marks = vec!["?"; collections.len()].join(", ");
    let sql = format!(
        "SELECT EXISTS (SELECT 1 FROM (SELECT row_id FROM hazel_media_refs WHERE media_id = ? \
             UNION ALL SELECT row_id FROM hazel_media_refs_due) r CROSS JOIN hazel_entries e ON e.id = r.row_id \
             WHERE e.published LIKE ? ESCAPE '\\' AND e.collection IN ({marks}) \
             AND (e.is_public OR NOT ? OR instr(e.collection, '~') = 0) \
             AND NOT EXISTS (SELECT 1 FROM hazel_media m WHERE m.id = ? AND m.space IS NOT NULL \
               AND substr(e.collection, instr(e.collection, '~') + 1) <> m.space))"
    );
    let mut q = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql))
        .bind(id.to_ascii_uppercase())
        .bind(format!("%{}%", like_escape(id)));
    for c in collections {
        q = q.bind(*c);
    }
    Ok(q.bind(to_everyone).bind(id).fetch_one(pool).await? != 0)
}

/// Whether published copies have changed since [`read_refs`].
pub(crate) async fn refs_are_due(pool: &SqlitePool) -> Result<bool> {
    let due: i64 = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM hazel_media_refs_due)")
        .fetch_one(pool)
        .await?;
    Ok(due != 0)
}

/// Notes the ids that the published copies which changed mention, for some of them. Returns whether there were any. The
/// triggers of migration 0026 say which.
pub(crate) async fn read_refs(pool: &SqlitePool) -> Result<bool> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let due: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT d.row_id, e.published FROM hazel_media_refs_due d LEFT JOIN hazel_entries e ON e.id = d.row_id LIMIT 200",
    )
    .fetch_all(&mut *tx)
    .await?;
    for (row, published) in &due {
        let mut ids = HashSet::new();
        hazel_cms_core::entry::collect_ids(published.as_deref().unwrap_or(""), &mut ids);
        let ids: Vec<String> = ids.into_iter().collect();
        for sql in [
            "DELETE FROM hazel_media_refs WHERE row_id = ?1 AND ?2 = ?2",
            "INSERT INTO hazel_media_refs (media_id, row_id) SELECT value, ?1 FROM json_each(?2)",
            "DELETE FROM hazel_media_refs_due WHERE row_id = ?1 AND ?2 = ?2",
        ] {
            sqlx::query(sql)
                .bind(row)
                .bind(serde_json::to_string(&ids).expect("strings serialize"))
                .execute(&mut *tx)
                .await?;
        }
    }
    tx.commit().await?;
    Ok(!due.is_empty())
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

/// Those of the files `among` that an entry mentions: in its draft, its published copy, a revision, or in what people are
/// typing into it. An entry in the trash counts as well.
async fn mentioned(conn: &mut SqliteConnection, among: &HashSet<String>) -> Result<HashSet<String>> {
    let mut out = HashSet::new();
    let mut ids = HashSet::new();
    for sql in [
        "SELECT data FROM hazel_entries",
        "SELECT published FROM hazel_entries WHERE published IS NOT NULL",
        "SELECT data FROM hazel_revisions",
        "SELECT content FROM hazel_live_drafts",
        "SELECT data FROM hazel_trash_revisions",
        "SELECT live_content FROM hazel_trash WHERE live_content IS NOT NULL",
    ] {
        let mut rows = sqlx::query_scalar::<_, String>(sql).fetch(&mut *conn);
        while let Some(text) = rows.try_next().await? {
            hazel_cms_core::entry::collect_ids(&text, &mut ids);
            out.extend(ids.drain().filter(|id| among.contains(id)));
        }
    }
    Ok(out)
}

/// What a look at all files found.
pub(crate) struct Unused {
    /// Not used, and not marked so yet.
    new: Vec<String>,
    /// Marked, but used again.
    used_again: Vec<String>,
    /// Unused for long enough.
    due: HashSet<String>,
}

/// Reads every entry with its history, so without keeping others from writing.
pub(crate) async fn find_unused(pool: &SqlitePool, before: &str) -> Result<Unused> {
    // One transaction: a text that is saved meanwhile moves from the live draft to the entry.
    let mut tx = pool.begin().await?;
    let files: Vec<(String, Option<String>)> = sqlx::query_as("SELECT id, unused_since FROM hazel_media")
        .fetch_all(&mut *tx)
        .await?;
    let mut found = Unused {
        new: vec![],
        used_again: vec![],
        due: HashSet::new(),
    };
    if files.is_empty() {
        return Ok(found);
    }
    let ids = files.iter().map(|(id, _)| id.clone()).collect();
    let used = mentioned(&mut tx, &ids).await?;
    for (id, since) in files {
        match since {
            None if !used.contains(&id) => found.new.push(id),
            Some(_) if used.contains(&id) => found.used_again.push(id),
            Some(since) if since.as_str() <= before => {
                found.due.insert(id);
            }
            _ => {}
        }
    }
    Ok(found)
}

/// Marks what [`find_unused`] found, and deletes what is due and still unused.
pub(crate) async fn delete_unused(pool: &SqlitePool, found: Unused, before: &str, now: &str) -> Result<DeletedMedia> {
    let mut gone = DeletedMedia::default();
    if found.new.is_empty() && found.used_again.is_empty() && found.due.is_empty() {
        return Ok(gone);
    }
    let list = |ids: &[String]| serde_json::to_string(ids).expect("strings serialize");
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    for (since, ids) in [(Some(now), &found.new), (None, &found.used_again)] {
        if !ids.is_empty() {
            sqlx::query("UPDATE hazel_media SET unused_since = ? WHERE id IN (SELECT value FROM json_each(?))")
                .bind(since)
                .bind(list(ids))
                .execute(&mut *tx)
                .await?;
        }
    }
    if !found.due.is_empty() {
        // Again, now that nobody can write: someone may just have put one of them into an entry.
        let used = mentioned(&mut tx, &found.due).await?;
        let due: Vec<String> = found.due.difference(&used).cloned().collect();
        gone.files = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "DELETE FROM hazel_media WHERE id IN (SELECT value FROM json_each(?)) AND unused_since <= ? RETURNING {COLUMNS}"
        )))
        .bind(list(&due))
        .bind(before)
        .fetch_all(&mut *tx)
        .await?;
        let mut hashes: Vec<String> = gone.files.iter().map(|m| m.hash.clone()).collect();
        hashes.sort();
        hashes.dedup();
        gone.unused_hashes = sqlx::query_scalar(
            "SELECT value FROM json_each(?) WHERE NOT EXISTS (SELECT 1 FROM hazel_media WHERE hash = value)",
        )
        .bind(list(&hashes))
        .fetch_all(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(gone)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    /// Whoever writes published copies, and however: the answer is right before they are read, and after.
    #[tokio::test]
    async fn files_of_published_entries_are_known_at_once() {
        let store = crate::SqliteStore::memory().await.unwrap();
        store.migrate().await.unwrap();
        let pool = store.pool();
        let id = "01MB73D0Y9MM251SPX0E3J5F8T";
        let uses = format!(r#"{{"cover":"{id}"}}"#);
        let run =
            |sql: &'static str, bind: String| async move { sqlx::query(sql).bind(bind).execute(pool).await.unwrap() };
        let public = || async { is_published(pool, id, &["posts"], true).await.unwrap() };
        let noted = || async {
            let was_due = read_refs(pool).await.unwrap();
            assert!(!refs_are_due(pool).await.unwrap());
            was_due
        };

        run(
            "INSERT INTO hazel_entries (id, entry_id, collection, status, data, published, rev, created_by, updated_by, \
             created_at, updated_at) VALUES ('a', 'a', 'posts', 'published', '{}', ?, 1, 'x', 'x', '', '')",
            uses.clone(),
        )
        .await;
        assert!(public().await);
        assert!(noted().await);
        assert!(public().await);
        assert!(!is_published(pool, id, &["pages"], true).await.unwrap());

        // What is noted never opens a file that the published copy does not mention any more.
        run("UPDATE hazel_entries SET published = ?", "{}".into()).await;
        assert!(!public().await);
        assert!(noted().await);
        run("UPDATE hazel_entries SET published = ?", uses.clone()).await;
        assert!(public().await);
        assert!(noted().await);
        // A save of the draft changes nothing here.
        run("UPDATE hazel_entries SET data = ?", uses).await;
        assert!(!noted().await);
        run("DELETE FROM hazel_entries WHERE id = ?", "a".into()).await;
        assert!(!public().await);
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM hazel_media_refs")
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(left, 0);
    }
}
