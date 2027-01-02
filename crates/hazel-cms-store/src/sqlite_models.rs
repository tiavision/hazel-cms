//! Content types stored in SQLite (created through the admin API).

use std::collections::HashMap;

use sqlx::{SqliteConnection, SqlitePool};

use crate::types::{EntryCount, StoredModel};
use crate::{Result, StoreError};

#[derive(sqlx::FromRow)]
struct ModelRow {
    name: String,
    definition: String,
    created_by: String,
    created_at: String,
    updated_by: String,
    updated_at: String,
}

impl TryFrom<ModelRow> for StoredModel {
    type Error = StoreError;
    fn try_from(r: ModelRow) -> Result<Self> {
        Ok(StoredModel {
            definition: serde_json::from_str(&r.definition).map_err(|e| StoreError::Corrupt(e.to_string()))?,
            name: r.name,
            created_by: r.created_by,
            created_at: r.created_at,
            updated_by: r.updated_by,
            updated_at: r.updated_at,
        })
    }
}

pub(crate) async fn list(pool: &SqlitePool) -> Result<Vec<StoredModel>> {
    sqlx::query_as::<_, ModelRow>(
        "SELECT name, definition, created_by, created_at, updated_by, updated_at FROM hazel_models ORDER BY name",
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(StoredModel::try_from)
    .collect()
}

/// Creates the model, or replaces its definition (keeping `created_*`).
pub(crate) async fn put(conn: &mut SqliteConnection, m: StoredModel) -> Result<StoredModel> {
    let definition = serde_json::to_string(&m.definition).expect("JSON serializes");
    sqlx::query(
        "INSERT INTO hazel_models (name, definition, created_by, created_at, updated_by, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?) \
         ON CONFLICT (name) DO UPDATE SET definition = excluded.definition, \
         updated_by = excluded.updated_by, updated_at = excluded.updated_at",
    )
    .bind(&m.name)
    .bind(&definition)
    .bind(&m.created_by)
    .bind(&m.created_at)
    .bind(&m.updated_by)
    .bind(&m.updated_at)
    .execute(&mut *conn)
    .await?;
    sqlx::query_as::<_, ModelRow>(
        "SELECT name, definition, created_by, created_at, updated_by, updated_at FROM hazel_models WHERE name = ?",
    )
    .bind(&m.name)
    .fetch_one(&mut *conn)
    .await?
    .try_into()
}

pub(crate) async fn delete(conn: &mut SqliteConnection, name: &str) -> Result<()> {
    let r = sqlx::query("DELETE FROM hazel_models WHERE name = ?")
        .bind(name)
        .execute(conn)
        .await?;
    if r.rows_affected() == 0 {
        return Err(StoreError::NotFound);
    }
    Ok(())
}

/// Logs that the content type `name` was created, changed or deleted; returns the event's `seq`.
pub(crate) async fn log(conn: &mut SqliteConnection, name: &str, by: &str, at: &str, public: bool) -> Result<i64> {
    Ok(sqlx::query_scalar(
        "INSERT INTO hazel_events (at, op, collection, entry_id, by, public) VALUES (?, 'model', ?, '', ?, ?) RETURNING seq",
    )
    .bind(at)
    .bind(name)
    .bind(by)
    .bind(public)
    .fetch_one(conn)
    .await?)
}

pub(crate) async fn count(pool: &SqlitePool, collections: &[&str]) -> Result<HashMap<String, EntryCount>> {
    let mut out = HashMap::new();
    for c in collections {
        let (entries, trashed): (i64, i64) = sqlx::query_as(
            "SELECT (SELECT COUNT(DISTINCT entry_id) FROM hazel_entries WHERE collection = ?1), \
                    (SELECT COUNT(DISTINCT entry_id) FROM hazel_trash WHERE collection = ?1)",
        )
        .bind(c)
        .fetch_one(pool)
        .await?;
        out.insert(
            (*c).to_owned(),
            EntryCount {
                entries: entries.unsigned_abs(),
                trashed: trashed.unsigned_abs(),
            },
        );
    }
    Ok(out)
}
