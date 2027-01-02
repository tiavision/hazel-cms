//! What people hear about comments. A row per comment and person goes away with the comment; what a person sees of it
//! depends on what they may read at that time.

use serde_json::json;
use sqlx::{SqliteConnection, SqlitePool};

use crate::Result;
use crate::types::{Mention, NewNotification, Notification, NotificationQuery, Notify, NotifyReason, ReadUpTo};

/// Several for one person count once, by the strongest reason.
pub(crate) async fn add(conn: &mut SqliteConnection, comment: &str, notify: &[Notify]) -> Result<()> {
    for n in notify {
        sqlx::query(
            "INSERT INTO hazel_notifications (user_id, comment_id, reason) VALUES (?, ?, ?) \
             ON CONFLICT (user_id, comment_id) DO UPDATE SET reason = iif(excluded.reason = 'mention', 'mention', reason)",
        )
        .bind(&n.user)
        .bind(comment)
        .bind(n.reason)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Takes back the mentions of a comment that it does not have any more.
pub(crate) async fn keep_mentioned(
    conn: &mut SqliteConnection,
    comment: &str,
    mentions: &[Mention],
) -> Result<Vec<String>> {
    let ids: Vec<&str> = mentions.iter().map(|m| m.id.as_str()).collect();
    Ok(sqlx::query_scalar(
        "DELETE FROM hazel_notifications WHERE comment_id = ? AND reason = 'mention' \
         AND user_id NOT IN (SELECT value FROM json_each(?)) RETURNING user_id",
    )
    .bind(comment)
    .bind(json!(ids).to_string())
    .fetch_all(conn)
    .await?)
}

/// Before comments are deleted: takes back what was said about them. `of` is a condition on `hazel_comments`, with one
/// parameter. Who had heard of them.
pub(crate) async fn forget(conn: &mut SqliteConnection, of: &str, id: &str) -> Result<Vec<String>> {
    let mut users: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "DELETE FROM hazel_notifications WHERE comment_id IN (SELECT id FROM hazel_comments WHERE {of}) RETURNING user_id"
    )))
    .bind(id)
    .fetch_all(conn)
    .await?;
    users.sort_unstable();
    users.dedup();
    Ok(users)
}

/// `?1` is the person, `?2` the places they may read: `key`, `title` (a JSON path) and `drafts`.
const MINE: &str = "\
WITH mine AS ( \
  SELECT n.seq, n.comment_id, n.reason, n.read_at, c.thread_id, p.value ->> 'title' AS title_path, \
         p.value ->> 'drafts' AS drafts \
  FROM hazel_notifications n \
  JOIN hazel_comments c ON c.id = n.comment_id \
  JOIN hazel_comments t ON t.id = c.thread_id \
  JOIN json_each(?2) p ON p.value ->> 'key' = t.collection \
  WHERE n.user_id = ?1 AND t.trash_id IS NULL AND (p.value ->> 'drafts' OR (NOT t.on_draft AND EXISTS \
    (SELECT 1 FROM hazel_entries e WHERE e.entry_id = t.entry_id AND e.locale = t.locale AND e.collection = t.collection \
       AND e.published IS NOT NULL)))) ";

pub(crate) async fn list(pool: &SqlitePool, q: &NotificationQuery<'_>) -> Result<(Vec<Notification>, u64)> {
    let places: Vec<_> = q
        .places
        .iter()
        .map(|p| {
            json!({
                "key": p.collection,
                "title": p.title_field.map(|f| format!("$.\"{f}\"")),
                "drafts": u8::from(p.drafts),
            })
        })
        .collect();
    let places = json!(places).to_string();
    // One moment for both.
    let mut tx = pool.begin().await?;
    let unread: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "{MINE} SELECT COUNT(DISTINCT thread_id) FROM mine WHERE read_at IS NULL"
    )))
    .bind(q.user)
    .bind(&places)
    .fetch_one(&mut *tx)
    .await?;
    // What is unread counts, and only when nothing is, all of it.
    let rows: Vec<Notification> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{MINE}, threads AS ( \
           SELECT thread_id, MAX(seq) AS seq, COUNT(*) - COUNT(read_at) AS unread, COUNT(*) AS n, title_path, drafts, \
                  MAX(reason = 'mention') AS mention, MAX(read_at IS NULL AND reason = 'mention') AS new_mention \
           FROM mine GROUP BY thread_id) \
         SELECT s.seq, s.thread_id, c.id AS comment_id, t.collection, t.entry_id, t.locale, t.field, t.on_draft, \
                iif(s.unread > 0, s.unread, s.n) AS count, s.unread = 0 AS read, \
                iif(iif(s.unread > 0, s.new_mention, s.mention), 'mention', iif(n.reason = 'mention', 'reply', n.reason)) AS reason, \
                c.body, c.created_by, c.by_name, c.agent, c.created_at, \
                CASE WHEN s.title_path IS NOT NULL AND json_type(iif(s.drafts, e.data, e.published), s.title_path) = 'text' \
                     THEN json_extract(iif(s.drafts, e.data, e.published), s.title_path) END AS title \
         FROM threads s \
         JOIN hazel_notifications n ON n.seq = s.seq \
         JOIN hazel_comments c ON c.id = n.comment_id \
         JOIN hazel_comments t ON t.id = s.thread_id \
         JOIN hazel_entries e ON e.entry_id = t.entry_id AND e.locale = t.locale AND e.collection = t.collection \
         WHERE (s.unread > 0 OR NOT ?3) AND s.seq < ?4 ORDER BY s.seq DESC LIMIT ?5"
    )))
    .bind(q.user)
    .bind(&places)
    .bind(q.unread)
    .bind(q.before.unwrap_or(i64::MAX))
    .bind(i64::from(q.limit))
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((rows, unread as u64))
}

/// Whether there was something to read.
pub(crate) async fn read(conn: &mut SqliteConnection, user: &str, what: &ReadUpTo, at: &str) -> Result<bool> {
    let query = match what {
        ReadUpTo::Thread(id) => sqlx::query(
            "UPDATE hazel_notifications SET read_at = ? WHERE user_id = ? AND read_at IS NULL \
             AND comment_id IN (SELECT id FROM hazel_comments WHERE thread_id = ?)",
        )
        .bind(at)
        .bind(user)
        .bind(id),
        ReadUpTo::Seq(seq) => {
            sqlx::query("UPDATE hazel_notifications SET read_at = ? WHERE user_id = ? AND read_at IS NULL AND seq <= ?")
                .bind(at)
                .bind(user)
                .bind(seq)
        }
    };
    Ok(query.execute(conn).await?.rows_affected() > 0)
}

pub(crate) async fn after(pool: &SqlitePool, seq: i64, limit: u32) -> Result<Vec<NewNotification>> {
    Ok(sqlx::query_as(
        "SELECT n.seq, n.user_id, n.reason, n.read_at IS NOT NULL AS read, c.id AS comment_id, c.thread_id, \
                c.collection, c.entry_id, c.locale, c.created_at \
         FROM hazel_notifications n JOIN hazel_comments c ON c.id = n.comment_id \
         WHERE n.seq > ? AND c.trash_id IS NULL ORDER BY n.seq LIMIT ?",
    )
    .bind(seq)
    .bind(i64::from(limit))
    .fetch_all(pool)
    .await?)
}

pub(crate) async fn prune(pool: &SqlitePool, read_before: &str) -> Result<u64> {
    let done = sqlx::query("DELETE FROM hazel_notifications WHERE read_at < ?")
        .bind(read_before)
        .execute(pool)
        .await?;
    Ok(done.rows_affected())
}

/// Nobody is told about `user` or anything any more that `user` had heard of.
pub(crate) async fn forget_person(conn: &mut SqliteConnection, user: &str) -> Result<()> {
    sqlx::query("DELETE FROM hazel_notifications WHERE user_id = ?")
        .bind(user)
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "UPDATE hazel_comments SET mentions = (SELECT json_group_array(json(value)) FROM json_each(mentions) \
           WHERE value ->> 'id' <> ?1) \
         WHERE mentions <> '[]' AND EXISTS (SELECT 1 FROM json_each(mentions) WHERE value ->> 'id' = ?1)",
    )
    .bind(user)
    .execute(conn)
    .await?;
    Ok(())
}

impl sqlx::Type<sqlx::Sqlite> for NotifyReason {
    fn type_info() -> sqlx::sqlite::SqliteTypeInfo {
        <str as sqlx::Type<sqlx::Sqlite>>::type_info()
    }
}

impl<'q> sqlx::Encode<'q, sqlx::Sqlite> for NotifyReason {
    fn encode_by_ref(
        &self,
        buf: &mut <sqlx::Sqlite as sqlx::Database>::ArgumentBuffer,
    ) -> std::result::Result<sqlx::encode::IsNull, sqlx::error::BoxDynError> {
        <&'static str as sqlx::Encode<'q, sqlx::Sqlite>>::encode(self.as_str(), buf)
    }
}

impl<'r> sqlx::Decode<'r, sqlx::Sqlite> for NotifyReason {
    fn decode(value: sqlx::sqlite::SqliteValueRef<'r>) -> std::result::Result<Self, sqlx::error::BoxDynError> {
        Ok(match <&str as sqlx::Decode<'r, sqlx::Sqlite>>::decode(value)? {
            "mention" => Self::Mention,
            "reply" => Self::Reply,
            "thread" => Self::Thread,
            other => return Err(format!("unknown reason `{other}`").into()),
        })
    }
}
