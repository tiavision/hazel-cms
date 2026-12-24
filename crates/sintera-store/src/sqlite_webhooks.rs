//! Webhooks and their delivery log in SQLite.

use sqlx::SqlitePool;

use crate::types::*;
use crate::{Result, StoreError};

const WEBHOOK_COLUMNS: &str =
    "id, name, url, secret, collections, ops, drafts, active, last_seq, created_by, created_at, updated_at";
const DELIVERY_COLUMNS: &str = "id, webhook_id, payload, event_count, status, attempts, next_attempt_at, \
     last_attempt_at, response_status, error, created_at";

#[derive(sqlx::FromRow)]
struct WebhookRow {
    id: String,
    name: String,
    url: String,
    secret: String,
    collections: String,
    ops: String,
    drafts: bool,
    active: bool,
    last_seq: i64,
    created_by: String,
    created_at: String,
    updated_at: String,
}

fn list_of(text: &str) -> Result<Vec<String>> {
    serde_json::from_str(text).map_err(|e| StoreError::Corrupt(e.to_string()))
}

fn json_list(list: &[String]) -> String {
    serde_json::to_string(list).expect("strings serialize")
}

impl TryFrom<WebhookRow> for Webhook {
    type Error = StoreError;
    fn try_from(r: WebhookRow) -> Result<Self> {
        Ok(Webhook {
            collections: list_of(&r.collections)?,
            ops: list_of(&r.ops)?,
            id: r.id,
            name: r.name,
            url: r.url,
            secret: r.secret,
            drafts: r.drafts,
            active: r.active,
            last_seq: r.last_seq,
            created_by: r.created_by,
            created_at: r.created_at,
            updated_at: r.updated_at,
        })
    }
}

#[derive(sqlx::FromRow)]
struct DeliveryRow {
    id: String,
    webhook_id: String,
    payload: String,
    event_count: i64,
    status: String,
    attempts: i64,
    next_attempt_at: Option<String>,
    last_attempt_at: Option<String>,
    response_status: Option<i64>,
    error: Option<String>,
    created_at: String,
}

impl TryFrom<DeliveryRow> for WebhookDelivery {
    type Error = StoreError;
    fn try_from(r: DeliveryRow) -> Result<Self> {
        Ok(WebhookDelivery {
            status: DeliveryStatus::parse(&r.status)
                .ok_or_else(|| StoreError::Corrupt(format!("delivery status `{}`", r.status)))?,
            id: r.id,
            webhook_id: r.webhook_id,
            payload: r.payload,
            event_count: r.event_count,
            attempts: r.attempts,
            next_attempt_at: r.next_attempt_at,
            last_attempt_at: r.last_attempt_at,
            response_status: r.response_status,
            error: r.error,
            created_at: r.created_at,
        })
    }
}

pub(crate) async fn create(pool: &SqlitePool, w: Webhook) -> Result<()> {
    sqlx::query(
        "INSERT INTO sintera_webhooks (id, name, url, secret, collections, ops, drafts, active, last_seq, \
         created_by, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&w.id)
    .bind(&w.name)
    .bind(&w.url)
    .bind(&w.secret)
    .bind(json_list(&w.collections))
    .bind(json_list(&w.ops))
    .bind(w.drafts)
    .bind(w.active)
    .bind(w.last_seq)
    .bind(&w.created_by)
    .bind(&w.created_at)
    .bind(&w.updated_at)
    .execute(pool)
    .await?;
    Ok(())
}

pub(crate) async fn get(pool: &SqlitePool, id: &str) -> Result<Option<Webhook>> {
    let row: Option<WebhookRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {WEBHOOK_COLUMNS} FROM sintera_webhooks WHERE id = ?"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    row.map(Webhook::try_from).transpose()
}

pub(crate) async fn list(pool: &SqlitePool) -> Result<Vec<Webhook>> {
    let rows: Vec<WebhookRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {WEBHOOK_COLUMNS} FROM sintera_webhooks ORDER BY created_at, id"
    )))
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(Webhook::try_from).collect()
}

pub(crate) async fn update(pool: &SqlitePool, w: Webhook) -> Result<Webhook> {
    let done = sqlx::query(
        "UPDATE sintera_webhooks SET name = ?, url = ?, secret = ?, collections = ?, ops = ?, drafts = ?, \
         active = ?, last_seq = MAX(last_seq, ?), updated_at = ? WHERE id = ?",
    )
    .bind(&w.name)
    .bind(&w.url)
    .bind(&w.secret)
    .bind(json_list(&w.collections))
    .bind(json_list(&w.ops))
    .bind(w.drafts)
    .bind(w.active)
    .bind(w.last_seq)
    .bind(&w.updated_at)
    .bind(&w.id)
    .execute(pool)
    .await?;
    if done.rows_affected() == 0 {
        return Err(StoreError::NotFound);
    }
    get(pool, &w.id).await?.ok_or(StoreError::NotFound)
}

pub(crate) async fn delete(pool: &SqlitePool, id: &str) -> Result<()> {
    let done = sqlx::query("DELETE FROM sintera_webhooks WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    if done.rows_affected() == 0 {
        return Err(StoreError::NotFound);
    }
    Ok(())
}

pub(crate) async fn queue(
    pool: &SqlitePool,
    webhook_id: &str,
    last_seq: i64,
    delivery: Option<WebhookDelivery>,
) -> Result<()> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let done = sqlx::query("UPDATE sintera_webhooks SET last_seq = MAX(last_seq, ?) WHERE id = ?")
        .bind(last_seq)
        .bind(webhook_id)
        .execute(&mut *tx)
        .await?;
    if done.rows_affected() == 0 {
        return Err(StoreError::NotFound);
    }
    if let Some(d) = delivery {
        insert_delivery(&mut tx, &d).await?;
    }
    tx.commit().await?;
    Ok(())
}

async fn insert_delivery(conn: &mut sqlx::SqliteConnection, d: &WebhookDelivery) -> Result<()> {
    sqlx::query(
        "INSERT INTO sintera_webhook_deliveries (id, webhook_id, payload, event_count, status, attempts, \
         next_attempt_at, last_attempt_at, response_status, error, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&d.id)
    .bind(&d.webhook_id)
    .bind(&d.payload)
    .bind(d.event_count)
    .bind(d.status.as_str())
    .bind(d.attempts)
    .bind(&d.next_attempt_at)
    .bind(&d.last_attempt_at)
    .bind(d.response_status)
    .bind(&d.error)
    .bind(&d.created_at)
    .execute(conn)
    .await?;
    Ok(())
}

pub(crate) async fn add_delivery(pool: &SqlitePool, d: WebhookDelivery) -> Result<()> {
    let mut conn = pool.acquire().await?;
    insert_delivery(&mut conn, &d).await
}

pub(crate) async fn list_deliveries(
    pool: &SqlitePool,
    webhook_id: &str,
    before: Option<&str>,
    limit: u32,
) -> Result<Vec<WebhookDelivery>> {
    let rows: Vec<DeliveryRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {DELIVERY_COLUMNS} FROM sintera_webhook_deliveries WHERE webhook_id = ? AND id < ? \
         ORDER BY id DESC LIMIT ?"
    )))
    .bind(webhook_id)
    // ULIDs sort by time; "~" sorts after every ULID.
    .bind(before.unwrap_or("~"))
    .bind(i64::from(limit))
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(WebhookDelivery::try_from).collect()
}

pub(crate) async fn get_delivery(pool: &SqlitePool, id: &str) -> Result<Option<WebhookDelivery>> {
    let row: Option<DeliveryRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {DELIVERY_COLUMNS} FROM sintera_webhook_deliveries WHERE id = ?"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    row.map(WebhookDelivery::try_from).transpose()
}

pub(crate) async fn due(pool: &SqlitePool, now: &str, limit: u32) -> Result<Vec<WebhookDelivery>> {
    let rows: Vec<DeliveryRow> = sqlx::query_as(
        "SELECT d.id, d.webhook_id, d.payload, d.event_count, d.status, d.attempts, d.next_attempt_at, \
         d.last_attempt_at, d.response_status, d.error, d.created_at \
         FROM sintera_webhook_deliveries d JOIN sintera_webhooks w ON w.id = d.webhook_id \
         WHERE d.status = 'pending' AND w.active = 1 AND d.next_attempt_at <= ? \
         ORDER BY d.next_attempt_at, d.id LIMIT ?",
    )
    .bind(now)
    .bind(i64::from(limit))
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(WebhookDelivery::try_from).collect()
}

pub(crate) async fn next_due(pool: &SqlitePool) -> Result<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT MIN(d.next_attempt_at) FROM sintera_webhook_deliveries d \
         JOIN sintera_webhooks w ON w.id = d.webhook_id WHERE d.status = 'pending' AND w.active = 1",
    )
    .fetch_one(pool)
    .await?)
}

pub(crate) async fn record_attempt(pool: &SqlitePool, id: &str, a: DeliveryAttempt) -> Result<()> {
    let done = sqlx::query(
        "UPDATE sintera_webhook_deliveries SET attempts = attempts + 1, status = ?, next_attempt_at = ?, \
         last_attempt_at = ?, response_status = ?, error = ? WHERE id = ?",
    )
    .bind(a.status.as_str())
    .bind(&a.next_attempt_at)
    .bind(&a.at)
    .bind(a.response_status)
    .bind(&a.error)
    .bind(id)
    .execute(pool)
    .await?;
    if done.rows_affected() == 0 {
        return Err(StoreError::NotFound);
    }
    Ok(())
}

pub(crate) async fn retry(pool: &SqlitePool, id: &str, at: &str) -> Result<WebhookDelivery> {
    let done = sqlx::query(
        "UPDATE sintera_webhook_deliveries SET status = 'pending', attempts = 0, next_attempt_at = ? WHERE id = ?",
    )
    .bind(at)
    .bind(id)
    .execute(pool)
    .await?;
    if done.rows_affected() == 0 {
        return Err(StoreError::NotFound);
    }
    get_delivery(pool, id).await?.ok_or(StoreError::NotFound)
}

pub(crate) async fn prune(pool: &SqlitePool, before: &str) -> Result<u64> {
    Ok(
        sqlx::query("DELETE FROM sintera_webhook_deliveries WHERE status <> 'pending' AND created_at < ?")
            .bind(before)
            .execute(pool)
            .await?
            .rows_affected(),
    )
}
