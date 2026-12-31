//! The SQLite implementation of the auth part of the store: users, sessions, login states,
//! API keys and the audit log. Plain portable SQL.

use std::str::FromStr;

use hazel_cms_core::Role;
use serde_json::Value;
use sqlx::SqlitePool;

use crate::types::*;
use crate::{Result, StoreError};

const USER_COLUMNS: &str =
    "id, issuer, subject, email, email_verified, name, role, collections, role_from_claim, created_at, last_seen_at";

#[derive(sqlx::FromRow)]
struct UserRow {
    id: String,
    issuer: String,
    subject: String,
    email: Option<String>,
    email_verified: bool,
    name: Option<String>,
    role: Option<String>,
    collections: Option<String>,
    role_from_claim: bool,
    created_at: String,
    last_seen_at: Option<String>,
}

impl TryFrom<UserRow> for User {
    type Error = StoreError;
    fn try_from(r: UserRow) -> Result<User> {
        Ok(User {
            role: r
                .role
                .as_deref()
                .map(Role::from_str)
                .transpose()
                .map_err(StoreError::Corrupt)?,
            collections: r
                .collections
                .as_deref()
                .map(serde_json::from_str::<Vec<String>>)
                .transpose()
                .map_err(|e| StoreError::Corrupt(e.to_string()))?,
            role_from_claim: r.role_from_claim,
            id: r.id,
            issuer: r.issuer,
            subject: r.subject,
            email: r.email,
            email_verified: r.email_verified,
            name: r.name,
            created_at: r.created_at,
            last_seen_at: r.last_seen_at,
        })
    }
}

async fn user_where(pool: &SqlitePool, cond: &str, args: &[&str]) -> Result<Option<User>> {
    let sql = format!("SELECT {USER_COLUMNS} FROM hazel_users WHERE {cond}");
    let mut q = sqlx::query_as::<_, UserRow>(sqlx::AssertSqlSafe(sql));
    for a in args {
        q = q.bind(*a);
    }
    q.fetch_optional(pool).await?.map(User::try_from).transpose()
}

pub async fn upsert_user(
    pool: &SqlitePool,
    issuer: &str,
    subject: &str,
    email: Option<&str>,
    email_verified: bool,
    name: Option<&str>,
    at: &str,
) -> Result<User> {
    let id = hazel_cms_core::entry::new_id();
    sqlx::query(
        "INSERT INTO hazel_users (id, issuer, subject, email, email_verified, name, created_at, last_seen_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT (issuer, subject) DO UPDATE SET \
         email = COALESCE(excluded.email, hazel_users.email), \
         email_verified = CASE WHEN excluded.email IS NULL THEN hazel_users.email_verified ELSE excluded.email_verified END, \
         name = COALESCE(excluded.name, hazel_users.name), last_seen_at = excluded.last_seen_at",
    )
    .bind(&id)
    .bind(issuer)
    .bind(subject)
    .bind(email)
    .bind(email.is_some() && email_verified)
    .bind(name)
    .bind(at)
    .bind(at)
    .execute(pool)
    .await?;
    find_user(pool, issuer, subject).await?.ok_or(StoreError::NotFound)
}

pub async fn get_user(pool: &SqlitePool, id: &str) -> Result<Option<User>> {
    user_where(pool, "id = ?", &[id]).await
}

pub async fn find_user(pool: &SqlitePool, issuer: &str, subject: &str) -> Result<Option<User>> {
    user_where(pool, "issuer = ? AND subject = ?", &[issuer, subject]).await
}

/// The person who last signed in with `email`, if their provider says it is theirs.
pub async fn find_by_email(pool: &SqlitePool, email: &str) -> Result<Option<User>> {
    user_where(
        pool,
        "email_verified = 1 AND lower(email) = lower(?) ORDER BY last_seen_at DESC, id LIMIT 1",
        &[email],
    )
    .await
}

pub async fn list_users(pool: &SqlitePool) -> Result<Vec<User>> {
    let rows: Vec<UserRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {USER_COLUMNS} FROM hazel_users ORDER BY created_at, id"
    )))
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(User::try_from).collect()
}

async fn other_admins(tx: &mut sqlx::SqliteConnection, id: &str) -> Result<i64> {
    Ok(
        sqlx::query_scalar("SELECT COUNT(*) FROM hazel_users WHERE role = 'admin' AND id <> ?")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?,
    )
}

/// Fails when the user does not exist or when `role` would leave the CMS without an admin.
async fn check_role_change(tx: &mut sqlx::SqliteConnection, id: &str, role: Option<Role>) -> Result<()> {
    let current: Option<Option<String>> = sqlx::query_scalar("SELECT role FROM hazel_users WHERE id = ?")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(current) = current else {
        return Err(StoreError::NotFound);
    };
    if current.as_deref() == Some("admin") && role != Some(Role::Admin) && other_admins(tx, id).await? == 0 {
        return Err(StoreError::LastAdmin);
    }
    Ok(())
}

pub async fn set_user_role(
    pool: &SqlitePool,
    id: &str,
    role: Option<Role>,
    collections: Option<Vec<String>>,
) -> Result<User> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    check_role_change(&mut tx, id, role).await?;
    let collections = collections.map(|c| serde_json::to_string(&c).expect("serializes"));
    sqlx::query("UPDATE hazel_users SET role = ?, collections = ?, role_from_claim = 0 WHERE id = ?")
        .bind(role.map(Role::as_str))
        .bind(collections)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    get_user(pool, id).await?.ok_or(StoreError::NotFound)
}

pub async fn set_claim_role(pool: &SqlitePool, id: &str, role: Option<Role>) -> Result<User> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    check_role_change(&mut tx, id, role).await?;
    sqlx::query("UPDATE hazel_users SET role = ?, role_from_claim = ? WHERE id = ?")
        .bind(role.map(Role::as_str))
        .bind(role.is_some())
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    get_user(pool, id).await?.ok_or(StoreError::NotFound)
}

pub async fn delete_user(pool: &SqlitePool, id: &str) -> Result<()> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let current: Option<Option<String>> = sqlx::query_scalar("SELECT role FROM hazel_users WHERE id = ?")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(current) = current else {
        return Err(StoreError::NotFound);
    };
    if current.as_deref() == Some("admin") && other_admins(&mut tx, id).await? == 0 {
        return Err(StoreError::LastAdmin);
    }
    sqlx::query("DELETE FROM hazel_sessions WHERE user_id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    // The keys that act for them are of no use any more, and the list should say so.
    sqlx::query("UPDATE hazel_api_keys SET revoked_at = COALESCE(revoked_at, ?) WHERE user_id = ?")
        .bind(hazel_cms_core::time::now())
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM hazel_users WHERE id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn touch_user(pool: &SqlitePool, id: &str, at: &str) -> Result<()> {
    sqlx::query("UPDATE hazel_users SET last_seen_at = ? WHERE id = ?")
        .bind(at)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct SessionRow {
    token_hash: String,
    user_id: String,
    provider: String,
    id_token: Option<String>,
    created_at: String,
    last_seen_at: String,
    expires_at: String,
}

pub async fn create_session(pool: &SqlitePool, s: NewSession) -> Result<()> {
    sqlx::query(
        "INSERT INTO hazel_sessions (token_hash, user_id, provider, id_token, created_at, last_seen_at, expires_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&s.token_hash)
    .bind(&s.user_id)
    .bind(&s.provider)
    .bind(&s.id_token)
    .bind(&s.at)
    .bind(&s.at)
    .bind(&s.expires_at)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn get_session(pool: &SqlitePool, token_hash: &str) -> Result<Option<Session>> {
    let row: Option<SessionRow> = sqlx::query_as(
        "SELECT token_hash, user_id, provider, id_token, created_at, last_seen_at, expires_at \
         FROM hazel_sessions WHERE token_hash = ?",
    )
    .bind(token_hash)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| Session {
        token_hash: r.token_hash,
        user_id: r.user_id,
        provider: r.provider,
        id_token: r.id_token,
        created_at: r.created_at,
        last_seen_at: r.last_seen_at,
        expires_at: r.expires_at,
    }))
}

pub async fn touch_session(pool: &SqlitePool, token_hash: &str, at: &str) -> Result<()> {
    sqlx::query("UPDATE hazel_sessions SET last_seen_at = ? WHERE token_hash = ?")
        .bind(at)
        .bind(token_hash)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn delete_session(pool: &SqlitePool, token_hash: &str) -> Result<()> {
    sqlx::query("DELETE FROM hazel_sessions WHERE token_hash = ?")
        .bind(token_hash)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn prune_sessions(pool: &SqlitePool, now: &str, idle_before: &str) -> Result<u64> {
    Ok(
        sqlx::query("DELETE FROM hazel_sessions WHERE expires_at < ? OR last_seen_at < ?")
            .bind(now)
            .bind(idle_before)
            .execute(pool)
            .await?
            .rows_affected(),
    )
}

pub async fn put_login_state(pool: &SqlitePool, s: LoginState) -> Result<()> {
    sqlx::query(
        "INSERT INTO hazel_login_states (state, provider, nonce, pkce_verifier, return_to, created_at) \
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&s.state)
    .bind(&s.provider)
    .bind(&s.nonce)
    .bind(&s.pkce_verifier)
    .bind(&s.return_to)
    .bind(&s.created_at)
    .execute(pool)
    .await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct LoginStateRow {
    state: String,
    provider: String,
    nonce: String,
    pkce_verifier: String,
    return_to: Option<String>,
    created_at: String,
}

pub async fn take_login_state(pool: &SqlitePool, state: &str) -> Result<Option<LoginState>> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let row: Option<LoginStateRow> = sqlx::query_as(
        "SELECT state, provider, nonce, pkce_verifier, return_to, created_at FROM hazel_login_states WHERE state = ?",
    )
    .bind(state)
    .fetch_optional(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM hazel_login_states WHERE state = ?")
        .bind(state)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(row.map(|r| LoginState {
        state: r.state,
        provider: r.provider,
        nonce: r.nonce,
        pkce_verifier: r.pkce_verifier,
        return_to: r.return_to,
        created_at: r.created_at,
    }))
}

pub async fn prune_login_states(pool: &SqlitePool, created_before: &str) -> Result<u64> {
    Ok(sqlx::query("DELETE FROM hazel_login_states WHERE created_at < ?")
        .bind(created_before)
        .execute(pool)
        .await?
        .rows_affected())
}

#[derive(sqlx::FromRow)]
struct KeyRow {
    id: String,
    name: String,
    prefix: String,
    secret_hash: String,
    scopes: String,
    user_id: Option<String>,
    created_by: String,
    created_at: String,
    last_used_at: Option<String>,
    revoked_at: Option<String>,
}

impl TryFrom<KeyRow> for ApiKey {
    type Error = StoreError;
    fn try_from(r: KeyRow) -> Result<ApiKey> {
        Ok(ApiKey {
            scopes: serde_json::from_str(&r.scopes).map_err(|e| StoreError::Corrupt(e.to_string()))?,
            id: r.id,
            name: r.name,
            prefix: r.prefix,
            secret_hash: r.secret_hash,
            user_id: r.user_id,
            created_by: r.created_by,
            created_at: r.created_at,
            last_used_at: r.last_used_at,
            revoked_at: r.revoked_at,
        })
    }
}

const KEY_COLUMNS: &str =
    "id, name, prefix, secret_hash, scopes, user_id, created_by, created_at, last_used_at, revoked_at";

pub async fn create_api_key(pool: &SqlitePool, k: ApiKey) -> Result<()> {
    sqlx::query(
        "INSERT INTO hazel_api_keys (id, name, prefix, secret_hash, scopes, user_id, created_by, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&k.id)
    .bind(&k.name)
    .bind(&k.prefix)
    .bind(&k.secret_hash)
    .bind(serde_json::to_string(&k.scopes).expect("serializes"))
    .bind(&k.user_id)
    .bind(&k.created_by)
    .bind(&k.created_at)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn find_api_key(pool: &SqlitePool, prefix: &str) -> Result<Option<ApiKey>> {
    let row: Option<KeyRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {KEY_COLUMNS} FROM hazel_api_keys WHERE prefix = ?"
    )))
    .bind(prefix)
    .fetch_optional(pool)
    .await?;
    row.map(ApiKey::try_from).transpose()
}

pub async fn list_api_keys(pool: &SqlitePool) -> Result<Vec<ApiKey>> {
    let rows: Vec<KeyRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {KEY_COLUMNS} FROM hazel_api_keys ORDER BY created_at, id"
    )))
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(ApiKey::try_from).collect()
}

pub async fn revoke_api_key(pool: &SqlitePool, id: &str, at: &str) -> Result<ApiKey> {
    sqlx::query("UPDATE hazel_api_keys SET revoked_at = COALESCE(revoked_at, ?) WHERE id = ?")
        .bind(at)
        .bind(id)
        .execute(pool)
        .await?;
    let row: Option<KeyRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {KEY_COLUMNS} FROM hazel_api_keys WHERE id = ?"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    row.map(ApiKey::try_from).transpose()?.ok_or(StoreError::NotFound)
}

pub async fn touch_api_key(pool: &SqlitePool, id: &str, at: &str) -> Result<()> {
    sqlx::query("UPDATE hazel_api_keys SET last_used_at = ? WHERE id = ?")
        .bind(at)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn append_audit(pool: &SqlitePool, e: AuditEntry) -> Result<i64> {
    let detail = e.detail.as_ref().map(|d| d.to_string());
    let done = sqlx::query(
        "INSERT INTO hazel_audit (at, actor, action, collection, target_id, detail) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&e.at)
    .bind(&e.actor)
    .bind(&e.action)
    .bind(&e.collection)
    .bind(&e.target_id)
    .bind(detail)
    .execute(pool)
    .await?;
    Ok(done.last_insert_rowid())
}

#[derive(sqlx::FromRow)]
struct AuditRow {
    seq: i64,
    at: String,
    actor: String,
    action: String,
    collection: Option<String>,
    target_id: Option<String>,
    detail: Option<String>,
}

pub async fn list_audit(pool: &SqlitePool, before: Option<i64>, limit: u32) -> Result<Vec<AuditEntry>> {
    let rows: Vec<AuditRow> = sqlx::query_as(
        "SELECT seq, at, actor, action, collection, target_id, detail FROM hazel_audit \
         WHERE seq < ? ORDER BY seq DESC LIMIT ?",
    )
    .bind(before.unwrap_or(i64::MAX))
    .bind(i64::from(limit))
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|r| {
            Ok(AuditEntry {
                detail: r
                    .detail
                    .as_deref()
                    .map(serde_json::from_str::<Value>)
                    .transpose()
                    .map_err(|e| StoreError::Corrupt(e.to_string()))?,
                seq: r.seq,
                at: r.at,
                actor: r.actor,
                action: r.action,
                collection: r.collection,
                target_id: r.target_id,
            })
        })
        .collect()
}
