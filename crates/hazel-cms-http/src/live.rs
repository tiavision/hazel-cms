//! Live editing: people who edit one entry at the same time work on one shared text ([`SharedText`]).
//!
//! `GET …/entries/{id}/live` opens a WebSocket. The server first says who is there (`hello`, as JSON) and sends the
//! whole text; from then on, binary messages are changes of it (Yjs updates) in both directions, and JSON says
//! who comes, goes and where they write (and `got`, that a change has arrived). The text is kept in the database about a second after a change, but it
//! becomes a revision only when someone saves (`POST`). What is saved elsewhere joins it.
//!
//! The shared text lives in the memory of this process: everyone who edits an entry has to reach the same one.

use std::collections::{BTreeMap, HashMap};
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequestParts, Path, State};
use axum::response::Response;
use hazel_cms_core::{Entry, Model, blocks};
use hazel_cms_store::{LiveDraft, Lookup, StoreError, TypedText};
use http::request::Parts;
use http::{HeaderMap, StatusCode};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::sync::{Mutex, MutexGuard, broadcast, watch};
use tokio_util::sync::CancellationToken;

use crate::admin::{Save, collection_api, entry_response, load, save_draft};
use crate::auth::{Access, Action, Via};
use crate::error::ApiError;
use crate::locales::LocaleParams;
use crate::shared_text::{Content, SharedText};
use crate::spaces::Entered;
use crate::state::AppState;

/// How long after a change the text is kept in the database.
const KEEP_AFTER: Duration = Duration::from_secs(1);
/// A connection ends after this long, and the client comes back, like the event streams.
const RENEW: Duration = Duration::from_secs(5 * 60);
/// Also how often the host app is asked again who is there and what they may do, where it has its own sign-in.
const PING: Duration = Duration::from_secs(25);
/// A client that says nothing for so long, not even an answer to a ping, is gone.
const SILENT: Duration = Duration::from_secs(60);
const SEND: Duration = Duration::from_secs(10);
/// The largest message, and the largest text with what was deleted from it. Beyond that it starts anew.
const MAX_MESSAGE: usize = 2 * 1024 * 1024;
const MAX_STATE: usize = 8 * 1024 * 1024;
const MAX_CONTENT: usize = 4 * 1024 * 1024;
const MAX_CURSOR: usize = 2 * 1024;
/// How much may be typed before it is counted, without waiting for [`KEEP_AFTER`].
const MAX_UNCOUNTED: usize = 4 * 1024 * 1024;
/// The changes that may wait for those who read slowly, together. Beyond that they get the whole text again.
const MAX_WAITING: usize = 8 * 1024 * 1024;
/// Connections of one person at a time. Whoever has more edits without one.
const MAX_CONNECTIONS: usize = 50;

/// Why the server closes a connection. The client comes back after the first two.
mod close {
    pub const RENEW: u16 = 4000;
    pub const RESTARTED: u16 = 4009;
    pub const BAD_MESSAGE: u16 = 4400;
    pub const FORBIDDEN: u16 = 4403;
    pub const GONE: u16 = 4404;
    pub const NOT_LIVE: u16 = 4406;
    pub const TOO_LARGE: u16 = 4413;
}

/// An entry's id and a language. Not its row: when a version is deleted, another may move into its row.
type RoomKey = (String, String);

/// The texts that people have open now.
pub(crate) struct Live {
    rooms: Mutex<HashMap<RoomKey, Held>>,
    access: watch::Sender<u64>,
    connections: AtomicU64,
    /// How many connections each person has.
    of_person: std::sync::Mutex<HashMap<String, usize>>,
}

impl Default for Live {
    fn default() -> Self {
        Live {
            rooms: Mutex::default(),
            access: watch::Sender::new(0),
            connections: AtomicU64::new(1),
            of_person: Default::default(),
        }
    }
}

impl Live {
    pub fn access_changed(&self) {
        self.access.send_modify(|n| *n += 1);
    }
}

/// One connection of a person, counted until this is dropped.
struct Counted {
    state: AppState,
    person: String,
}

impl Counted {
    /// `None` when they have too many.
    fn new(state: &AppState, person: &str) -> Option<Counted> {
        let mut all = state.live().of_person.lock().unwrap_or_else(|e| e.into_inner());
        let n = all.entry(person.to_owned()).or_default();
        if *n >= MAX_CONNECTIONS {
            return None;
        }
        *n += 1;
        Some(Counted {
            state: state.clone(),
            person: person.to_owned(),
        })
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        let mut all = self.state.live().of_person.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = all.get_mut(&self.person) {
            *n -= 1;
            if *n == 0 {
                all.remove(&self.person);
            }
        }
    }
}

/// The open texts, held so that nobody opens or leaves one.
pub(crate) type Rooms<'a> = MutexGuard<'a, HashMap<RoomKey, Held>>;

pub(crate) struct Held {
    room: Arc<Room>,
    users: usize,
}

struct Room {
    model: String,
    key: String,
    entry_id: String,
    locale: String,
    now: Mutex<Now>,
    out: broadcast::Sender<Out>,
    /// The size of the changes in `out` that someone has not read yet.
    waiting: Arc<AtomicUsize>,
    /// Ends the task that keeps the text.
    done: CancellationToken,
}

struct Now {
    /// Names this text. A copy of another one cannot join it.
    doc: String,
    text: SharedText,
    /// The text as of the last save it knows.
    base: SharedText,
    /// Who typed since the last save.
    typed: BTreeMap<String, Option<String>>,
    /// Changed since it was last kept.
    unkept: bool,
    /// How much came in since the size of the text was last looked at.
    uncounted: usize,
    here: BTreeMap<u64, Person>,
    /// Nobody can work on this one any more; whoever comes back gets another.
    ended: bool,
}

struct Person {
    id: String,
    name: Option<String>,
    cursor: Value,
}

#[derive(Clone)]
enum Out {
    /// A change, and the connection it came from (0: the server's own).
    Change(u64, Arc<Waiting>),
    Say(u64, String),
    Close(u16),
    /// Too much waits to be read: everyone but this connection starts over with the whole text.
    Reload(u64),
}

/// A change on its way to the others, counted until the last of them has it.
struct Waiting {
    change: Bytes,
    all: Arc<AtomicUsize>,
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.all.fetch_sub(self.change.len(), Ordering::Relaxed);
    }
}

impl Room {
    fn name(&self) -> RoomKey {
        (self.entry_id.clone(), self.locale.clone())
    }

    /// The model as it is now, bound to the space the entry is in.
    fn model(&self, state: &AppState) -> Option<Arc<Model>> {
        let m = state.models().get(&self.model)?.clone();
        if m.is_scoped() {
            return m.holding(&self.key).map(Arc::new);
        }
        Some(m)
    }

    async fn entry(&self, state: &AppState) -> Result<Option<Entry>, StoreError> {
        state
            .store()
            .get_entry(&self.key, &self.locale, Lookup::Id(&self.entry_id))
            .await
    }

    fn send(&self, from: u64, change: Bytes) {
        let len = change.len();
        let before = self.waiting.fetch_add(len, Ordering::Relaxed);
        let change = Waiting {
            change,
            all: self.waiting.clone(),
        };
        let out = if before > 0 && before + len > MAX_WAITING {
            Out::Reload(from)
        } else {
            Out::Change(from, Arc::new(change))
        };
        // Nobody listening is fine.
        let _ = self.out.send(out);
    }

    fn end(&self, now: &mut Now, why: u16) {
        now.ended = true;
        let _ = self.out.send(Out::Close(why));
    }

    /// Takes in what was saved elsewhere since the text last heard of a save. `None` when the entry is gone.
    async fn join(&self, state: &AppState, now: &mut Now) -> Result<Option<(Arc<Model>, Entry)>, StoreError> {
        let found = match self.model(state) {
            Some(m) => self.entry(state).await?.map(|e| (m, e)),
            None => None,
        };
        // Saved as a page type with content blocks.
        if found
            .as_ref()
            .is_some_and(|(m, e)| !is_live(state, m, e.page_type.as_deref()))
        {
            self.end(now, close::NOT_LIVE);
            return Ok(None);
        }
        let Some((m, e)) = found else {
            self.end(now, close::GONE);
            return Ok(None);
        };
        // The model may have got another long text meanwhile.
        let added = now.base.prepare(&m);
        // Kept, too: a text made anew after a restart would not be the one people have.
        now.unkept |= now.text.apply(&added).unwrap_or(false);
        let (was, is) = (now.base.content(&m), Content::of(&m, &e));
        if was != is {
            let change = now.text.join(&now.base, &was, &is);
            now.unkept = true;
            self.send(0, change.into());
        }
        Ok(Some((m, e)))
    }

    /// Writes the text to the database, or removes it from there once it says what the entry says.
    async fn keep(&self, state: &AppState, now: &mut Now) -> Result<(), StoreError> {
        let mut restarted = false;
        // Deleting a language may move this one to another row just when it is written: then it is looked up again.
        for _ in 0..5 {
            match self.keep_in_row(state, now, &mut restarted).await {
                Err(StoreError::NotFound) => {}
                done => return done,
            }
        }
        self.end(now, close::GONE);
        Ok(())
    }

    /// `NotFound` when the version is not in the row any more that it was just read from.
    async fn keep_in_row(&self, state: &AppState, now: &mut Now, restarted: &mut bool) -> Result<(), StoreError> {
        if !now.unkept || now.ended {
            return Ok(());
        }
        let Some((m, e)) = self.join(state, now).await? else {
            return Ok(());
        };
        now.uncounted = 0;
        let content = now.text.content(&m);
        let saved = Content::of(&m, &e);
        let mut bytes = now.text.encode();
        let too_long = bytes.len() > MAX_STATE;
        *restarted |= too_long;
        if content == saved && !*restarted {
            state.store().delete_live_draft(&e.row_id, &e.locale).await?;
            now.typed.clear();
            now.unkept = false;
            return Ok(());
        }
        let json = content.json();
        if json.to_string().len() > MAX_CONTENT {
            self.end(now, close::TOO_LARGE);
            return Ok(());
        }
        if too_long {
            // Without what was deleted. The copies people have cannot join that, so they start again too.
            now.base = SharedText::new(&m, &saved);
            now.text = SharedText::load(&now.base.encode()).unwrap_or_else(|_| SharedText::new(&m, &saved));
            now.text.write(&saved, &content);
            now.doc = new_name();
            bytes = now.text.encode();
        }
        let kept = LiveDraft {
            row_id: e.row_id.clone(),
            locale: e.locale.clone(),
            doc: now.doc.clone(),
            state: bytes,
            base: now.base.encode(),
            content: json,
            people: now.typed.iter().map(|(id, name)| (id.clone(), name.clone())).collect(),
            updated_at: hazel_cms_core::time::now(),
        };
        state.store().put_live_draft(kept).await?;
        now.unkept = false;
        if *restarted {
            self.end(now, close::RESTARTED);
        }
        Ok(())
    }

    /// Applies someone's change; the error is why their connection ends.
    fn change(&self, now: &mut Now, from: u64, by: &Access, update: Bytes) -> Result<(), u16> {
        // The library is given what a client made up; what it does not expect may make it panic.
        match std::panic::catch_unwind(AssertUnwindSafe(|| now.text.apply_from_client(&update))) {
            Ok(Ok(true)) if !now.text.is_waiting() => {}
            // A copy that came back tells all it has, which may be nothing new.
            Ok(Ok(false)) => return Ok(()),
            Ok(Err(_)) => return Err(close::BAD_MESSAGE),
            Ok(Ok(true)) | Err(_) => {
                tracing::warn!(entry = %self.entry_id, "a change broke the shared text; starting it again as last kept");
                self.end(now, close::RESTARTED);
                return Err(close::BAD_MESSAGE);
            }
        }
        now.typed.insert(by.id.clone(), by.name.clone());
        now.unkept = true;
        now.uncounted += update.len();
        self.send(from, update);
        Ok(())
    }

    fn say_people(&self, now: &Now) {
        let _ = self.out.send(Out::Say(
            0,
            json!({ "type": "people", "people": people(now) }).to_string(),
        ));
    }
}

fn people(now: &Now) -> Value {
    now.here
        .iter()
        .map(|(n, p)| json!({ "connection": n, "id": p.id, "name": p.name, "cursor": p.cursor }))
        .collect()
}

fn new_name() -> String {
    crate::auth::keys::random_token(12)
}

/// A room that is held open, until this is dropped.
struct Open {
    state: AppState,
    room: Arc<Room>,
}

impl std::ops::Deref for Open {
    type Target = Room;
    fn deref(&self) -> &Room {
        &self.room
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        tokio::spawn(leave(self.state.clone(), self.room.clone()));
    }
}

async fn leave(state: AppState, room: Arc<Room>) {
    let mut rooms = state.live().rooms.lock().await;
    let Some(held) = rooms.get_mut(&room.name()).filter(|h| Arc::ptr_eq(&h.room, &room)) else {
        return;
    };
    held.users -= 1;
    if held.users > 0 {
        return;
    }
    // Kept before anyone can open it again.
    let mut now = room.now.lock().await;
    if let Err(e) = room.keep(&state, &mut now).await {
        tracing::error!(error = %e, entry = %room.entry_id, "could not keep what was typed into an entry");
    }
    rooms.remove(&room.name());
    room.done.cancel();
}

/// What was typed into `e` and kept.
async fn kept_draft(state: &AppState, e: &Entry) -> Result<Option<LiveDraft>, StoreError> {
    match state.store().live_draft(&e.row_id).await {
        // Better without what was typed than an entry that nobody can edit or save.
        Err(StoreError::Corrupt(why)) => {
            tracing::error!(why, entry = %e.id, "what was typed into an entry cannot be read; starting from its last version");
            Ok(None)
        }
        // (the version may have been deleted just now, and its row be another's)
        found => Ok(found?.filter(|d| d.locale == e.locale)),
    }
}

/// Opens the shared text of `e`: the one people are working on, the one that was kept, or a new one.
async fn open(state: &AppState, m: &Model, e: &Entry) -> Result<Open, ApiError> {
    let name = (e.id.clone(), e.locale.clone());
    let mut rooms = state.live().rooms.lock().await;
    if let Some(held) = rooms.get_mut(&name) {
        if !held.room.now.lock().await.ended {
            held.users += 1;
            return Ok(Open {
                state: state.clone(),
                room: held.room.clone(),
            });
        }
        held.room.done.cancel();
        rooms.remove(&name);
    }
    let mut kept = kept_draft(state, e).await?;
    if kept.is_none()
        && let Some(e) = state
            .store()
            .get_entry(m.key(), &e.locale, Lookup::Id(&e.id))
            .await?
            .filter(|f| f.row_id != e.row_id)
    {
        // Another language was deleted since `e` was read, and this one moved to its row, with what is typed into it.
        kept = kept_draft(state, &e).await?;
    }
    let now = match kept {
        Some(d) => {
            let typed = d.people.into_iter().collect();
            match (SharedText::load(&d.state), SharedText::load(&d.base)) {
                (Ok(text), Ok(base)) => {
                    // The content type may have lost a field since.
                    let lost = text.drop_removed_fields(m);
                    let mut now = Now::new(d.doc, text, base, typed);
                    now.unkept = lost;
                    now
                }
                // Not readable any more: what it said is kept beside it.
                _ => {
                    let saved = Content::of(m, e);
                    let base = SharedText::new(m, &saved);
                    let text = SharedText::load(&base.encode())
                        .map_err(|_| ApiError::internal("the shared text cannot be read"))?;
                    text.write(&saved, &Content::from_json(&d.content));
                    Now::new(new_name(), text, base, typed)
                }
            }
        }
        None => {
            let base = SharedText::new(m, &Content::of(m, e));
            let text =
                SharedText::load(&base.encode()).map_err(|_| ApiError::internal("the shared text cannot be read"))?;
            Now::new(new_name(), text, base, BTreeMap::new())
        }
    };
    // Before the entry is read again below: what is saved after that, `tend` hears of.
    let seen = state.store().event_bounds().await?.map_or(0, |(_, max)| max);
    let room = Arc::new(Room {
        model: m.name.clone(),
        key: m.key().to_owned(),
        entry_id: e.id.clone(),
        locale: e.locale.clone(),
        now: Mutex::new(now),
        out: broadcast::Sender::new(256),
        waiting: Arc::default(),
        done: CancellationToken::new(),
    });
    rooms.insert(
        name,
        Held {
            room: room.clone(),
            users: 1,
        },
    );
    tokio::spawn(tend(state.clone(), room.clone(), seen));
    let open = Open {
        state: state.clone(),
        room,
    };
    drop(rooms);
    let mut now = open.now.lock().await;
    open.join(state, &mut now).await?;
    drop(now);
    Ok(open)
}

impl Now {
    fn new(doc: String, text: SharedText, base: SharedText, typed: BTreeMap<String, Option<String>>) -> Now {
        Now {
            doc,
            text,
            base,
            typed,
            unkept: false,
            uncounted: 0,
            here: BTreeMap::new(),
            ended: false,
        }
    }
}

/// Keeps a room's text in the database, and takes in what is saved elsewhere, while it is open.
/// `seen` is the last event it need not hear of.
async fn tend(state: AppState, room: Arc<Room>, mut seen: i64) {
    let mut changes = state.store().changes();
    let mut tick = tokio::time::interval(KEEP_AFTER);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let saved = tokio::select! {
            _ = room.done.cancelled() => return,
            changed = changes.changed() => match changed {
                Ok(()) => true,
                Err(_) => return,
            },
            _ = tick.tick() => false,
        };
        // Most saves are of other entries.
        if saved {
            let committed = *changes.borrow_and_update();
            match saved_since(&state, &room, &mut seen, committed).await {
                Ok(false) => continue,
                Ok(true) => {}
                Err(e) => {
                    tracing::error!(error = %e, entry = %room.entry_id, "live editing: the database did not answer")
                }
            }
        }
        let mut now = room.now.lock().await;
        if now.ended {
            return;
        }
        let done = if saved {
            room.join(&state, &mut now).await.map(|_| ())
        } else {
            room.keep(&state, &mut now).await
        };
        if let Err(e) = done {
            tracing::error!(error = %e, entry = %room.entry_id, "live editing: the database did not answer");
        }
    }
}

/// Whether something happened to the entry of `room` after the event `seen`, which moves on.
async fn saved_since(state: &AppState, room: &Room, seen: &mut i64, committed: i64) -> Result<bool, StoreError> {
    let mut found = false;
    while *seen < committed {
        let recent = state.recent_events();
        let events = recent.after(state.store().as_ref(), *seen, committed, false).await?;
        let Some(last) = events.last() else {
            break;
        };
        *seen = last.seq;
        found |= events.iter().any(|e| e.entry_id == room.entry_id);
    }
    Ok(found)
}

/// Keeps what is typed into `e` now, before it goes to the trash.
pub(crate) async fn keep_one(state: &AppState, e: &Entry) -> Result<(), StoreError> {
    let name = (e.id.clone(), e.locale.clone());
    let room = state.live().rooms.lock().await.get(&name).map(|h| h.room.clone());
    let Some(room) = room else { return Ok(()) };
    let mut now = room.now.lock().await;
    room.keep(state, &mut now).await
}

/// Keeps what is typed into the entries of `model` and ends their texts: the content type is about to change. People come
/// back to them on their own, which has to wait until the returned guard is dropped.
pub(crate) async fn pause<'a>(state: &'a AppState, model: &str) -> Result<Rooms<'a>, StoreError> {
    let rooms = state.live().rooms.lock().await;
    for room in rooms.values().map(|h| &h.room).filter(|r| r.model == model) {
        let mut now = room.now.lock().await;
        room.keep(state, &mut now).await?;
        if !now.ended {
            room.end(&mut now, close::RESTARTED);
        }
    }
    Ok(rooms)
}

/// What was typed into an entry of `old`, kept, as an entry of `new` has it. `change` is what the change does to an
/// entry's data. It is a text of its own, since a copy of the one before has the earlier fields.
pub(crate) fn retyped(
    old: &Model,
    new: &Model,
    kept: TypedText,
    change: impl Fn(Option<&str>, &mut Map<String, Value>),
) -> TypedText {
    let changed = |mut c: Content| {
        change(c.page_type.as_deref(), &mut c.data);
        c.data.retain(|k, _| new.field(k).is_some());
        c
    };
    let content = changed(Content::from_json(&kept.content));
    let texts = SharedText::load(&kept.base).and_then(|base| {
        let saved = changed(base.content(old));
        let base = SharedText::new(new, &saved);
        let text = SharedText::load(&base.encode())?;
        text.write(&saved, &content);
        Ok((text.encode(), base.encode()))
    });
    match texts {
        Ok((state, base)) => TypedText {
            doc: new_name(),
            state,
            base,
            content: content.json(),
        },
        // Not readable: whoever opens it starts from what it says.
        Err(_) => TypedText {
            content: content.json(),
            ..kept
        },
    }
}

/// Keeps every open text now, before the server stops.
pub async fn keep_live_drafts(state: &AppState) {
    let rooms: Vec<Arc<Room>> = state
        .live()
        .rooms
        .lock()
        .await
        .values()
        .map(|h| h.room.clone())
        .collect();
    for room in rooms {
        let mut now = room.now.lock().await;
        if let Err(e) = room.keep(state, &mut now).await {
            tracing::error!(error = %e, entry = %room.entry_id, "could not keep what was typed into an entry");
        }
    }
}

// Who may ------------------------------------------------------------------------------------------

/// Whether entries of `m` (of the page type `ty`) can be edited live. Those with content blocks cannot yet: two people
/// in one list would overwrite each other.
fn is_live(state: &AppState, m: &Model, ty: Option<&str>) -> bool {
    state.live_editing() && has_live_text(m, ty)
}

fn has_live_text(m: &Model, ty: Option<&str>) -> bool {
    !m.is_singleton() && !m.fields_for(ty).iter().any(|f| blocks::is_blocks(&f.schema))
}

/// Whether any page type can.
pub(crate) fn any_live(m: &Model) -> bool {
    if m.has_types() {
        m.types.iter().any(|t| has_live_text(m, Some(&t.name)))
    } else {
        has_live_text(m, None)
    }
}

/// The model and the entry, for someone who may save it: that is what the shared text needs, too.
async fn editable(
    state: &AppState,
    access: &Access,
    name: &str,
    id: &str,
    locale: Option<&str>,
) -> Result<(Arc<Model>, Entry), ApiError> {
    let api = collection_api(state, access, name)?;
    let m = api.model;
    access.require(Action::Read { collection: &m.name })?;
    if access.via == Via::ApiKey {
        return Err(ApiError::forbidden(
            "people_only",
            "live editing is for signed-in people; an API key saves with PATCH",
        ));
    }
    let locale = state.locale_for(&m, locale)?;
    let e = load(state, &m, id, &locale).await?;
    access.require(Action::Update {
        collection: &m.name,
        owner: &e.created_by,
    })?;
    if !is_live(state, &m, e.page_type.as_deref()) {
        return Err(ApiError::not_found(format!("entries of `{name}` are not edited live")));
    }
    Ok((m, e))
}

/// Works out again who is connected, and whether they may still edit.
struct Caller {
    /// The request that opened the connection.
    parts: Parts,
    access: Access,
    collection: String,
    owner: String,
}

impl Caller {
    /// `fully` asks the host app too, where it has its own sign-in.
    async fn check(&mut self, state: &AppState, fully: bool) -> Result<(), ApiError> {
        let space = self.access.space.as_ref().map(|s| s.id.clone());
        let mut access = if fully || self.access.via != Via::Host {
            Access::from_request_parts(&mut self.parts, state).await?
        } else {
            self.access.outside()
        };
        if let Some(id) = space {
            access = crate::spaces::enter(state, &access, &id).await?;
        }
        access.require(Action::Update {
            collection: &self.collection,
            owner: &self.owner,
        })?;
        if !state.models().get(&self.collection).is_some_and(|m| any_live(m)) {
            return Err(ApiError::not_found("not edited live any more"));
        }
        self.access = access;
        Ok(())
    }
}

/// Browsers let any site open a WebSocket to any other, with its cookies, and say only which site it was.
fn from_here(state: &AppState, headers: &HeaderMap) -> bool {
    let get = |k: &str| headers.get(k).and_then(|v| v.to_str().ok());
    let Some(origin) = get("origin") else {
        return false;
    };
    let host = |url: &str| {
        url.split_once("://")
            .map(|(_, rest)| rest.split('/').next().unwrap_or("").to_ascii_lowercase())
    };
    let Some(theirs) = host(origin) else {
        return false;
    };
    let same = |h: Option<&str>| h.is_some_and(|h| h.trim().eq_ignore_ascii_case(&theirs));
    same(get("host")) || same(get("x-forwarded-host")) || state.public_url().and_then(host).as_deref() == Some(&theirs)
}

// The connection -----------------------------------------------------------------------------------

pub async fn connect(
    State(state): State<AppState>,
    access: Access,
    Path((name, id)): Path<(String, String)>,
    lp: LocaleParams,
    parts: Parts,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    let (m, e) = editable(&state, &access, &name, &id, lp.locale.as_deref()).await?;
    let ws = ws.map_err(|_| {
        ApiError::plain(
            StatusCode::UPGRADE_REQUIRED,
            "websocket_required",
            "this address is a WebSocket; is there a proxy that does not let one through?",
        )
    })?;
    if !from_here(&state, &parts.headers) {
        return Err(ApiError::forbidden(
            "other_origin",
            "only pages of this site may open a WebSocket here (set `public_url` when a proxy changes the host)",
        ));
    }
    let counted = Counted::new(&state, &access.id).ok_or_else(|| {
        ApiError::plain(
            StatusCode::TOO_MANY_REQUESTS,
            "too_many_connections",
            "you edit too many entries at the same time; close some of them",
        )
    })?;
    let mut parts = parts;
    parts.extensions.remove::<Entered>();
    let caller = Caller {
        parts,
        access,
        collection: m.name.clone(),
        owner: e.created_by.clone(),
    };
    let ws = ws.max_message_size(MAX_MESSAGE).max_frame_size(MAX_MESSAGE);
    Ok(ws.on_upgrade(async move |mut socket| {
        let _counted = counted;
        let opened = async {
            // Read again, as the content type may have changed since, and not while it does.
            let _reading = state.lock_content().await;
            let (m, e) = editable(&state, &caller.access, &name, &id, lp.locale.as_deref()).await?;
            open(&state, &m, &e).await
        };
        let why = match opened.await {
            Ok(room) => serve(&state, &room, caller, &mut socket).await,
            Err(_) => close::RENEW,
        };
        let bye = Message::Close(Some(CloseFrame {
            code: why,
            reason: "".into(),
        }));
        let _ = tokio::time::timeout(SEND, socket.send(bye)).await;
    }))
}

/// Serves one connection until it ends, and returns why.
async fn serve(state: &AppState, room: &Open, mut caller: Caller, socket: &mut WebSocket) -> u16 {
    let me = state.live().connections.fetch_add(1, Ordering::Relaxed);
    let mut access_changes = state.live().access.subscribe();
    // Their rights may have changed while the connection was made.
    if caller.check(state, true).await.is_err() {
        return close::FORBIDDEN;
    }
    let mut out = {
        let mut now = room.now.lock().await;
        if now.ended {
            return close::RENEW;
        }
        let person = Person {
            id: caller.access.id.clone(),
            name: caller.access.name.clone(),
            cursor: Value::Null,
        };
        now.here.insert(me, person);
        // From here on, nothing is missed: changes wait in `out` while the text is on its way.
        let out = room.out.subscribe();
        let hello = json!({ "type": "hello", "doc": now.doc, "connection": me, "people": people(&now) });
        let text = now.text.encode();
        room.say_people(&now);
        drop(now);
        if !say(socket, Message::text(hello.to_string())).await || !say(socket, Message::binary(text)).await {
            gone(room, me).await;
            return close::RENEW;
        }
        out
    };
    let why = exchange(state, room, &mut caller, socket, &mut out, &mut access_changes, me).await;
    gone(room, me).await;
    why
}

async fn gone(room: &Room, me: u64) {
    let mut now = room.now.lock().await;
    now.here.remove(&me);
    room.say_people(&now);
}

async fn say(socket: &mut WebSocket, m: Message) -> bool {
    matches!(tokio::time::timeout(SEND, socket.send(m)).await, Ok(Ok(())))
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Said {
    /// Where this person writes. The others' editors read it, the server does not.
    Cursor { cursor: Value },
}

async fn exchange(
    state: &AppState,
    room: &Room,
    caller: &mut Caller,
    socket: &mut WebSocket,
    out: &mut broadcast::Receiver<Out>,
    access_changes: &mut watch::Receiver<u64>,
    me: u64,
) -> u16 {
    let ends = tokio::time::Instant::now() + RENEW;
    let mut heard = tokio::time::Instant::now();
    let mut ping = tokio::time::interval_at(heard + PING, PING);
    loop {
        tokio::select! {
            _ = state.closing().cancelled() => return close::RENEW,
            _ = tokio::time::sleep_until(ends) => return close::RENEW,
            _ = access_changes.changed() => {
                if caller.check(state, true).await.is_err() {
                    return close::FORBIDDEN;
                }
            }
            _ = ping.tick() => {
                if heard.elapsed() > SILENT || !say(socket, Message::Ping(Bytes::new())).await {
                    return close::RENEW;
                }
                // Of a role that the host app takes away nobody hears here.
                if caller.access.via == Via::Host && caller.check(state, true).await.is_err() {
                    return close::FORBIDDEN;
                }
            }
            next = out.recv() => {
                let m = match next {
                    Ok(Out::Change(from, _) | Out::Say(from, _) | Out::Reload(from)) if from == me => continue,
                    Ok(Out::Change(_, c)) => Message::Binary(c.change.clone()),
                    Ok(Out::Say(_, text)) => Message::text(text),
                    Ok(Out::Close(why)) => return why,
                    // Too slow to keep up: it gets the whole text again.
                    Ok(Out::Reload(_)) | Err(_) => return close::RENEW,
                };
                if !say(socket, m).await {
                    return close::RENEW;
                }
            }
            m = socket.recv() => {
                heard = tokio::time::Instant::now();
                match m {
                    Some(Ok(Message::Binary(update))) => {
                        // Someone who was taken out of the space a moment ago writes nothing more.
                        if caller.check(state, false).await.is_err() {
                            return close::FORBIDDEN;
                        }
                        let mut now = room.now.lock().await;
                        if now.ended {
                            return close::RENEW;
                        }
                        if let Err(why) = room.change(&mut now, me, &caller.access, update) {
                            return why;
                        }
                        if now.uncounted > MAX_UNCOUNTED
                            && let Err(e) = room.keep(state, &mut now).await
                        {
                            tracing::error!(error = %e, entry = %room.entry_id, "live editing: the database did not answer");
                        }
                        drop(now);
                        if !say(socket, Message::text(r#"{"type":"got"}"#)).await {
                            return close::RENEW;
                        }
                    }
                    Some(Ok(Message::Text(text))) => {
                        let Ok(Said::Cursor { cursor }) = serde_json::from_str(&text) else {
                            return close::BAD_MESSAGE;
                        };
                        if text.len() > MAX_CURSOR {
                            return close::BAD_MESSAGE;
                        }
                        let mut now = room.now.lock().await;
                        if let Some(p) = now.here.get_mut(&me) {
                            p.cursor = cursor.clone();
                        }
                        let said = json!({ "type": "cursor", "connection": me, "cursor": cursor });
                        let _ = room.out.send(Out::Say(me, said.to_string()));
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return close::RENEW,
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                }
            }
        }
    }
}

// Saving -------------------------------------------------------------------------------------------

/// Body of `POST …/entries/{id}/live`.
#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LiveSaveBody {
    /// The shared text the caller has a copy of (`doc` in `hello`).
    #[serde(default)]
    pub doc: Option<String>,
    /// What the caller typed, as a Yjs update in base64: all of it, or what the server may not have yet.
    #[serde(default)]
    pub update: Option<String>,
    /// An edit summary for the history.
    #[serde(default)]
    pub message: Option<String>,
}

/// Saves the shared text as a revision, with what everyone typed into it.
pub async fn save(
    State(state): State<AppState>,
    access: Access,
    Path((name, id)): Path<(String, String)>,
    lp: LocaleParams,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response, ApiError> {
    let (m, e) = editable(&state, &access, &name, &id, lp.locale.as_deref()).await?;
    let body = crate::body::json_body(&headers, &bytes)?;
    if !body.is_object() {
        return Err(ApiError::field("", "the body must be an object"));
    }
    let body: LiveSaveBody =
        serde_json::from_value(body).map_err(|e| ApiError::field("", format!("invalid body: {e}")))?;
    let message = body.message.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    if message.as_ref().is_some_and(|s| s.chars().count() > 500) {
        return Err(ApiError::field("/message", "at most 500 characters"));
    }
    let update = match body.update {
        Some(u) => {
            use base64::Engine;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(u)
                .map_err(|_| ApiError::field("/update", "not base64"))?;
            Some(Bytes::from(bytes))
        }
        None => None,
    };
    let room = open(&state, &m, &e).await?;
    let mut now = room.now.lock().await;
    if now.ended || body.doc.as_ref().is_some_and(|d| *d != now.doc) || (body.doc.is_none() && update.is_some()) {
        return Err(ApiError::plain(
            StatusCode::CONFLICT,
            "live_restarted",
            "the shared text was started again; join it, then save",
        ));
    }
    if let Some(u) = update {
        room.change(&mut now, 0, &access, u)
            .map_err(|_| ApiError::field("/update", "not a Yjs update"))?;
    }
    let saved = save_now(&state, &access, &room, &mut now, message).await;
    if let Err(e) = room.keep(&state, &mut now).await {
        tracing::error!(error = %e, entry = %room.entry_id, "could not keep what was typed into an entry");
    }
    drop(now);
    let (m, e) = saved?;
    entry_response(&state, StatusCode::OK, &m, &e, None).await
}

async fn save_now(
    state: &AppState,
    access: &Access,
    room: &Room,
    now: &mut MutexGuard<'_, Now>,
    message: Option<String>,
) -> Result<(Arc<Model>, Entry), ApiError> {
    let mut tries = 0;
    loop {
        let (m, e) = room
            .join(state, now)
            .await?
            .ok_or_else(|| ApiError::not_found("no such entry"))?;
        let content = now.text.content(&m);
        let was = Content::of(&m, &e);
        if content == was {
            now.typed.clear();
            return Ok((m, e));
        }
        // A value nobody changed is saved as it is: a shared text knows no order in an object, and no large number.
        let data = content
            .data
            .iter()
            .map(|(k, v)| {
                let same = was.data.get(k) == Some(v);
                (k.clone(), if same { e.data[k].clone() } else { v.clone() })
            })
            .collect();
        let also_by = now
            .typed
            .iter()
            .filter(|(id, _)| **id != access.id)
            .map(|(id, name)| name.as_ref().unwrap_or(id).clone())
            .collect();
        let save = Save {
            data,
            parent_id: (content.parent_id != was.parent_id).then(|| content.parent_id.clone()),
            page_type: content.page_type.clone(),
            message: message.clone(),
            also_by,
            publish: false,
        };
        match save_draft(state, access, &m, &e, save).await {
            Ok(saved) => {
                // The save completes links and slugs.
                let change = now.text.write(&content, &Content::of(&m, &saved));
                room.send(0, change.into());
                now.base =
                    SharedText::load(&now.text.encode()).map_err(|_| ApiError::internal("the shared text broke"))?;
                now.typed.clear();
                now.unkept = true;
                return Ok((m, saved));
            }
            // Someone saved elsewhere just now: that joins first.
            Err(e) if e.status == StatusCode::CONFLICT && e.body["code"] == "conflict" && tries < 5 => tries += 1,
            Err(e) => return Err(e),
        }
    }
}

/// Throws away what was typed since the last save, for everyone who has the entry open.
pub async fn discard(
    State(state): State<AppState>,
    access: Access,
    Path((name, id)): Path<(String, String)>,
    lp: LocaleParams,
) -> Result<StatusCode, ApiError> {
    let (m, e) = editable(&state, &access, &name, &id, lp.locale.as_deref()).await?;
    let room = open(&state, &m, &e).await?;
    let mut now = room.now.lock().await;
    let (m, e) = room
        .join(&state, &mut now)
        .await?
        .ok_or_else(|| ApiError::not_found("no such entry"))?;
    let change = now.text.write(&now.text.content(&m), &Content::of(&m, &e));
    room.send(0, change.into());
    now.base = SharedText::load(&now.text.encode()).map_err(|_| ApiError::internal("the shared text broke"))?;
    now.unkept = true;
    room.keep(&state, &mut now).await?;
    Ok(StatusCode::NO_CONTENT)
}
