//! Keeps SQLite from planning a prepared statement again on every run.

use std::ffi::c_int;

use libsqlite3_sys::{SQLITE_DBCONFIG_ENABLE_QPSG, SQLITE_OK, sqlite3_db_config};
use sqlx::SqliteConnection;

/// With partial indexes on a table, SQLite looks at the bound values when it plans a query, and so throws the plan away as
/// soon as others are bound: each run of a cached statement is planned anew, which takes several times as long as the run.
/// The "query planner stability guarantee" turns this off, for a plan that fits any value. Nothing here needs more:
/// the partial indexes only ask for `NULL` or `NOT NULL`, no `LIKE` can use an index, and there are no statistics
/// (`ANALYZE`).
///
/// SQLite has neither a pragma nor an option in the connection string for it. Building SQLite with `SQLITE_ENABLE_QPSG`
/// would do without `unsafe`, but would change the queries of a host app in the same binary, too.
pub(crate) async fn keep_plans(conn: &mut SqliteConnection) -> sqlx::Result<()> {
    let on = qpsg(conn, 1).await?;
    if !on {
        // Slower, but all the same otherwise.
        tracing::debug!("this SQLite plans queries again for every value");
    }
    Ok(())
}

/// Sets the option (1), or only reads it (-1); returns whether it is on.
async fn qpsg(conn: &mut SqliteConnection, set: c_int) -> sqlx::Result<bool> {
    let mut handle = conn.lock_handle().await?;
    let mut on: c_int = 0;
    // SAFETY: the handle is an open connection, which the lock keeps from being used elsewhere meanwhile. This option takes
    // an int and a pointer to an int, which SQLite writes before it returns and does not keep.
    let code = unsafe {
        sqlite3_db_config(
            handle.as_raw_handle().as_ptr(),
            SQLITE_DBCONFIG_ENABLE_QPSG,
            set,
            &raw mut on,
        )
    };
    Ok(code == SQLITE_OK && on == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn every_connection_keeps_its_plans() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::SqliteStore::open(&dir.path().join("t.db")).await.unwrap();
        let (mut a, mut b) = (
            store.pool().acquire().await.unwrap(),
            store.pool().acquire().await.unwrap(),
        );
        assert!(qpsg(&mut a, -1).await.unwrap());
        assert!(qpsg(&mut b, -1).await.unwrap());
    }
}
