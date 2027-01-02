//! Spaces, their members, and what is kept in them: entries of models kept in spaces (stored under
//! `<model>~<scope>`) and their files.

use std::str::FromStr;

use hazel_cms_core::SpaceRole;
use sqlx::{SqliteConnection, SqlitePool};

use crate::types::*;
use crate::{Result, StoreError};

/// The rows of `collection` keys that belong to the scope bound as `?1`. The index `hazel_entries_scope` is on exactly
/// this expression.
const IN_SCOPE: &str = "instr(collection, '~') > 0 AND substr(collection, instr(collection, '~') + 1) = ?1";

const SPACE: &str = "s.id, s.scope, s.name, s.created_by, s.created_at, s.updated_at";

/// Spaces where `?1` is the only owner while others are members too.
const HELD: &str = "EXISTS (SELECT 1 FROM hazel_space_members m WHERE m.space_id = s.id AND m.user_id = ?1 AND m.role = 'owner') \
     AND NOT EXISTS (SELECT 1 FROM hazel_space_members m WHERE m.space_id = s.id AND m.user_id <> ?1 AND m.role = 'owner') \
     AND EXISTS (SELECT 1 FROM hazel_space_members m WHERE m.space_id = s.id AND m.user_id <> ?1)";

/// Shared spaces that nobody but `?1` is in.
const ALONE: &str = "EXISTS (SELECT 1 FROM hazel_space_members m WHERE m.space_id = s.id AND m.user_id = ?1) \
     AND NOT EXISTS (SELECT 1 FROM hazel_space_members m WHERE m.space_id = s.id AND m.user_id <> ?1)";

#[derive(sqlx::FromRow)]
struct MemberRow {
    user_id: String,
    role: String,
    name: Option<String>,
    added_by: String,
    added_at: String,
}

fn role(s: &str) -> Result<SpaceRole> {
    SpaceRole::from_str(s).map_err(StoreError::Corrupt)
}

impl TryFrom<MemberRow> for SpaceMember {
    type Error = StoreError;
    fn try_from(r: MemberRow) -> Result<Self> {
        Ok(Self {
            role: role(&r.role)?,
            user_id: r.user_id,
            name: r.name,
            added_by: r.added_by,
            added_at: r.added_at,
        })
    }
}

async fn space_where(pool: &SqlitePool, cond: &'static str, arg: &str) -> Result<Option<Space>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {SPACE} FROM hazel_spaces s WHERE {cond}"
    )))
    .bind(arg)
    .fetch_optional(pool)
    .await?)
}

pub(crate) async fn get(pool: &SqlitePool, id: &str) -> Result<Option<Space>> {
    space_where(pool, "s.id = ?", id).await
}

pub(crate) async fn by_scope(pool: &SqlitePool, scope: &str) -> Result<Option<Space>> {
    space_where(pool, "s.scope = ?", scope).await
}

/// Fails when there is no space with this scope to put something of `by` in: a shared one may have been
/// deleted since the caller looked. The personal space of `by` needs no row.
pub(crate) async fn check_exists(tx: &mut SqliteConnection, scope: &str, by: &str) -> Result<()> {
    if scope == by {
        return Ok(());
    }
    let exists: i64 = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM hazel_spaces WHERE scope = ?)")
        .bind(scope)
        .fetch_one(&mut *tx)
        .await?;
    if exists == 0 {
        return Err(StoreError::NotFound);
    }
    Ok(())
}

/// Adds a member unless they are one already; returns whether it did.
async fn insert_member(tx: &mut SqliteConnection, id: &str, m: &SpaceMember) -> Result<bool> {
    let done = sqlx::query(
        "INSERT INTO hazel_space_members (space_id, user_id, role, name, added_by, added_at) \
         VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT (space_id, user_id) DO NOTHING",
    )
    .bind(id)
    .bind(&m.user_id)
    .bind(m.role.as_str())
    .bind(&m.name)
    .bind(&m.added_by)
    .bind(&m.added_at)
    .execute(&mut *tx)
    .await?;
    Ok(done.rows_affected() > 0)
}

pub(crate) async fn create(pool: &SqlitePool, s: &Space, owner: &SpaceMember) -> Result<()> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    sqlx::query(
        "INSERT INTO hazel_spaces (id, scope, name, created_by, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&s.id)
    .bind(&s.scope)
    .bind(&s.name)
    .bind(&s.created_by)
    .bind(&s.created_at)
    .bind(&s.updated_at)
    .execute(&mut *tx)
    .await?;
    insert_member(&mut tx, &s.id, owner).await?;
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn list(pool: &SqlitePool, user: &str) -> Result<Vec<(Space, SpaceRole)>> {
    #[derive(sqlx::FromRow)]
    struct Row {
        #[sqlx(flatten)]
        space: Space,
        role: String,
    }
    let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {SPACE}, m.role FROM hazel_spaces s JOIN hazel_space_members m ON m.space_id = s.id \
         WHERE m.user_id = ? ORDER BY lower(s.name), s.id"
    )))
    .bind(user)
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(|r| Ok((r.space, role(&r.role)?))).collect()
}

pub(crate) async fn shared(pool: &SqlitePool) -> Result<Vec<SpaceOverview>> {
    let spaces: Vec<Space> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {SPACE} FROM hazel_spaces s ORDER BY lower(s.name), s.id"
    )))
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(spaces.len());
    for space in spaces {
        let members = members(pool, &space.id).await?;
        let (entries, media) = count(pool, &space.scope).await?;
        out.push(SpaceOverview {
            members: members.len() as u64,
            owners: members.into_iter().filter(|m| m.role == SpaceRole::Owner).collect(),
            entries,
            media,
            space,
        });
    }
    Ok(out)
}

pub(crate) async fn rename(pool: &SqlitePool, id: &str, name: &str, at: &str) -> Result<Space> {
    sqlx::query("UPDATE hazel_spaces SET name = ?, updated_at = ? WHERE id = ?")
        .bind(name)
        .bind(at)
        .bind(id)
        .execute(pool)
        .await?;
    get(pool, id).await?.ok_or(StoreError::NotFound)
}

pub(crate) async fn members(pool: &SqlitePool, id: &str) -> Result<Vec<SpaceMember>> {
    let rows: Vec<MemberRow> = sqlx::query_as(
        "SELECT user_id, role, name, added_by, added_at FROM hazel_space_members WHERE space_id = ? \
         ORDER BY added_at, user_id",
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(SpaceMember::try_from).collect()
}

pub(crate) async fn member(pool: &SqlitePool, id: &str, user: &str) -> Result<Option<SpaceMember>> {
    let row: Option<MemberRow> = sqlx::query_as(
        "SELECT user_id, role, name, added_by, added_at FROM hazel_space_members WHERE space_id = ? AND user_id = ?",
    )
    .bind(id)
    .bind(user)
    .fetch_optional(pool)
    .await?;
    row.map(SpaceMember::try_from).transpose()
}

pub(crate) async fn add_member(pool: &SqlitePool, id: &str, m: &SpaceMember) -> Result<()> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM hazel_spaces WHERE id = ?")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    if exists == 0 {
        return Err(StoreError::NotFound);
    }
    if !insert_member(&mut tx, id, m).await? {
        return Err(StoreError::Duplicate("member"));
    }
    tx.commit().await?;
    Ok(())
}

/// Fails when `user` is not a member, or is the last owner (who has to stay one).
async fn check_leaves_owner(tx: &mut SqliteConnection, id: &str, user: &str) -> Result<()> {
    let current: Option<String> =
        sqlx::query_scalar("SELECT role FROM hazel_space_members WHERE space_id = ? AND user_id = ?")
            .bind(id)
            .bind(user)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(current) = current else {
        return Err(StoreError::NotFound);
    };
    let others: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM hazel_space_members WHERE space_id = ? AND user_id <> ? AND role = 'owner'",
    )
    .bind(id)
    .bind(user)
    .fetch_one(&mut *tx)
    .await?;
    if role(&current)? == SpaceRole::Owner && others == 0 {
        return Err(StoreError::LastOwner);
    }
    Ok(())
}

pub(crate) async fn set_role(pool: &SqlitePool, id: &str, user: &str, role: SpaceRole) -> Result<SpaceMember> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    match check_leaves_owner(&mut tx, id, user).await {
        Err(StoreError::LastOwner) if role == SpaceRole::Owner => {}
        other => other?,
    }
    sqlx::query("UPDATE hazel_space_members SET role = ? WHERE space_id = ? AND user_id = ?")
        .bind(role.as_str())
        .bind(id)
        .bind(user)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    member(pool, id, user).await?.ok_or(StoreError::NotFound)
}

pub(crate) async fn remove_member(pool: &SqlitePool, id: &str, user: &str) -> Result<()> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    check_leaves_owner(&mut tx, id, user).await?;
    sqlx::query("DELETE FROM hazel_space_members WHERE space_id = ? AND user_id = ?")
        .bind(id)
        .bind(user)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn set_member_name(pool: &SqlitePool, user: &str, name: &str) -> Result<()> {
    sqlx::query("UPDATE hazel_space_members SET name = ? WHERE user_id = ? AND name IS NOT ?")
        .bind(name)
        .bind(user)
        .bind(name)
        .execute(pool)
        .await?;
    Ok(())
}

pub(crate) async fn count(pool: &SqlitePool, scope: &str) -> Result<(u64, u64)> {
    let entries: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT COUNT(DISTINCT entry_id) FROM hazel_entries WHERE {IN_SCOPE}"
    )))
    .bind(scope)
    .fetch_one(pool)
    .await?;
    let media: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM hazel_media WHERE space = ?")
        .bind(scope)
        .fetch_one(pool)
        .await?;
    Ok((entries as u64, media as u64))
}

/// Deletes the content of `scopes` and the spaces themselves.
async fn delete_scopes(tx: &mut SqliteConnection, scopes: &[String]) -> Result<SpaceData> {
    let mut gone = SpaceData::default();
    let mut hashes: Vec<String> = Vec::new();
    for scope in scopes {
        let entries: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT COUNT(DISTINCT entry_id) FROM hazel_entries WHERE {IN_SCOPE}"
        )))
        .bind(scope)
        .fetch_one(&mut *tx)
        .await?;
        gone.entries += entries as u64;
        // The event log keeps its rows (`seq` must not go backwards), without the pages' paths and titles.
        for sql in [
            format!("DELETE FROM hazel_search WHERE rowid IN (SELECT id FROM hazel_search_docs WHERE {IN_SCOPE})"),
            format!("DELETE FROM hazel_search_docs WHERE {IN_SCOPE}"),
            format!(
                "UPDATE hazel_events SET path = NULL, old_path = NULL, affected = NULL, title = NULL WHERE {IN_SCOPE}"
            ),
            // Named here too: a host's connection may not enforce foreign keys.
            format!("DELETE FROM hazel_revisions WHERE entry_id IN (SELECT id FROM hazel_entries WHERE {IN_SCOPE})"),
            format!("DELETE FROM hazel_links WHERE source_id IN (SELECT id FROM hazel_entries WHERE {IN_SCOPE})"),
            format!("DELETE FROM hazel_entries WHERE {IN_SCOPE}"),
            format!(
                "DELETE FROM hazel_trash_revisions WHERE trash_id IN (SELECT id FROM hazel_trash WHERE {IN_SCOPE})"
            ),
            format!("DELETE FROM hazel_trash WHERE {IN_SCOPE}"),
            format!("DELETE FROM hazel_comments WHERE {IN_SCOPE}"),
            format!("DELETE FROM hazel_old_addresses WHERE {IN_SCOPE}"),
            "DELETE FROM hazel_space_members WHERE space_id IN (SELECT id FROM hazel_spaces WHERE scope = ?1)".into(),
            "DELETE FROM hazel_spaces WHERE scope = ?1".into(),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(scope)
                .execute(&mut *tx)
                .await?;
        }
        let files: Vec<String> = sqlx::query_scalar("DELETE FROM hazel_media WHERE space = ? RETURNING hash")
            .bind(scope)
            .fetch_all(&mut *tx)
            .await?;
        gone.media += files.len() as u64;
        hashes.extend(files);
    }
    hashes.sort();
    hashes.dedup();
    for hash in hashes {
        let used: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM hazel_media WHERE hash = ?")
            .bind(&hash)
            .fetch_one(&mut *tx)
            .await?;
        if used == 0 {
            gone.unused_hashes.push(hash);
        }
    }
    Ok(gone)
}

pub(crate) async fn delete_scope(pool: &SqlitePool, scope: &str) -> Result<SpaceData> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let gone = delete_scopes(&mut tx, &[scope.to_owned()]).await?;
    tx.commit().await?;
    Ok(gone)
}

async fn spaces_of(tx: &mut SqliteConnection, cond: &str, user: &str) -> Result<Vec<Space>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {SPACE} FROM hazel_spaces s WHERE {cond} ORDER BY lower(s.name), s.id"
    )))
    .bind(user)
    .fetch_all(&mut *tx)
    .await?)
}

pub(crate) async fn held_by(pool: &SqlitePool, user: &str) -> Result<PersonSpaces> {
    let mut tx = pool.begin().await?;
    let blocking = spaces_of(&mut tx, HELD, user).await?;
    let mut scopes: Vec<String> = spaces_of(&mut tx, ALONE, user)
        .await?
        .into_iter()
        .map(|s| s.scope)
        .collect();
    tx.commit().await?;
    scopes.push(user.to_owned());
    let mut out = PersonSpaces {
        blocking,
        ..Default::default()
    };
    for s in &scopes {
        let (entries, media) = count(pool, s).await?;
        out.entries += entries;
        out.media += media;
    }
    Ok(out)
}

pub(crate) async fn delete_person(pool: &SqlitePool, user: &str) -> Result<SpaceData> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    if !spaces_of(&mut tx, HELD, user).await?.is_empty() {
        return Err(StoreError::LastOwner);
    }
    let mut scopes: Vec<String> = spaces_of(&mut tx, ALONE, user)
        .await?
        .into_iter()
        .map(|s| s.scope)
        .collect();
    // Their personal space.
    scopes.push(user.to_owned());
    let gone = delete_scopes(&mut tx, &scopes).await?;
    crate::sqlite_comments::forget_person(&mut tx, user).await?;
    sqlx::query("DELETE FROM hazel_space_members WHERE user_id = ?")
        .bind(user)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(gone)
}
