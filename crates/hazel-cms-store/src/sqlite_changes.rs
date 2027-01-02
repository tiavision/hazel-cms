//! Recent changes: the event log joined with what people recognise a change by. SQLite only
//! (JSON functions).

use serde_json::json;
use sqlx::SqlitePool;

use crate::Result;
use crate::sqlite::EventRow;
use crate::types::{ChangesOf, RecentChange};

#[derive(sqlx::FromRow)]
struct ChangeRow {
    #[sqlx(flatten)]
    event: EventRow,
    title: Option<String>,
    found: bool,
    by_name: Option<String>,
    message: Option<String>,
}

/// `r` is the revision the change itself saved (the same number at the same time), so a publish
/// or a reorder does not repeat the edit summary of the save before it. The name of who made the
/// change is the one saved with that revision, else a user's, a host's user's, an API key's, or
/// the one on their latest revision of the entry.
///
/// With `?4`, only what readers of the published copies notice, and nothing else of the drafts: titles come from
/// the published copy then, and a deleted entry has no title.
const SQL: &str = "\
SELECT e.seq, e.at, e.op, e.collection, e.entry_id, e.rev, e.path, e.old_path, e.by, e.public, \
       e.affected, e.page_type, e.locale, \
       COALESCE(CASE WHEN c.value ->> 'title' IS NOT NULL AND json_type(iif(?4, n.published, n.data), c.value ->> 'title') = 'text' \
                     THEN json_extract(iif(?4, n.published, n.data), c.value ->> 'title') END, iif(?4, NULL, e.title)) AS title, \
       n.id IS NOT NULL AS found, \
       COALESCE(r.by_name, u.name, h.name, k.name, \
                (SELECT p.by_name FROM hazel_revisions p \
                 WHERE p.entry_id = n.id AND p.created_by = e.by AND p.by_name IS NOT NULL \
                 ORDER BY p.rev DESC LIMIT 1)) AS by_name, \
       r.message AS message \
FROM hazel_events e \
CROSS JOIN json_each(?1) c \
LEFT JOIN hazel_entries n ON n.entry_id = e.entry_id AND n.locale = e.locale AND n.collection = e.collection \
LEFT JOIN hazel_revisions r ON r.entry_id = n.id AND r.rev = e.rev AND r.created_at = e.at \
LEFT JOIN hazel_users u ON u.id = e.by \
LEFT JOIN hazel_users h ON h.issuer = 'host' AND h.subject = e.by \
LEFT JOIN hazel_api_keys k ON 'key:' || k.id = e.by \
WHERE e.collection = c.value ->> 'key' AND e.seq IN (SELECT value FROM json_each(?2)) \
ORDER BY e.seq DESC LIMIT ?3";

/// The latest events of one collection.
const LATEST: &str = "\
SELECT seq FROM hazel_events INDEXED BY hazel_events_collection \
WHERE collection = ?1 AND seq < ?2 AND (public OR NOT ?4) AND op <> 'model' ORDER BY seq DESC LIMIT ?3";

pub(crate) async fn recent(
    pool: &SqlitePool,
    collections: &[ChangesOf<'_>],
    published_only: bool,
    before: Option<i64>,
    limit: u32,
) -> Result<Vec<RecentChange>> {
    // Collection by collection, as the log may be long and a space quiet.
    let mut latest: Vec<i64> = Vec::new();
    for c in collections {
        let found: Vec<i64> = sqlx::query_scalar(LATEST)
            .bind(c.collection)
            .bind(before.unwrap_or(i64::MAX))
            .bind(i64::from(limit))
            .bind(published_only)
            .fetch_all(pool)
            .await?;
        latest.extend(found);
    }
    latest.sort_unstable_by(|a, b| b.cmp(a));
    latest.truncate(limit as usize);
    let wanted: Vec<_> = collections
        .iter()
        .map(|c| json!({ "key": c.collection, "title": c.title_field.map(|f| format!("$.\"{f}\"")) }))
        .collect();
    let rows: Vec<ChangeRow> = sqlx::query_as(SQL)
        .bind(json!(wanted).to_string())
        .bind(json!(latest).to_string())
        .bind(i64::from(limit))
        .bind(published_only)
        .fetch_all(pool)
        .await?;
    Ok(rows
        .into_iter()
        .map(|r| RecentChange {
            event: r.event.into(),
            title: r.title.filter(|t| !t.is_empty()),
            exists: r.found,
            by_name: r.by_name,
            message: r.message,
        })
        .collect())
}
