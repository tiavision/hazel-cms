//! Content types stored in SQLite (created through the admin API).

use sqlx::{SqliteConnection, SqlitePool};

use crate::types::StoredModel;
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
        "SELECT name, definition, created_by, created_at, updated_by, updated_at FROM sintera_models ORDER BY name",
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
        "INSERT INTO sintera_models (name, definition, created_by, created_at, updated_by, updated_at) \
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
        "SELECT name, definition, created_by, created_at, updated_by, updated_at FROM sintera_models WHERE name = ?",
    )
    .bind(&m.name)
    .fetch_one(&mut *conn)
    .await?
    .try_into()
}

pub(crate) async fn delete(pool: &SqlitePool, name: &str) -> Result<()> {
    let r = sqlx::query("DELETE FROM sintera_models WHERE name = ?")
        .bind(name)
        .execute(pool)
        .await?;
    if r.rows_affected() == 0 {
        return Err(StoreError::NotFound);
    }
    Ok(())
}
