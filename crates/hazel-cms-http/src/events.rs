//! Server-sent event streams of content changes: `GET /api/v1/events` (published content) and
//! `GET /admin/api/events` (drafts too).
//!
//! A stream does not keep a buffer of its own. It reads the event log in the database, then
//! waits for the store to report a newer commit, then reads again from where it stopped. So a
//! reconnect with `Last-Event-ID` replays exactly the rows after that id and continues live,
//! with no gap and no duplicate at the switch, and a slow client only slows its own reads.
//! The newest rows are read once for all streams ([`Recent`]).

use std::collections::{HashMap, HashSet, VecDeque};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{RawQuery, State};
use axum::http::HeaderMap;
use axum::response::IntoResponse;
use axum::response::sse::{Event, Sse};
use hazel_cms_core::Model;
use hazel_cms_store::{ContentEvent, Store, StoreError};
use serde::Serialize;
use serde_json::json;
use tokio::sync::{broadcast, watch};
use tokio_util::sync::CancellationToken;
use utoipa::ToSchema;

use crate::auth::{Access, Action, PublicAccess, Via};
use crate::comments::{CommentChange, CommentEventBody};
use crate::error::ApiError;
use crate::state::AppState;

/// How often an idle stream sends a `heartbeat` event.
pub const HEARTBEAT: Duration = Duration::from_secs(25);
/// Rows read from the log at a time.
const BATCH: u32 = 500;
/// How long an admin stream lasts. The client then reconnects and resumes, which checks its
/// access again: a sign-out or a lost role ends the stream at the latest then.
const ADMIN_STREAM: Duration = Duration::from_secs(5 * 60);
/// The reconnect delay a stream suggests when it ends.
const RETRY_ON_SHUTDOWN: Duration = Duration::from_secs(2);

/// How many of the latest events are kept in memory.
const KEPT: usize = 500;

/// The latest events of the log. Every open stream and every text that people edit wants each new one: they are read
/// from the database once, not once for each of them.
#[derive(Default)]
pub(crate) struct Recent(tokio::sync::Mutex<Option<Kept>>);

struct Kept {
    /// `events` are all those after `from` up to `to`.
    from: i64,
    to: i64,
    events: VecDeque<Arc<ContentEvent>>,
}

impl Kept {
    fn at(seq: i64) -> Kept {
        Kept {
            from: seq,
            to: seq,
            events: VecDeque::new(),
        }
    }
}

impl Recent {
    /// The first events after `seq`, at most [`BATCH`]. `committed` is the newest one the store has told of; with
    /// `look`, the log is read even if that is known already (another process may have written).
    pub async fn after(
        &self,
        store: &dyn Store,
        seq: i64,
        committed: i64,
        look: bool,
    ) -> Result<Vec<Arc<ContentEvent>>, StoreError> {
        let mut held = self.0.lock().await;
        let kept = match &mut *held {
            Some(k) => k,
            none => none.insert(Kept::at(store.event_bounds().await?.map_or(0, |(_, max)| max))),
        };
        if committed > kept.to + KEPT as i64 {
            // Nobody listened for a while.
            *kept = Kept::at(committed - KEPT as i64);
        }
        while look || kept.to < committed {
            let more = store.events_after(kept.to, BATCH).await?;
            let full = more.len() == BATCH as usize;
            if let Some(last) = more.last() {
                kept.to = last.seq;
            }
            kept.events.extend(more.into_iter().map(Arc::new));
            while kept.events.len() > KEPT {
                kept.from = kept.events.pop_front().map_or(kept.from, |e| e.seq);
            }
            if !full {
                break;
            }
        }
        if seq < kept.from {
            drop(held);
            let older = store.events_after(seq, BATCH).await?;
            return Ok(older.into_iter().map(Arc::new).collect());
        }
        let first = kept.events.partition_point(|e| e.seq <= seq);
        Ok(kept.events.range(first..).cloned().collect())
    }
}

/// One `content` event of a stream. Events carry no content: fetch the entry to see it.
#[derive(Debug, Serialize, ToSchema)]
pub struct ContentEventBody {
    /// Increases with every change. Also the SSE `id`, so a reconnect resumes after it.
    pub seq: i64,
    pub at: String,
    /// `create`, `update`, `move` (a tree page's path changed), `publish`, `unpublish` or
    /// `delete`. The public stream sends only `publish`, `unpublish` and `delete`.
    #[schema(pattern = "^(create|update|move|publish|unpublish|delete)$")]
    pub op: String,
    pub collection: String,
    /// The entry's id.
    pub id: String,
    /// The draft's revision after the change; for `publish`, the revision now published.
    pub rev: Option<i64>,
    /// Trees: the page's path after the change. In the public stream, its public path.
    pub path: Option<String>,
    /// Trees: the path before the change, when the change moved the page.
    pub old_path: Option<String>,
    /// Who made the change (admin stream only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// Ids of other entries whose rendered output this change alters: pages below a moved page,
    /// and entries linking to the page or to those below it. `"all"` when there are more than
    /// 500. Null when there are none.
    #[schema(schema_with = affected_schema)]
    pub affected: Option<hazel_cms_store::Affected>,
    /// Trees with page types: the page's type (for `publish`, `unpublish` and `delete`, its
    /// published type). Left out otherwise.
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub page_type: Option<String>,
    /// Localized models: the language of the changed version. Left out otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
}

/// `affected`: a list of ids, `"all"`, or null.
pub(crate) fn affected_schema() -> utoipa::openapi::schema::Schema {
    serde_json::from_value(json!({
        "oneOf": [
            { "type": "array", "items": { "type": "string" } },
            { "type": "string", "const": "all" },
            { "type": "null" },
        ],
    }))
    .expect("a valid schema")
}

impl ContentEventBody {
    fn new(e: &ContentEvent, collection: &str, admin: bool) -> Self {
        Self {
            seq: e.seq,
            at: e.at.clone(),
            op: e.op.clone(),
            collection: collection.to_owned(),
            id: e.entry_id.clone(),
            rev: e.rev,
            path: e.path.clone(),
            old_path: e.old_path.clone(),
            by: admin.then(|| e.by.clone()),
            affected: e.affected.clone(),
            page_type: e.page_type.clone(),
            locale: e.locale.clone(),
        }
    }
}

/// Changes to published content, as server-sent events.
///
/// Each change is an event named `content` whose `id` is its `seq` and whose data is a
/// `ContentEvent`. An idle stream sends a `heartbeat` event every 25 seconds. On reconnect,
/// `Last-Event-ID` (or `?after=`) replays every change after that id, then the stream continues
/// live. When that id is older than the kept log (or unknown), the stream starts with a `reset`
/// event: reload what you show, then carry on.
#[utoipa::path(
    get,
    path = "/api/v1/events",
    operation_id = "streamPublicEvents",
    tags = ["Events"],
    params(
        ("collections" = Option<String>, Query, description = "Comma-separated collection names. Default: every public collection."),
        ("after" = Option<String>, Query, description = "Resume after this `seq`, like `Last-Event-ID`.", pattern = "^[0-9]{1,18}$"),
        ("Last-Event-ID" = Option<String>, Header, description = "Resume after this `seq`; browsers send it when they reconnect."),
    ),
    responses(
        (status = 200, description = "A stream of `content`, `heartbeat` and `reset` events", content_type = "text/event-stream", body = ContentEventBody),
        (status = 400, description = "Bad query", body = crate::error::ErrorBody),
        (status = 404, description = "No such public collection", body = crate::error::ErrorBody),
    )
)]
pub async fn public_events(
    State(state): State<AppState>,
    _access: PublicAccess,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let q = EventsQuery::parse(query.as_deref(), &headers)?;
    let allowed: HashSet<String> = match q.collections {
        Some(names) => names
            .into_iter()
            .map(|n| match state.models().get(&n) {
                Some(m) if m.public => Ok(n),
                _ => Err(ApiError::not_found(format!("no public collection `{n}`"))),
            })
            .collect::<Result<_, _>>()?,
        None => state
            .models()
            .iter()
            .filter(|m| m.public)
            .map(|m| m.name.clone())
            .collect(),
    };
    let allowed = allowed.into_iter().map(|n| (n.clone(), n)).collect();
    stream(&state, allowed, false, false, None, q.after).await
}

/// Changes to content, drafts included, as server-sent events.
///
/// Like `/api/v1/events`, but also sends draft saves (`create`, `update`, `move`) and who made
/// each change, for the collections the caller may read. Comments come as events named `comment` whose data is a
/// `CommentEvent` and which have no id: they are not kept, so read the comments you show again after a reconnect. An event named `notifications` says the same of the
/// caller's own notifications. When a content type was created, changed
/// or deleted, it sends an event named `models` (`{"seq", "at"}`) and ends: read
/// `/admin/api/models` again, and reconnect.
#[utoipa::path(
    get,
    path = "/admin/api/events",
    operation_id = "streamEvents",
    tags = ["Events"],
    params(
        ("collections" = Option<String>, Query, description = "Comma-separated collection or singleton names. Default: all the caller may read."),
        ("space" = Option<String>, Query, description = "Changes in this space only. Without it: the shared collections and the caller's personal space."),
        ("after" = Option<String>, Query, description = "Resume after this `seq`, like `Last-Event-ID`.", pattern = "^[0-9]{1,18}$"),
        ("Last-Event-ID" = Option<String>, Header, description = "Resume after this `seq`; browsers send it when they reconnect."),
    ),
    responses(
        (status = 200, description = "A stream of `content`, `comment`, `notifications`, `models`, `heartbeat` and `reset` events", content_type = "text/event-stream", body = ContentEventBody),
        (status = 400, description = "Bad query", body = crate::error::ErrorBody),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "A named collection is not readable for the caller", body = crate::error::ErrorBody),
        (status = 404, description = "No such collection", body = crate::error::ErrorBody),
    )
)]
pub async fn admin_events(
    State(state): State<AppState>,
    access: Access,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let q = EventsQuery::parse(query.as_deref(), &headers)?;
    let wanted = wanted_models(&state, &access, q.collections)?;
    let allowed: HashMap<String, String> = wanted.iter().map(|m| (m.key().to_owned(), m.name.clone())).collect();
    if allowed.is_empty() {
        access.require(Action::ReadModels)?;
    }
    let person = (access.via != Via::ApiKey).then(|| access.id.clone());
    stream(&state, allowed, true, access.sees_drafts(), person, q.after).await
}

/// The names in a `collections=a,b` parameter.
pub(crate) fn collection_names(v: &str) -> impl Iterator<Item = String> + '_ {
    v.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

/// The models `names` asks for (all readable ones without it), as `access` sees them: a name
/// the caller may not read is an error, never left out silently.
pub(crate) fn wanted_models(
    state: &AppState,
    access: &Access,
    names: Option<Vec<String>>,
) -> Result<Vec<Arc<Model>>, ApiError> {
    let readable = state.readable_models(access);
    let Some(names) = names else {
        return Ok(readable);
    };
    let mut wanted: Vec<Arc<Model>> = Vec::new();
    for n in names {
        if state.models().get(&n).is_none() {
            return Err(ApiError::not_found(format!("no collection `{n}`")));
        }
        access.require(Action::Read { collection: &n })?;
        let m = readable.iter().find(|m| m.name == n).ok_or_else(|| {
            if access.space.is_some() {
                return ApiError::not_found(format!("this space has no collection `{n}`"));
            }
            ApiError::forbidden(
                "personal",
                format!("`{n}` is kept in people's spaces: only a signed-in person has entries there"),
            )
        })?;
        if !wanted.iter().any(|w| w.name == n) {
            wanted.push(m.clone());
        }
    }
    Ok(wanted)
}

struct EventsQuery {
    collections: Option<Vec<String>>,
    after: Option<i64>,
}

impl EventsQuery {
    fn parse(query: Option<&str>, headers: &HeaderMap) -> Result<Self, ApiError> {
        let pairs: Vec<(String, String)> = serde_urlencoded::from_str(query.unwrap_or(""))
            .map_err(|_| ApiError::bad_request("malformed query string"))?;
        let mut collections: Option<Vec<String>> = None;
        let mut after = None;
        for (k, v) in pairs {
            match k.as_str() {
                "collections" => collections.get_or_insert_default().extend(collection_names(&v)),
                "after" => after = Some(parse_seq(&v, "after")?),
                _ => return Err(ApiError::bad_request(format!("unknown query parameter `{k}`"))),
            }
        }
        if let Some(v) = headers.get("last-event-id") {
            let v = v
                .to_str()
                .map_err(|_| ApiError::bad_request("Last-Event-ID is not valid"))?;
            if !v.trim().is_empty() {
                after = Some(parse_seq(v.trim(), "Last-Event-ID")?);
            }
        }
        Ok(Self { collections, after })
    }
}

fn parse_seq(v: &str, what: &str) -> Result<i64, ApiError> {
    v.parse::<i64>()
        .ok()
        .filter(|n| *n >= 0 && v.len() <= 18)
        .ok_or_else(|| ApiError::bad_request(format!("{what} must be an event id")))
}

async fn stream(
    state: &AppState,
    allowed: HashMap<String, String>,
    admin: bool,
    drafts: bool,
    person: Option<String>,
    after: Option<i64>,
) -> Result<impl IntoResponse + use<>, ApiError> {
    let store = state.store().clone();
    // Subscribe before reading the log, so a commit between the two is not missed.
    let changes = store.changes();
    let bounds = store.event_bounds().await?;
    let mut queue = VecDeque::new();
    let latest = bounds.map_or(0, |(_, max)| max);
    let cursor = match after {
        None => latest,
        Some(n) => {
            let gone = match bounds {
                None => n > 0,
                Some((min, max)) => n > max || n + 1 < min,
            };
            if gone {
                queue.push_back(
                    Event::default()
                        .event("reset")
                        .id(latest.to_string())
                        .data(json!({ "seq": latest }).to_string()),
                );
                latest
            } else {
                n
            }
        }
    };
    let mut heartbeat = tokio::time::interval_at(tokio::time::Instant::now() + HEARTBEAT, HEARTBEAT);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let feed = Feed {
        store,
        recent: state.recent_events().clone(),
        look: true,
        allowed,
        admin,
        drafts,
        comments: admin.then(|| state.comment_changes()),
        notified: person.map(|id| (id, state.notified_people())),
        cursor,
        changes,
        queue,
        heartbeat,
        closing: state.closing().clone(),
        ends: admin.then(|| tokio::time::Instant::now() + ADMIN_STREAM),
        done: false,
    };
    let events = futures_util::stream::unfold(feed, |mut f| async move {
        f.next().await.map(|e| (Ok::<_, Infallible>(e), f))
    });
    Ok(([("x-accel-buffering", "no")], Sse::new(events)))
}

struct Feed {
    store: Arc<dyn Store>,
    recent: Arc<Recent>,
    /// Whether to look into the log even if nothing was reported.
    look: bool,
    /// The collections to send, by the key they are stored under, with their names.
    allowed: HashMap<String, String>,
    admin: bool,
    /// Also what happens to drafts, not only what those notice who read the published copies.
    drafts: bool,
    comments: Option<broadcast::Receiver<CommentChange>>,
    /// The caller, and whose notifications changed.
    notified: Option<(String, broadcast::Receiver<String>)>,
    cursor: i64,
    changes: watch::Receiver<i64>,
    queue: VecDeque<Event>,
    heartbeat: tokio::time::Interval,
    closing: CancellationToken,
    ends: Option<tokio::time::Instant>,
    done: bool,
}

impl Feed {
    async fn next(&mut self) -> Option<Event> {
        loop {
            if let Some(e) = self.queue.pop_front() {
                return Some(e);
            }
            if self.done {
                return None;
            }
            if self.ends.is_some_and(|t| tokio::time::Instant::now() >= t) {
                self.close();
                continue;
            }
            // Mark the newest commit as seen before reading: a later commit wakes us below.
            let committed = *self.changes.borrow_and_update();
            let look = std::mem::take(&mut self.look);
            let recent = self.recent.after(self.store.as_ref(), self.cursor, committed, look);
            match recent.await {
                Ok(batch) => {
                    let full = batch.len() == BATCH as usize;
                    for e in &batch {
                        self.cursor = e.seq;
                        if self.admin && e.op == MODEL {
                            self.queue.push_back(models_event(e));
                            // What the caller may see follows the models: it is worked out again when the client is
                            // back, which goes on after this event.
                            self.close();
                            break;
                        }
                        if let Some(name) = self.wanted(e) {
                            let event = content_event(e, name, self.admin);
                            self.queue.push_back(event);
                        }
                    }
                    if full || !self.queue.is_empty() {
                        continue;
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "event stream could not read the log");
                    self.close();
                    continue;
                }
            }
            tokio::select! {
                biased;
                _ = self.closing.cancelled() => self.close(),
                changed = self.changes.changed() => {
                    if changed.is_err() {
                        self.close();
                    }
                }
                comment = next_comment(&mut self.comments) => match comment {
                    Ok(c) => {
                        let name = self.allowed.get(&c.place.collection).filter(|_| self.drafts || !c.on_draft);
                        if let Some(name) = name {
                            let data = CommentEventBody::of(&c, name).to_string();
                            self.queue.push_back(Event::default().event("comment").data(data));
                        }
                    }
                    // Some were missed: whoever comes back reads the comments again.
                    Err(_) => self.close(),
                },
                user = next_notified(&mut self.notified) => match user {
                    Ok(()) => self.queue.push_back(Event::default().event("notifications").data("{}")),
                    Err(_) => self.close(),
                },
                // Also reads the log again: picks up changes another process wrote.
                _ = self.heartbeat.tick() => {
                    self.look = true;
                    self.queue.push_back(Event::default().event("heartbeat").data("1"));
                }
            }
        }
    }

    /// The collection's name, if the stream sends this event.
    fn wanted(&self, e: &ContentEvent) -> Option<&str> {
        self.allowed
            .get(&e.collection)
            .filter(|_| e.op != MODEL && (self.drafts || e.public))
            .map(String::as_str)
    }

    /// Ends the stream, asking the client to reconnect soon (it resumes from its last id).
    fn close(&mut self) {
        self.queue
            .push_back(Event::default().retry(RETRY_ON_SHUTDOWN).comment("closing"));
        self.done = true;
    }
}

/// Waits for ever on a stream that says nothing about comments.
async fn next_comment(
    comments: &mut Option<broadcast::Receiver<CommentChange>>,
) -> Result<CommentChange, broadcast::error::RecvError> {
    match comments {
        Some(c) => c.recv().await,
        None => std::future::pending().await,
    }
}

/// Waits until the notifications of the caller change.
async fn next_notified(
    notified: &mut Option<(String, broadcast::Receiver<String>)>,
) -> Result<(), broadcast::error::RecvError> {
    let Some((me, changes)) = notified else {
        return std::future::pending().await;
    };
    while changes.recv().await? != *me {}
    Ok(())
}

/// The op in the log of a change to a content type.
const MODEL: &str = "model";

/// Names no content type, as the caller may not be allowed to see it.
fn models_event(e: &ContentEvent) -> Event {
    Event::default()
        .event("models")
        .id(e.seq.to_string())
        .data(json!({ "seq": e.seq, "at": e.at }).to_string())
}

fn content_event(e: &ContentEvent, collection: &str, admin: bool) -> Event {
    let body = ContentEventBody::new(e, collection, admin);
    Event::default()
        .event("content")
        .id(e.seq.to_string())
        .data(serde_json::to_string(&body).expect("event serializes"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_admin_stream_ends_so_that_access_is_checked_again() {
        let store = Arc::new(hazel_cms_store::SqliteStore::memory().await.unwrap());
        store.migrate().await.unwrap();
        let mut feed = Feed {
            changes: store.changes(),
            store,
            recent: Arc::default(),
            look: true,
            allowed: HashMap::new(),
            admin: true,
            drafts: true,
            comments: None,
            notified: None,
            cursor: 0,
            queue: VecDeque::new(),
            heartbeat: tokio::time::interval(HEARTBEAT),
            closing: CancellationToken::new(),
            ends: Some(tokio::time::Instant::now()),
            done: false,
        };
        assert!(feed.next().await.is_some(), "a last event with the reconnect delay");
        assert!(feed.next().await.is_none());
    }

    #[tokio::test]
    async fn the_kept_events_have_no_gaps() {
        let store = hazel_cms_store::SqliteStore::memory().await.unwrap();
        store.migrate().await.unwrap();
        let recent = Recent::default();
        let add = async |n: usize| {
            for _ in 0..n {
                sqlx::query(
                    "INSERT INTO hazel_events (at, op, collection, entry_id, by) VALUES ('t', 'update', 'p', 'e', 'b')",
                )
                .execute(store.pool())
                .await
                .unwrap();
            }
        };
        let seqs = async |after: i64, committed: i64, look: bool| -> Vec<i64> {
            let found = recent.after(&store, after, committed, look).await.unwrap();
            found.iter().map(|e| e.seq).collect()
        };
        assert!(seqs(0, 0, true).await.is_empty());
        add(3).await;
        assert!(seqs(0, 0, false).await.is_empty(), "not told of any, not asked to look");
        assert_eq!(seqs(0, 0, true).await, [1, 2, 3]);
        add(2).await;
        assert_eq!(seqs(3, 5, false).await, [4, 5]);
        assert_eq!(seqs(1, 5, false).await, [2, 3, 4, 5]);
        // More than are kept: the log itself has the older ones.
        add(1200).await;
        assert_eq!(seqs(2, 1205, false).await, (3..=502).collect::<Vec<_>>());
        assert_eq!(seqs(1200, 1205, false).await, (1201..=1205).collect::<Vec<_>>());
        assert_eq!(seqs(705, 1205, false).await, (706..=1205).collect::<Vec<_>>());
        assert_eq!(seqs(600, 1205, false).await, (601..=1100).collect::<Vec<_>>());
    }
}
