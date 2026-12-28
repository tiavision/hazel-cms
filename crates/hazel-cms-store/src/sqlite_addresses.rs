//! Addresses at which entries were published before, so that links to them still lead somewhere.

use hazel_cms_core::Entry;
use sqlx::SqliteConnection;

use crate::Result;

/// Where an entry is published: the path of a tree page, the slug of any other entry.
fn address(e: &Entry) -> Option<&str> {
    if e.path.is_some() {
        e.published_path.as_deref()
    } else {
        e.published_slug.as_deref()
    }
}

/// Remembers where `e` was published, before it moves away or goes offline. The last one at an address keeps it.
pub(crate) async fn remember(conn: &mut SqliteConnection, e: &Entry) -> Result<()> {
    let Some(address) = address(e) else { return Ok(()) };
    sqlx::query(
        "INSERT INTO hazel_old_addresses (collection, locale, address, entry_id) VALUES (?, ?, ?, ?) \
         ON CONFLICT (collection, locale, address) DO UPDATE SET entry_id = excluded.entry_id",
    )
    .bind(&e.collection)
    .bind(&e.locale)
    .bind(address)
    .bind(&e.id)
    .execute(conn)
    .await?;
    Ok(())
}

/// The same for all pages published below `path`, before they follow it.
pub(crate) async fn remember_below(
    conn: &mut SqliteConnection,
    collection: &str,
    locale: &str,
    path: &str,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO hazel_old_addresses (collection, locale, address, entry_id) \
         SELECT collection, locale, published_path, entry_id FROM hazel_entries \
         WHERE collection = ? AND locale = ? AND published_path LIKE ? || '/%' \
         ON CONFLICT (collection, locale, address) DO UPDATE SET entry_id = excluded.entry_id",
    )
    .bind(collection)
    .bind(locale)
    .bind(path)
    .execute(conn)
    .await?;
    Ok(())
}

/// Forgets the addresses of entries that are gone for good.
pub(crate) async fn forget_deleted(conn: &mut SqliteConnection) -> Result<()> {
    sqlx::query(
        "DELETE FROM hazel_old_addresses \
         WHERE NOT EXISTS (SELECT 1 FROM hazel_entries e WHERE e.entry_id = hazel_old_addresses.entry_id) \
         AND entry_id NOT IN (SELECT entry_id FROM hazel_trash)",
    )
    .execute(conn)
    .await?;
    Ok(())
}
