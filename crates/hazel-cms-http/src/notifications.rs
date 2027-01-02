//! Who hears about a comment, whom a comment can mention, and what a person has not read yet
//! (`/admin/api/notifications`).
//!
//! Someone hears about a comment that mentions them, that answers in a thread they wrote in, or that starts a thread on
//! an entry they created. What they see of it is checked again whenever they look: who may not read the entry any more
//! finds nothing about it.

use std::collections::HashSet;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{RawQuery, State};
use hazel_cms_core::{FieldError, Model, Role, SpaceRole};
use hazel_cms_store::{
    Comment, Mention, Notification, NotificationPlace, NotificationQuery, Notify, NotifyReason, ReadUpTo, StoreError,
    User,
};
use http::{HeaderMap, StatusCode};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::auth::{Access, Action, HOST_ISSUER, Via};
use crate::comments::CommentsOn;
use crate::error::ApiError;
use crate::state::AppState;
use crate::{Lookup, Principal};

const DEFAULT_LIMIT: u32 = 50;
const MAX_LIMIT: u32 = 100;
/// How many people are offered to be mentioned.
const MAX_PEOPLE: usize = 20;
/// How many people one comment can mention.
pub(crate) const MAX_MENTIONS: usize = 50;
/// How much of a comment a notification has.
const EXCERPT: usize = 300;

// People ---------------------------------------------------------------------------------------

/// Someone who is not asking themselves, with what they may do.
fn someone(state: &AppState, id: &str, name: Option<String>, role: Option<Role>) -> Access {
    Access {
        id: id.to_owned(),
        user_id: None,
        name,
        email: None,
        via: Via::Host,
        role,
        collections: None,
        scopes: Vec::new(),
        space: None,
        in_spaces: state.space_models(),
    }
}

fn of_user(state: &AppState, u: User) -> Access {
    Access {
        collections: u.collections.clone(),
        ..someone(state, u.acts_as(), u.name.clone(), u.role)
    }
}

/// `None` when the host gives the person no roles itself: then the CMS's table does.
fn of_principal(state: &AppState, p: &Principal) -> Option<Access> {
    let roles = p.roles.as_ref()?;
    let role = crate::auth::highest(roles.iter().copied());
    Some(someone(state, &p.id, p.name.clone(), role))
}

/// What the person `id` may do. `None` when the CMS cannot know: the host has its own people and does not say.
async fn person(state: &AppState, id: &str) -> Result<Option<Access>, StoreError> {
    let store = state.store();
    let Some(identity) = state.identity() else {
        let user = store.get_user(id).await?.filter(|u| u.acts_as() == id);
        return Ok(Some(
            user.map_or_else(|| someone(state, id, None, None), |u| of_user(state, u)),
        ));
    };
    let principal = match identity.person(id).await {
        Lookup::Found(p) => Some(p),
        Lookup::Gone => return Ok(Some(someone(state, id, None, None))),
        Lookup::Unknown => None,
    };
    if let Some(access) = principal.as_ref().and_then(|p| of_principal(state, p)) {
        return Ok(Some(access));
    }
    Ok(store
        .find_user(HOST_ISSUER, id)
        .await?
        .map(|u| of_user(state, u))
        .or_else(|| principal.map(|p| someone(state, id, p.name, None))))
}

/// What a comment is on.
pub(crate) struct Place<'a> {
    pub state: &'a AppState,
    /// Bound to its space, when it is kept in one.
    pub model: &'a Model,
    pub on_draft: bool,
}

impl Place<'_> {
    fn lets_read(&self, access: &Access) -> bool {
        access.may_read(&self.model.name) && (!self.on_draft || access.sees_drafts())
    }

    /// Whether the person `id` may read what is said here, and their name. `None` when the CMS cannot know.
    async fn reader(&self, id: &str) -> Result<Option<(bool, Option<String>)>, ApiError> {
        let known = person(self.state, id).await?;
        let Some(scope) = self.model.scope() else {
            return Ok(known.map(|a| (self.lets_read(&a), a.name)));
        };
        // Whoever is in a space was let in by its members, so the host need not name them again.
        let mut access = known.unwrap_or_else(|| someone(self.state, id, None, Some(Role::Viewer)));
        // Looking someone up does not rename them in the space.
        let name = access.name.take();
        let Some(access) = crate::spaces::enter_scope(self.state, &access, scope).await? else {
            return Ok(Some((false, None)));
        };
        let name = match &access.space {
            Some(s) if !s.is_home() => self
                .state
                .store()
                .space_member(&s.id, id)
                .await?
                .and_then(|m| m.name)
                .or(name),
            _ => name,
        };
        Ok(Some((self.lets_read(&access), name)))
    }

    /// The people `ids`, who can all read it; or what is wrong with which.
    pub async fn mentioned(&self, ids: &[String], already: &[Mention]) -> Result<Vec<Mention>, ApiError> {
        if ids.len() > MAX_MENTIONS {
            let message = format!("more than {MAX_MENTIONS} people");
            return Err(ApiError::coded_field("/mentions", "maxItems", message));
        }
        let mut out: Vec<Mention> = Vec::new();
        for (i, id) in ids.iter().enumerate() {
            if out.iter().any(|m| m.id == *id) {
                continue;
            }
            if let Some(m) = already.iter().find(|m| m.id == *id) {
                out.push(m.clone());
                continue;
            }
            match self.reader(id).await? {
                Some((true, Some(name))) => out.push(Mention { id: id.clone(), name }),
                _ => {
                    return Err(ApiError::coded_field(
                        format!("/mentions/{i}"),
                        "not_found",
                        "nobody with this id who can read the comment",
                    ));
                }
            }
        }
        Ok(out)
    }

    /// Who hears about `comment`. `thread` is what was said there before.
    pub async fn listeners(
        &self,
        comment: &Comment,
        thread: &[Comment],
        created_by: &str,
    ) -> Result<Vec<Notify>, ApiError> {
        let mut out: Vec<Notify> = Vec::new();
        // An agent writes for its person, who wants to know.
        let silent = |id: &str| id.is_empty() || id.starts_with("key:") || (id == comment.created_by && !comment.agent);
        for m in comment.mentions.iter().filter(|m| !silent(&m.id)) {
            out.push(Notify {
                user: m.id.clone(),
                reason: NotifyReason::Mention,
            });
        }
        let others: Vec<(&str, NotifyReason)> = if thread.is_empty() {
            vec![(created_by, NotifyReason::Thread)]
        } else {
            thread
                .iter()
                .map(|c| (c.created_by.as_str(), NotifyReason::Reply))
                .collect()
        };
        let mut seen: HashSet<&str> = HashSet::new();
        for (id, reason) in others {
            if silent(id) || !seen.insert(id) || out.iter().any(|n| n.user == id) {
                continue;
            }
            // Whom the CMS does not know could read it when they wrote there.
            if self.reader(id).await?.is_none_or(|(reads, _)| reads) {
                out.push(Notify {
                    user: id.to_owned(),
                    reason,
                });
            }
        }
        Ok(out)
    }

    /// Whom a comment can mention: who may read it and has `text` in their name, by name.
    pub async fn people(&self, text: &str, but: &str) -> Result<Vec<Mention>, ApiError> {
        let text = text.trim().to_lowercase();
        let store = self.state.store();
        let mut found: Vec<Mention> = Vec::new();
        if self.model.scope().is_some() {
            let space = self.model.space().filter(|s| *s != hazel_cms_core::HOME_SPACE);
            for m in match space {
                Some(id) => store.space_members(id).await?,
                None => vec![],
            } {
                if let Some(name) = m.name
                    && (!self.on_draft || m.role >= SpaceRole::Editor)
                {
                    found.push(Mention { id: m.user_id, name });
                }
            }
        } else {
            let mut people: Vec<Access> = Vec::new();
            if let Some(identity) = self.state.identity() {
                let named = identity.people(&text).await;
                people.extend(named.iter().filter_map(|p| of_principal(self.state, p)));
            }
            people.extend(store.list_users().await?.into_iter().map(|u| of_user(self.state, u)));
            let readers = people.into_iter().filter(|a| self.lets_read(a));
            found.extend(readers.filter_map(|a| {
                Some(Mention {
                    id: a.id,
                    name: a.name?,
                })
            }));
        }
        let mut seen = HashSet::new();
        found.retain(|m| {
            m.id != but
                && !m.name.trim().is_empty()
                && m.name.to_lowercase().contains(&text)
                && seen.insert(m.id.clone())
        });
        found.sort_by_cached_key(|m| (m.name.to_lowercase(), m.id.clone()));
        let mut out = Vec::new();
        for m in found {
            // A member of a space may have no role in the CMS any more.
            if self.model.scope().is_none() || self.reader(&m.id).await?.is_some_and(|(reads, _)| reads) {
                out.push(m);
            }
            if out.len() == MAX_PEOPLE {
                break;
            }
        }
        Ok(out)
    }
}

/// Someone a comment mentions or can mention.
#[derive(Debug, Serialize, ToSchema)]
pub struct Person {
    pub id: String,
    pub name: String,
}

impl From<Mention> for Person {
    fn from(m: Mention) -> Self {
        Self { id: m.id, name: m.name }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PersonList {
    /// By name, 20 at most.
    pub items: Vec<Person>,
}

// What is new for a person ------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = NotificationReason)]
pub enum Reason {
    Mention,
    Reply,
    Thread,
}

/// The space that an entry is in.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct NotificationSpace {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct NotificationComment {
    pub id: String,
    /// The start of it, up to 300 characters. Where `x-cms-comments` has a `pattern`, all of it.
    pub body: String,
    /// Null when the person was deleted.
    #[schema(nullable)]
    pub created_by: Option<String>,
    #[schema(nullable)]
    pub by_name: Option<String>,
    /// Whether it was written with an API key, such as by an AI agent.
    pub agent: bool,
    pub created_at: String,
}

/// A thread with comments that the caller hears about.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = Notification)]
pub struct NotificationBody {
    /// Grows with every comment that the caller hears about.
    pub seq: i64,
    pub thread: String,
    pub collection: String,
    /// The shared space the entry is in; null outside of them.
    #[schema(nullable)]
    pub space: Option<NotificationSpace>,
    /// The entry's id.
    pub id: String,
    /// Localized models: the language. Left out otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    /// The entry's title. Null when it has none.
    #[schema(nullable)]
    pub title: Option<String>,
    /// The field that the thread is about; null for the whole entry.
    #[schema(nullable)]
    pub field: Option<String>,
    pub on: CommentsOn,
    /// `mention`: one of the comments mentions the caller. `reply`: an answer in a thread they wrote in. `thread`: a
    /// new thread on an entry they created.
    pub reason: Reason,
    /// How many of the comments are unread; when all are read, how many there are.
    pub count: u64,
    pub read: bool,
    /// The newest of them.
    pub comment: NotificationComment,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct NotificationList {
    /// The newest first, one for each thread.
    pub items: Vec<NotificationBody>,
    /// Pass as `before` for older ones; null when there are none.
    #[schema(nullable)]
    pub next: Option<i64>,
    /// How many threads have something unread, in all.
    pub unread: u64,
}

/// Body of `POST /admin/api/notifications/read`: one of the two.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NotificationsRead {
    /// A thread that the caller has read.
    #[serde(default)]
    #[schema(nullable)]
    pub thread: Option<String>,
    /// Everything up to this `seq` is read.
    #[serde(default)]
    #[schema(nullable, minimum = 0)]
    pub until: Option<i64>,
}

/// Which notifications to list.
#[derive(Debug, Clone)]
pub struct NotificationsQuery {
    /// Also threads that are read.
    pub all: bool,
    /// Only older ones than this `seq`.
    pub before: Option<i64>,
    /// 1 to 100.
    pub limit: u32,
}

impl Default for NotificationsQuery {
    fn default() -> Self {
        Self {
            all: false,
            before: None,
            limit: DEFAULT_LIMIT,
        }
    }
}

impl NotificationsQuery {
    fn parse(query: Option<&str>) -> Result<Self, ApiError> {
        let pairs: Vec<(String, String)> = serde_urlencoded::from_str(query.unwrap_or(""))
            .map_err(|_| ApiError::bad_request("malformed query string"))?;
        let mut q = Self::default();
        for (k, v) in pairs {
            match k.as_str() {
                "state" => {
                    q.all = match v.as_str() {
                        "unread" => false,
                        "all" => true,
                        _ => return Err(ApiError::bad_request("`state` is unread or all")),
                    }
                }
                "before" => {
                    let n = v.parse().ok().filter(|n| *n >= 1);
                    q.before =
                        Some(n.ok_or_else(|| ApiError::bad_request("`before` must be the `seq` of a notification"))?);
                }
                "limit" => {
                    q.limit = v.parse().ok().filter(|n| (1..=MAX_LIMIT).contains(n)).ok_or_else(|| {
                        ApiError::bad_request(format!("`limit` must be a whole number from 1 to {MAX_LIMIT}"))
                    })?;
                }
                // What the admin's pager sends.
                "direction" if v == "first" || v == "next" => {}
                "direction" => return Err(ApiError::bad_request("`direction` is first or next")),
                _ => {}
            }
        }
        Ok(q)
    }
}

/// Notifications are a person's own, not for what acts for them.
fn own(access: &Access) -> Result<(), ApiError> {
    if access.via == Via::ApiKey {
        return Err(ApiError::forbidden(
            "personal",
            "notifications are for signed-in people, not for API keys",
        ));
    }
    access.require(Action::ReadModels)
}

pub(crate) async fn list_for(
    state: &AppState,
    access: &Access,
    q: &NotificationsQuery,
) -> Result<NotificationList, ApiError> {
    own(access)?;
    let readable = crate::spaces::places_of(state, access).await?;
    let readable: Vec<_> = readable.into_iter().filter(|p| p.model.comments().is_some()).collect();
    let places: Vec<NotificationPlace<'_>> = readable
        .iter()
        .map(|p| NotificationPlace {
            collection: p.model.key(),
            title_field: p.model.title_field.as_deref(),
            drafts: p.drafts,
        })
        .collect();
    let limit = q.limit.clamp(1, MAX_LIMIT);
    let (mut found, unread) = state
        .store()
        .notifications(&NotificationQuery {
            user: &access.id,
            places: &places,
            unread: !q.all,
            before: q.before,
            limit: limit + 1,
        })
        .await?;
    let more = found.len() > limit as usize;
    found.truncate(limit as usize);
    let next = found.last().filter(|_| more).map(|n| n.seq);
    let items = found
        .into_iter()
        .filter_map(|n| {
            let p = readable.iter().find(|p| p.model.key() == n.collection)?;
            Some(body(n, &p.model, p.space.clone()))
        })
        .collect();
    Ok(NotificationList { items, next, unread })
}

fn body(n: Notification, m: &Arc<Model>, space: Option<(String, String)>) -> NotificationBody {
    let whole = m.comments().is_some_and(|r| r.pattern.is_some());
    let text = match n.body.char_indices().nth(EXCERPT) {
        Some((end, _)) if !whole => format!("{}…", n.body[..end].trim_end()),
        _ => n.body,
    };
    NotificationBody {
        seq: n.seq,
        thread: n.thread_id,
        collection: m.name.clone(),
        space: space.map(|(id, name)| NotificationSpace { id, name }),
        id: n.entry_id,
        locale: Some(n.locale).filter(|l| !l.is_empty()),
        title: n.title.filter(|t| !t.is_empty()),
        field: n.field,
        on: if n.on_draft {
            CommentsOn::Draft
        } else {
            CommentsOn::Published
        },
        reason: match n.reason {
            NotifyReason::Mention => Reason::Mention,
            NotifyReason::Reply => Reason::Reply,
            NotifyReason::Thread => Reason::Thread,
        },
        count: n.count as u64,
        read: n.read,
        comment: NotificationComment {
            id: n.comment_id,
            body: text,
            created_by: Some(n.created_by).filter(|b| !b.is_empty()),
            by_name: n.by_name,
            agent: n.agent,
            created_at: n.created_at,
        },
    }
}

pub(crate) async fn read_for(state: &AppState, user: &str, what: &ReadUpTo) -> Result<(), StoreError> {
    let now = hazel_cms_core::time::now();
    if state.store().read_notifications(user, what, &now).await? {
        state.notified([user.to_owned()]);
    }
    Ok(())
}

/// For a host app: what `principal` has not read, as the route lists it.
pub async fn notifications_of(
    state: &AppState,
    principal: Principal,
    q: &NotificationsQuery,
) -> Result<NotificationList, ApiError> {
    let access = crate::auth::host_access(state, principal).await?;
    list_for(state, &access, q).await
}

/// Marks what the person `user` has read, for a host app.
pub async fn read_notifications(state: &AppState, user: &str, what: &ReadUpTo) -> Result<(), StoreError> {
    read_for(state, user, what).await
}

/// What the caller hears about comments, the newest first: one item for each thread.
///
/// Someone hears about comments that mention them, answers in threads they wrote in, and new threads on entries they
/// created, but not about their own. Threads that are read stay in `state=all` for 30 days.
#[utoipa::path(
    get,
    path = "/admin/api/notifications",
    operation_id = "listNotifications",
    tags = ["Notifications"],
    params(
        ("state" = Option<String>, Query, description = "Only threads with something unread (the default), or all.", pattern = "^(unread|all)$"),
        ("before" = Option<i64>, Query, minimum = 1, description = "Only older ones than this `seq` (the `next` of the previous page)."),
        ("direction" = Option<String>, Query, description = "Sent by the admin UI's pager; the list only goes back, by `before`.", pattern = "^(first|next)$"),
        ("limit" = Option<u32>, Query, minimum = 1, maximum = 100, description = "Default 50."),
    ),
    responses(
        (status = 200, description = "Notifications, the newest first", body = NotificationList),
        (status = 400, description = "Bad query", body = crate::error::ErrorBody),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "No role, or an API key (`personal`)", body = crate::error::ErrorBody),
    )
)]
pub async fn list_notifications(
    State(state): State<AppState>,
    access: Access,
    RawQuery(query): RawQuery,
) -> Result<Json<NotificationList>, ApiError> {
    let q = NotificationsQuery::parse(query.as_deref())?;
    Ok(Json(list_for(&state, &access, &q).await?))
}

/// Mark notifications as read: a thread, or everything up to a `seq`.
///
/// Writing in a thread marks it, too.
#[utoipa::path(
    post,
    path = "/admin/api/notifications/read",
    operation_id = "readNotifications",
    tags = ["Notifications"],
    request_body = NotificationsRead,
    responses(
        (status = 204, description = "Read; also when nothing of it was unread"),
        (status = 400, description = "Not JSON", body = crate::error::ErrorBody),
        (status = 401, description = "Not signed in", body = crate::error::UnauthenticatedBody),
        (status = 403, description = "No role, or an API key (`personal`)", body = crate::error::ErrorBody),
        (status = 415, description = "The body is not JSON", body = crate::error::ErrorBody),
        (status = 422, description = "Invalid body", body = crate::error::ValidationErrorBody),
    )
)]
pub async fn mark_read(
    State(state): State<AppState>,
    access: Access,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<StatusCode, ApiError> {
    own(&access)?;
    let body: NotificationsRead = serde_json::from_value(crate::body::json_body(&headers, &bytes)?)
        .map_err(|e| ApiError::validation(vec![FieldError::new("", e.to_string())]))?;
    let what = match (body.thread, body.until) {
        (Some(thread), None) => ReadUpTo::Thread(thread),
        (None, Some(seq)) if seq >= 0 => ReadUpTo::Seq(seq),
        (None, Some(_)) => return Err(ApiError::field("/until", "a `seq`, 0 or more")),
        _ => return Err(ApiError::field("", "either `thread` or `until`")),
    };
    read_for(&state, &access.id, &what).await?;
    Ok(StatusCode::NO_CONTENT)
}
