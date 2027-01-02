//! Comments on entries (`…/comments`): threads about a whole entry or one of its fields, and the answers in them.
//!
//! Whoever has a role that reads the entry also comments, viewers included. Nothing of this is in the public API. A
//! comment changes neither the entry nor its history.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::response::{IntoResponse, Response};
use hazel_cms_core::{CommentRules, Entry, FieldError, Model, SchemaValidator};
use hazel_cms_store::{
    Comment, CommentEdit, CommentPlace, CommentQuery, CommentWriter, Notify, NotifyReason, Passage, StoreError,
};
use http::{HeaderMap, StatusCode, header};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use utoipa::ToSchema;

use crate::admin::{Save, collection_api, load_singleton, load_to_read, save_draft, save_singleton, singleton_api};
use crate::auth::{Access, Action, Via};
use crate::body::json_body;
use crate::error::ApiError;
use crate::locales::LocaleParams;
use crate::notifications::{Person, PersonList, Place};
use crate::passages::{Changes, Missing, bytes, find, passage, same_surroundings, units};
use crate::state::AppState;

const DEFAULT_LIMIT: u32 = 50;
const MAX_LIMIT: u32 = 100;

/// How many comments a version of an entry can have.
const MAX_COMMENTS: u32 = 2000;

/// How many comments a review can have.
pub(crate) const MAX_REVIEW: usize = 50;

/// How many comments API keys write in an hour: each key, and all the keys of one person together. Two agents that answer
/// each other would never stop.
const AGENT_COMMENTS: usize = 300;

/// The longest passage, in characters.
const MAX_QUOTE: usize = 5000;

/// The longest text that a comment can suggest, in characters.
const MAX_SUGGESTION: usize = 10_000;

/// How long a request looks for where passages went.
const LOOK_FOR: Duration = Duration::from_millis(300);

/// What a thread is about: what readers of the published copy see, or the draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum CommentsOn {
    Draft,
    Published,
}

/// The words that a thread is about, and where they stand by now.
#[derive(Debug, Serialize, ToSchema)]
pub struct CommentPassage {
    pub quote: String,
    /// Where they stand in the draft. Null when they are not in it any more, and for those who see no drafts.
    #[schema(nullable)]
    pub draft: Option<CommentSpan>,
    /// Where they stand in what is published. Null when they are not in it, or nothing is published.
    #[schema(nullable)]
    pub published: Option<CommentSpan>,
}

/// A place in the text of a field, counted in UTF-16 units, as JavaScript does.
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
pub struct CommentSpan {
    pub from: u64,
    /// Where the next character after it stands.
    pub to: u64,
}

/// A comment: the one that starts a thread, or an answer.
#[derive(Debug, Serialize, ToSchema)]
pub struct CommentItem {
    pub id: String,
    /// Plain text. Null when it was deleted.
    #[schema(nullable)]
    pub body: Option<String>,
    /// Null when it was deleted, or the person was.
    #[schema(nullable)]
    pub created_by: Option<String>,
    /// Their display name then, when it was known.
    #[schema(nullable)]
    pub by_name: Option<String>,
    /// Whether it was written with an API key, such as by an AI agent.
    pub agent: bool,
    pub created_at: String,
    #[schema(nullable)]
    pub edited_at: Option<String>,
    /// Whether it was deleted, and is here only because there are answers to it.
    pub deleted: bool,
    /// Whether the caller may change its text.
    pub can_edit: bool,
    pub can_delete: bool,
    /// Who it mentions, by the names they had then.
    pub mentions: Vec<Person>,
}

/// What a thread suggests to put in the place of its passage.
#[derive(Debug, Serialize, ToSchema)]
pub struct CommentSuggestion {
    /// With its Markdown. Empty: take the words out.
    pub text: String,
    /// When someone applied it; null when nobody has.
    #[schema(nullable)]
    pub applied_at: Option<String>,
    /// Whether the words it replaces are in the draft as they were quoted, so that it can be applied. `false` for those who
    /// see no drafts.
    pub fits: bool,
    /// Whether the caller can apply it: it fits, the thread is open, and they may save the entry.
    pub can_apply: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CommentThread {
    /// That of its first comment.
    pub id: String,
    /// The field it is about; null for the whole entry. The content type may not have that field any more.
    #[schema(nullable)]
    pub field: Option<String>,
    /// The words of that field it is about; null for all of it. They stay as they were when the thread was started.
    #[schema(nullable)]
    pub passage: Option<CommentPassage>,
    /// What to put there instead, when its first comment suggests something.
    #[schema(nullable)]
    pub suggestion: Option<CommentSuggestion>,
    /// Those who see no drafts do not see threads on them.
    pub on: CommentsOn,
    /// The revision it was started on.
    #[schema(nullable)]
    pub rev: Option<i64>,
    /// When it was resolved; null while it is open.
    #[schema(nullable)]
    pub resolved_at: Option<String>,
    #[schema(nullable)]
    pub resolved_by: Option<String>,
    #[schema(nullable)]
    pub resolved_by_name: Option<String>,
    /// Whether the caller may resolve it and open it again.
    pub can_resolve: bool,
    /// Whether the caller may delete it with all the answers.
    pub can_delete: bool,
    /// The oldest first.
    pub comments: Vec<CommentItem>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CommentList {
    /// The oldest first.
    pub items: Vec<CommentThread>,
    /// Pass as `after` for the next page; null when there is none.
    #[schema(nullable)]
    pub next: Option<String>,
    /// How many threads are open, of all that the caller sees.
    pub open: u64,
    /// How many threads are resolved, of all that the caller sees.
    pub resolved: u64,
}

/// Words in a field that a new thread is about.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewPassage {
    /// They have to stand in the text like this, its Markdown included: in the saved draft, or in what is published (`on`).
    #[schema(min_length = 1, max_length = 5000)]
    pub quote: String,
    /// Where they start, in UTF-16 units. Needed when they are in the text more than once.
    #[serde(default)]
    #[schema(nullable)]
    pub from: Option<u64>,
}

/// Body of `POST …/comments`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewCommentBody {
    /// Plain text.
    #[schema(schema_with = body_schema)]
    pub body: String,
    /// The `id` of the thread that this answers. Left out, it starts a thread. Answering a resolved one opens it again.
    #[serde(default)]
    #[schema(nullable)]
    pub thread: Option<String>,
    /// For a new thread: the field it is about. Left out, it is about the whole entry.
    #[serde(default)]
    #[schema(nullable)]
    pub field: Option<String>,
    /// For a new thread, with a `field` of text: the words in it that it is about. Left out, it is about all of the
    /// field. Not for content types that take only comments of a given form: their apps put the words into the text.
    #[serde(default)]
    #[schema(nullable)]
    pub passage: Option<NewPassage>,
    /// With a `passage`: the text to put in its place, with its Markdown. Empty suggests to take the words out. Who may
    /// save the entry applies it with `POST …/comments/{comment}/apply`.
    #[serde(default)]
    #[schema(nullable, max_length = 10000)]
    pub suggestion: Option<String>,
    /// For a new thread: whether it is about the draft, so that only those who see drafts see it, or about what is
    /// published. Default: `published` while the draft is what is published, else `draft`.
    #[serde(default)]
    #[schema(nullable)]
    pub on: Option<CommentsOn>,
    /// The ids of the people it mentions, who are told (see `…/mentionable`). What the text says does not count.
    #[serde(default)]
    #[schema(max_items = 50)]
    pub mentions: Vec<String>,
}

/// Body of `POST …/review`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewBody {
    comments: Vec<NewCommentBody>,
}

/// The threads of a review, in its order.
#[derive(Debug, Serialize, ToSchema)]
pub struct Review {
    pub items: Vec<CommentThread>,
}

/// Body of `PATCH …/comments/{comment}`: either `body` or `resolved`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct EditCommentBody {
    /// The new text. Only who wrote a comment changes it.
    #[serde(default)]
    #[schema(nullable, schema_with = body_schema)]
    pub body: Option<String>,
    /// Resolves the thread that the comment is in, or opens it again.
    #[serde(default)]
    #[schema(nullable)]
    pub resolved: Option<bool>,
    /// With `body`: who it mentions now. Left out, that stays as it is.
    #[serde(default)]
    #[schema(nullable, max_items = 50)]
    pub mentions: Option<Vec<String>>,
}

fn body_schema() -> utoipa::openapi::schema::Schema {
    serde_json::from_value(CommentRules::default().schema()).expect("a valid schema")
}

/// Something happened to a thread: whoever shows the comments of this entry reads them again. Not kept anywhere.
#[derive(Debug, Clone)]
pub(crate) struct CommentChange {
    pub place: CommentPlace,
    pub thread: String,
    pub on_draft: bool,
}

/// A comment that is checked and not yet saved.
struct NewComment {
    comment: Comment,
    /// The one that starts its thread.
    first: Comment,
    answers: bool,
    listeners: Vec<Notify>,
}

/// How many comments API keys have written lately, by who signs them.
#[derive(Debug, Default)]
pub(crate) struct AgentComments(Mutex<HashMap<String, (Instant, usize)>>);

impl AgentComments {
    /// Counts `n` more, unless that is too many.
    fn allows(&self, who: &str, n: usize) -> bool {
        let mut all = self.0.lock().expect("agent comments lock");
        all.retain(|_, (since, _)| since.elapsed() < Duration::from_secs(3600));
        let (_, count) = all.entry(who.to_owned()).or_insert((Instant::now(), 0));
        let fits = *count + n <= AGENT_COMMENTS;
        if fits {
            *count += n;
        }
        fits
    }
}

/// The entry that a request is about, with what the caller may do there.
struct Target<'a> {
    state: &'a AppState,
    access: &'a Access,
    m: &'a Model,
    e: Entry,
    rules: CommentRules,
}

impl<'a> Target<'a> {
    fn rules(m: &Model) -> Result<CommentRules, ApiError> {
        m.comments().ok_or_else(|| ApiError {
            status: StatusCode::NOT_FOUND,
            body: json!({ "code": "comments_off", "message": format!("`{}` takes no comments", m.name) }),
        })
    }

    async fn entry(
        state: &'a AppState,
        access: &'a Access,
        m: &'a Model,
        id: &str,
        lp: &LocaleParams,
    ) -> Result<Self, ApiError> {
        access.require(Action::Read { collection: &m.name })?;
        let rules = Self::rules(m)?;
        let locale = lp.resolve(state, m)?;
        let e = load_to_read(state, access, m, id, &locale).await?;
        Ok(Self {
            state,
            access,
            m,
            e,
            rules,
        })
    }

    async fn singleton(
        state: &'a AppState,
        access: &'a Access,
        m: &'a Model,
        lp: &LocaleParams,
    ) -> Result<Self, ApiError> {
        access.require(Action::Read { collection: &m.name })?;
        let rules = Self::rules(m)?;
        let locale = lp.resolve(state, m)?;
        let e = load_singleton(state, m, &locale).await?;
        Ok(Self {
            state,
            access,
            m,
            e,
            rules,
        })
    }

    fn place(&self) -> CommentPlace {
        CommentPlace {
            collection: self.m.key().to_owned(),
            entry_id: self.e.id.clone(),
            locale: self.e.locale.clone(),
        }
    }

    fn may_comment(&self) -> bool {
        self.access
            .check(Action::Comment {
                collection: &self.m.name,
            })
            .is_ok()
    }

    /// Whether the caller may delete what others wrote.
    fn moderates(&self) -> bool {
        let publish = Action::Publish {
            collection: &self.m.name,
        };
        self.access.check(publish).is_ok()
    }

    /// Whether the caller wrote it. An agent that acts for a person is not that person, who answers for their agent.
    fn wrote(&self, c: &Comment) -> bool {
        self.may_comment() && c.created_by == self.access.id && (c.agent || self.access.via != Via::ApiKey)
    }

    /// Whoever may save the entry decides what is done about it, and so does who started the thread.
    fn may_resolve(&self, first: &Comment) -> bool {
        self.wrote(first) || (self.may_save() && !self.access.drafts_only(&self.m.name))
    }

    fn sees(&self, first: &Comment) -> bool {
        !first.on_draft || self.access.sees_drafts()
    }

    /// The thread that a comment is in, and which of them it is.
    async fn find(&self, id: &str) -> Result<(Vec<Comment>, usize), ApiError> {
        let thread = self.state.store().comment_thread(&self.place(), id).await?;
        thread
            .filter(|t| self.sees(&t[0]))
            .and_then(|t| t.iter().position(|c| c.id == id).map(|at| (t, at)))
            .ok_or_else(no_comment)
    }

    /// What the draft says, or what is published, as far as the caller sees it.
    fn data(&self, draft: bool) -> Option<&Map<String, Value>> {
        if draft {
            self.access.sees_drafts().then_some(&self.e.data)
        } else {
            self.e.published.as_ref()
        }
    }

    /// The threads as the caller sees them.
    async fn show_all(&self, threads: Vec<Vec<Comment>>) -> Result<Vec<CommentThread>, ApiError> {
        let until = Instant::now() + LOOK_FOR;
        let place = self.place();
        let mut versions: BTreeMap<i64, Map<String, Value>> = BTreeMap::new();
        for rev in threads
            .iter()
            .filter(|t| t[0].passage.is_some())
            .filter_map(|t| t[0].rev)
        {
            if !versions.contains_key(&rev)
                && let Some(v) = (self.state.store())
                    .get_revision(&place.collection, &place.entry_id, &place.locale, rev)
                    .await?
            {
                versions.insert(rev, v.data);
            }
        }
        let mut changes: HashMap<(i64, String, bool), Changes<'_>> = HashMap::new();
        let mut found = Vec::new();
        for first in threads.iter().map(|t| &t[0]) {
            let (Some(p), Some(field)) = (&first.passage, &first.field) else {
                found.push(None);
                continue;
            };
            let mut look = |draft: bool| {
                let new = self.data(draft)?.get(field)?.as_str()?;
                let old = first
                    .rev
                    .and_then(|r| Some((r, versions.get(&r)?.get(field)?.as_str()?)));
                let at = match old {
                    Some((rev, old)) => changes
                        .entry((rev, field.clone(), draft))
                        .or_insert_with(|| Changes::new(old, new, until))
                        .follow(p),
                    None => same_surroundings(new, p),
                }?;
                let (from, to) = units(new, &at);
                Some(CommentSpan { from, to })
            };
            found.push(Some(CommentPassage {
                quote: p.quote.clone(),
                draft: look(true),
                published: look(false),
            }));
        }
        Ok((threads.into_iter().zip(found)).map(|(t, p)| self.show(t, p)).collect())
    }

    /// Whether the caller may change the text of the entry.
    fn may_save(&self) -> bool {
        self.access.check(self.saving()).is_ok()
    }

    fn saving(&self) -> Action<'_> {
        let (collection, owner) = (self.m.name.as_str(), self.e.created_by.as_str());
        if self.m.is_singleton() {
            Action::EditSingleton { collection }
        } else {
            Action::Update { collection, owner }
        }
    }

    fn suggestion(&self, first: &Comment, passage: Option<&CommentPassage>) -> Option<CommentSuggestion> {
        let text = first.suggestion.clone()?;
        let fits = || {
            let (p, at) = (passage?, passage?.draft?);
            let says = self.data(true)?.get(first.field.as_ref()?)?.as_str()?;
            Some(says[bytes(says, at.from, at.to)?] == p.quote)
        };
        let fits = fits().unwrap_or(false);
        Some(CommentSuggestion {
            text,
            applied_at: first.applied_at.clone(),
            fits,
            can_apply: fits && first.resolved_at.is_none() && self.may_save(),
        })
    }

    fn show(&self, comments: Vec<Comment>, passage: Option<CommentPassage>) -> CommentThread {
        let first = &comments[0];
        let moderates = self.moderates();
        CommentThread {
            id: first.id.clone(),
            field: first.field.clone(),
            suggestion: self.suggestion(first, passage.as_ref()),
            passage,
            on: if first.on_draft {
                CommentsOn::Draft
            } else {
                CommentsOn::Published
            },
            rev: first.rev,
            resolved_at: first.resolved_at.clone(),
            resolved_by: first.resolved_by.clone().filter(|b| !b.is_empty()),
            resolved_by_name: first.resolved_by_name.clone(),
            can_resolve: self.may_resolve(first),
            can_delete: moderates,
            comments: comments
                .into_iter()
                .map(|c| {
                    let there = c.deleted_at.is_none();
                    let wrote = there && self.wrote(&c);
                    CommentItem {
                        body: there.then_some(c.body),
                        created_by: Some(c.created_by).filter(|b| !b.is_empty()),
                        by_name: c.by_name,
                        agent: c.agent,
                        created_at: c.created_at,
                        edited_at: c.edited_at,
                        deleted: !there,
                        can_edit: wrote,
                        can_delete: wrote || (there && moderates),
                        mentions: c.mentions.into_iter().map(Person::from).collect(),
                        id: c.id,
                    }
                })
                .collect(),
        }
    }

    /// The thread as it is now, or `NotFound`.
    async fn thread(&self, id: &str) -> Result<CommentThread, ApiError> {
        let thread = self.state.store().comment_thread(&self.place(), id).await?;
        self.show_all(thread.into_iter().collect())
            .await?
            .pop()
            .ok_or_else(no_comment)
    }

    fn about(&self, on_draft: bool) -> Place<'_> {
        Place {
            state: self.state,
            model: self.m,
            on_draft,
        }
    }

    async fn people(&self, query: Option<&str>) -> Result<Json<PersonList>, ApiError> {
        self.access.require(Action::Comment {
            collection: &self.m.name,
        })?;
        let (mut text, mut on) = (String::new(), None);
        for (k, v) in pairs(query)? {
            match (k.as_str(), v.as_str()) {
                ("q", _) => text = v,
                ("on", "draft") => on = Some(CommentsOn::Draft),
                ("on", "published") => on = Some(CommentsOn::Published),
                ("on", _) => return Err(ApiError::bad_request("`on` is draft or published")),
                _ => {}
            }
        }
        let on_draft = match on {
            _ if !self.access.sees_drafts() => false,
            Some(on) => on == CommentsOn::Draft,
            None => self.on_draft(None)?,
        };
        let found = self.about(on_draft).people(&text, &self.access.id).await?;
        Ok(Json(PersonList {
            items: found.into_iter().map(Person::from).collect(),
        }))
    }

    fn tell(&self, first: &Comment) {
        self.state.comment_changed(CommentChange {
            place: self.place(),
            thread: first.thread_id.clone(),
            on_draft: first.on_draft,
        });
    }

    fn check_text(&self, body: &str) -> Result<(), ApiError> {
        let validator = SchemaValidator::new(&self.rules.schema()).map_err(ApiError::internal)?;
        let mut errors = validator.errors(&json!(body), "/body");
        // What stands there may be long, and need not be said again.
        for e in &mut errors {
            e.message = match e.code.as_deref() {
                Some("maxLength") => format!("longer than {} characters", self.rules.max_length),
                Some("pattern") if self.rules.pattern.is_some() => {
                    "not of the form that comments need here (`x-cms-comments` of the content type)".into()
                }
                _ => "a comment needs a text".into(),
            };
        }
        errors.dedup();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(ApiError::validation(errors))
        }
    }

    async fn list(&self, query: Option<&str>) -> Result<Json<CommentList>, ApiError> {
        let (limit, resolved, after) = list_params(query)?;
        let page = self
            .state
            .store()
            .comments(&CommentQuery {
                place: self.place(),
                drafts: self.access.sees_drafts(),
                resolved,
                after,
                limit: limit + 1,
            })
            .await?;
        let mut items: Vec<CommentThread> = self.show_all(page.threads).await?;
        let next = if items.len() > limit as usize {
            items.truncate(limit as usize);
            items.last().map(|t| t.id.clone())
        } else {
            None
        };
        Ok(Json(CommentList {
            items,
            next,
            open: page.open,
            resolved: page.resolved,
        }))
    }

    async fn add(&self, headers: &HeaderMap, bytes: &Bytes) -> Result<Response, ApiError> {
        self.access.require(Action::Comment {
            collection: &self.m.name,
        })?;
        let body: NewCommentBody = parse(headers, bytes)?;
        let new = self.prepare(body, hazel_cms_core::entry::new_id()).await?;
        let (id, thread) = (new.comment.id.clone(), new.comment.thread_id.clone());
        self.save(vec![new]).await?;
        let to = format!("{}/{id}", self.path());
        Ok((
            StatusCode::CREATED,
            [(header::LOCATION, self.state.url(&to))],
            Json(self.thread(&thread).await?),
        )
            .into_response())
    }

    /// Several comments at once: all of them are saved, or none.
    async fn review(&self, headers: &HeaderMap, bytes: &Bytes) -> Result<Response, ApiError> {
        self.access.require(Action::Comment {
            collection: &self.m.name,
        })?;
        let body: ReviewBody = parse(headers, bytes)?;
        if body.comments.is_empty() || body.comments.len() > MAX_REVIEW {
            return Err(ApiError::field(
                "/comments",
                format!("a review has 1 to {MAX_REVIEW} comments"),
            ));
        }
        // They are listed by their ids, so these have to be in the order of the review.
        let mut ids: Vec<String> = body.comments.iter().map(|_| hazel_cms_core::entry::new_id()).collect();
        ids.sort();
        let (mut all, mut errors) = (Vec::new(), Vec::new());
        for (i, (comment, id)) in body.comments.into_iter().zip(ids).enumerate() {
            match self.prepare(comment, id).await {
                Ok(new) => all.push(new),
                // Whatever is wrong is said at once, so that it can be put right at once.
                Err(e) => match e.field_errors() {
                    Some(of) => errors.extend(of.into_iter().map(|mut e| {
                        e.path = format!("/comments/{i}{}", e.path);
                        e
                    })),
                    None => return Err(e),
                },
            }
        }
        if !errors.is_empty() {
            return Err(ApiError::validation(errors));
        }
        // Who created the entry hears once that there is a review.
        let mut told = false;
        for n in &mut all {
            n.listeners
                .retain(|n| n.reason != NotifyReason::Thread || !std::mem::replace(&mut told, true));
        }
        let mut threads: Vec<String> = Vec::new();
        for n in &all {
            if !threads.contains(&n.comment.thread_id) {
                threads.push(n.comment.thread_id.clone());
            }
        }
        self.save(all).await?;
        let mut items = Vec::new();
        for id in threads {
            items.extend(self.state.store().comment_thread(&self.place(), &id).await?);
        }
        let items = self.show_all(items).await?;
        Ok((StatusCode::CREATED, Json(Review { items })).into_response())
    }

    /// Checks a new comment, and finds out who hears of it.
    async fn prepare(&self, body: NewCommentBody, id: String) -> Result<NewComment, ApiError> {
        self.check_text(&body.body)?;
        let mut comment = Comment {
            thread_id: id.clone(),
            id,
            collection: self.m.key().to_owned(),
            entry_id: self.e.id.clone(),
            locale: self.e.locale.clone(),
            field: None,
            passage: None,
            suggestion: None,
            applied_at: None,
            on_draft: false,
            rev: None,
            resolved_at: None,
            resolved_by: None,
            resolved_by_name: None,
            body: body.body,
            created_by: self.access.id.clone(),
            by_name: self.access.name.clone(),
            agent: self.access.via == Via::ApiKey,
            created_at: hazel_cms_core::time::now(),
            edited_at: None,
            deleted_at: None,
            mentions: Vec::new(),
        };
        let mut before = Vec::new();
        let mut first = comment.clone();
        if let Some(thread) = &body.thread {
            let only_new = "only for a new thread, not for an answer";
            if body.field.is_some() {
                return Err(ApiError::field("/field", only_new));
            }
            if body.passage.is_some() {
                return Err(ApiError::field("/passage", only_new));
            }
            if body.suggestion.is_some() {
                return Err(ApiError::field("/suggestion", only_new));
            }
            if body.on.is_some() {
                return Err(ApiError::field("/on", only_new));
            }
            let gone = || ApiError::coded_field("/thread", "not_found", "no such thread on this entry");
            let (found, _) = self.find(thread).await.map_err(|_| gone())?;
            if found[0].id != *thread {
                return Err(gone());
            }
            first = found[0].clone();
            before = found;
            comment.thread_id.clone_from(thread);
        } else {
            if let Some(f) = &body.field
                && self.m.field(f).is_none()
            {
                return Err(ApiError::coded_field(
                    "/field",
                    "not_found",
                    format!("`{}` has no field `{f}`", self.m.name),
                ));
            }
            comment.on_draft = self.on_draft(body.on)?;
            if let Some(p) = &body.passage {
                comment.passage = Some(self.new_passage(p, body.field.as_deref(), comment.on_draft)?);
            }
            if let Some(text) = body.suggestion {
                let bad = |code, message: String| Err(ApiError::coded_field("/suggestion", code, message));
                match &comment.passage {
                    None => return bad("required", "needs the `passage` that it replaces".into()),
                    Some(p) if p.quote == text => return bad("same", "says what is there already".into()),
                    Some(_) if text.chars().count() > MAX_SUGGESTION => {
                        return bad("maxLength", format!("longer than {MAX_SUGGESTION} characters"));
                    }
                    Some(_) => comment.suggestion = Some(text),
                }
            }
            comment.field = body.field;
            comment.rev = if comment.on_draft {
                Some(self.e.rev)
            } else {
                self.e.published_rev
            };
            first.on_draft = comment.on_draft;
        }
        let place = self.about(first.on_draft);
        comment.mentions = place.mentioned(&body.mentions, &[]).await?;
        let listeners = place.listeners(&comment, &before, &self.e.created_by).await?;
        Ok(NewComment {
            first,
            answers: !before.is_empty(),
            comment,
            listeners,
        })
    }

    async fn save(&self, all: Vec<NewComment>) -> Result<(), ApiError> {
        if self.access.via == Via::ApiKey && !self.state.agent_comments().allows(&self.access.id, all.len()) {
            return Err(ApiError::plain(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_comments_at_once",
                format!("API keys write {AGENT_COMMENTS} comments an hour at most; try again later"),
            ));
        }
        let (mut comments, mut firsts, mut told) = (Vec::new(), Vec::new(), Vec::new());
        for n in all {
            told.extend(n.listeners.iter().map(|l| l.user.clone()));
            // Who answers has read the thread.
            if n.answers && !n.comment.agent {
                told.push(n.comment.created_by.clone());
            }
            firsts.push(n.first);
            comments.push((n.comment, n.listeners));
        }
        self.state
            .store()
            .add_comments(&comments, MAX_COMMENTS)
            .await
            .map_err(store_error)?;
        for first in &firsts {
            self.tell(first);
        }
        self.state.notified(told);
        if !self.m.is_scoped() {
            let comments: Vec<&Comment> = comments.iter().map(|(c, _)| c).collect();
            crate::webhooks::comments_added(self.state, &self.m.name, &comments).await;
        }
        Ok(())
    }

    fn new_passage(&self, p: &NewPassage, field: Option<&str>, on_draft: bool) -> Result<Passage, ApiError> {
        let bad = |code, message: &str| Err(ApiError::coded_field("/passage", code, message));
        if self.rules.pattern.is_some() {
            return bad(
                "pattern",
                "not stored here, where comments need a given form: put the words into the text of the comment",
            );
        }
        let Some(field) = field else {
            return bad("required", "needs the `field` that it is in");
        };
        if p.quote.trim().is_empty() {
            return Err(ApiError::field("/passage/quote", "needs the words it is about"));
        }
        if p.quote.chars().count() > MAX_QUOTE {
            let message = format!("longer than {MAX_QUOTE} characters");
            return Err(ApiError::coded_field("/passage/quote", "maxLength", message));
        }
        let text = self.data(on_draft).and_then(|d| d.get(field));
        let text = match text {
            None | Some(Value::Null) => "",
            Some(Value::String(s)) => s,
            Some(_) => return Err(ApiError::field("/field", "not a text, so it has no passages")),
        };
        match find(text, &p.quote, p.from) {
            Ok(at) => Ok(passage(text, &at)),
            Err(Missing::NotThere) => bad(
                "passage_not_found",
                "these words are not in the text as it is saved: quote them exactly, with their Markdown",
            ),
            Err(Missing::Which) => bad(
                "passage_ambiguous",
                "these words are in the text more than once: quote more of it, or say where they start (`from`)",
            ),
        }
    }

    fn path(&self) -> String {
        if self.m.is_singleton() {
            format!("/admin/api/singletons/{}/comments", self.m.name)
        } else {
            format!("{}/{}/comments", crate::spaces::entries_path(self.m), self.e.id)
        }
    }

    fn on_draft(&self, on: Option<CommentsOn>) -> Result<bool, ApiError> {
        if !self.access.sees_drafts() {
            return match on {
                Some(CommentsOn::Draft) => Err(ApiError::field("/on", "you only see what is published here")),
                _ => Ok(false),
            };
        }
        let published = self.e.published.is_some();
        match on {
            Some(CommentsOn::Published) if !published => Err(ApiError::coded_field(
                "/on",
                "not_published",
                "the entry is not published",
            )),
            Some(on) => Ok(on == CommentsOn::Draft),
            None => Ok(!published || self.e.has_unpublished_changes()),
        }
    }

    async fn change(&self, id: &str, headers: &HeaderMap, bytes: &Bytes) -> Result<Json<CommentThread>, ApiError> {
        self.access.require(Action::Comment {
            collection: &self.m.name,
        })?;
        let (thread, at) = self.find(id).await?;
        let (first, comment) = (&thread[0], &thread[at]);
        let body: EditCommentBody = parse(headers, bytes)?;
        let now = hazel_cms_core::time::now();
        match (body.body, body.resolved) {
            (Some(text), None) => {
                if comment.deleted_at.is_some() {
                    return Err(no_comment());
                }
                if !self.wrote(comment) {
                    return Err(ApiError::forbidden(
                        "forbidden",
                        "only who wrote a comment can change it",
                    ));
                }
                self.check_text(&text)?;
                let mentions = match &body.mentions {
                    Some(ids) => Some(self.about(first.on_draft).mentioned(ids, &comment.mentions).await?),
                    None => None,
                };
                if text != comment.body || mentions.as_ref().is_some_and(|m| *m != comment.mentions) {
                    let own = |id: &str| id == comment.created_by && !comment.agent;
                    let new = mentions.iter().flatten().filter(|m| !comment.mentions.contains(m));
                    let notify: Vec<Notify> = new
                        .filter(|m| !own(&m.id))
                        .map(|m| Notify {
                            user: m.id.clone(),
                            reason: NotifyReason::Mention,
                        })
                        .collect();
                    let edit = CommentEdit {
                        body: &text,
                        mentions: mentions.as_deref(),
                        notify: &notify,
                        at: &now,
                    };
                    let gone = self.state.store().edit_comment(id, &edit).await.map_err(store_error)?;
                    self.state
                        .notified(gone.into_iter().chain(notify.into_iter().map(|n| n.user)));
                }
            }
            (None, Some(_)) if body.mentions.is_some() => {
                return Err(ApiError::field("/mentions", "only with `body`"));
            }
            (None, Some(resolved)) => {
                if !self.may_resolve(first) {
                    return Err(ApiError::forbidden(
                        "forbidden",
                        "only who started the thread and who may save the entry can resolve it or open it again",
                    ));
                }
                let by = CommentWriter {
                    id: self.access.id.clone(),
                    name: self.access.name.clone(),
                };
                self.state
                    .store()
                    .resolve_comments(&first.id, resolved.then_some(&by), &now)
                    .await
                    .map_err(store_error)?;
            }
            _ => return Err(ApiError::field("", "either `body` or `resolved`")),
        }
        self.tell(first);
        Ok(Json(self.thread(&first.id).await?))
    }

    /// Puts what the thread suggests into the draft, as a new version, and resolves the thread.
    async fn apply(mut self, id: &str) -> Result<Json<CommentThread>, ApiError> {
        let (thread, _) = self.find(id).await?;
        let first = thread[0].clone();
        self.access.require(self.saving())?;
        let thread = self.thread(&first.id).await?;
        let conflict = |code, message: &str| Err(ApiError::plain(StatusCode::CONFLICT, code, message));
        let (Some(suggestion), Some(passage), Some(field)) = (thread.suggestion, thread.passage, thread.field) else {
            return conflict("no_suggestion", "this comment suggests no change");
        };
        if first.resolved_at.is_some() {
            return conflict(
                "resolved",
                "this thread is resolved; open it again to apply what it suggests",
            );
        }
        let says = self.e.data.get(&field).and_then(Value::as_str).unwrap_or_default();
        let at = passage
            .draft
            .filter(|_| suggestion.fits)
            .and_then(|at| bytes(says, at.from, at.to));
        let Some(at) = at else {
            return conflict("passage_changed", "the words that it replaces have changed since");
        };
        let mut text = says.to_owned();
        text.replace_range(at, &suggestion.text);
        let mut data = self.e.data.clone();
        data.insert(field, Value::String(text));
        if self.m.is_singleton() {
            let (rev, locale) = (Some(self.e.rev), self.e.locale.clone());
            (self.e, _) = save_singleton(self.state, self.access, self.m, &locale, rev, data, None, false).await?;
        } else {
            let save = Save {
                data,
                parent_id: None,
                page_type: None,
                message: None,
                // The words are theirs.
                also_by: (first.by_name.clone())
                    .filter(|_| first.created_by != self.access.id || first.agent)
                    .into_iter()
                    .collect(),
                publish: false,
            };
            self.e = save_draft(self.state, self.access, self.m, &self.e, save).await?;
        }
        let by = CommentWriter {
            id: self.access.id.clone(),
            name: self.access.name.clone(),
        };
        self.state
            .store()
            .comment_applied(&first.id, &by, &hazel_cms_core::time::now())
            .await
            .map_err(store_error)?;
        self.tell(&first);
        Ok(Json(self.thread(&first.id).await?))
    }

    async fn delete(&self, id: &str, query: Option<&str>) -> Result<StatusCode, ApiError> {
        self.access.require(Action::Comment {
            collection: &self.m.name,
        })?;
        let whole = whole_thread(query)?;
        let (thread, at) = self.find(id).await?;
        let (first, comment) = (&thread[0], &thread[at]);
        let moderates = self.moderates();
        let store = self.state.store();
        if whole {
            if !moderates {
                return Err(ApiError::forbidden(
                    "forbidden",
                    "only who may publish the entry can delete a whole thread",
                ));
            }
            let told = store.delete_comment_thread(&first.id).await.map_err(store_error)?;
            self.state.notified(told);
        } else {
            if comment.deleted_at.is_some() {
                return Err(no_comment());
            }
            if !moderates && !self.wrote(comment) {
                return Err(ApiError::forbidden(
                    "forbidden",
                    "only who wrote a comment and who may publish the entry can delete it",
                ));
            }
            let now = hazel_cms_core::time::now();
            let told = store.delete_comment(id, &now).await.map_err(store_error)?;
            self.state.notified(told);
        }
        self.tell(first);
        if whole || !self.wrote(comment) {
            let detail = json!({ "comment": id, "thread": whole });
            self.state
                .audit(
                    &self.access.id,
                    "comment.delete",
                    Some(&self.m.name),
                    Some(&self.e.id),
                    Some(detail),
                )
                .await;
        }
        Ok(StatusCode::NO_CONTENT)
    }
}

fn no_comment() -> ApiError {
    ApiError::not_found("no such comment")
}

fn store_error(e: StoreError) -> ApiError {
    match e {
        StoreError::NotFound => no_comment(),
        e => e.into(),
    }
}

fn parse<T: serde::de::DeserializeOwned>(headers: &HeaderMap, bytes: &Bytes) -> Result<T, ApiError> {
    serde_json::from_value(json_body(headers, bytes)?)
        .map_err(|e| ApiError::validation(vec![FieldError::new("", e.to_string())]))
}

type Pairs = Vec<(String, String)>;

fn pairs(query: Option<&str>) -> Result<Pairs, ApiError> {
    serde_urlencoded::from_str(query.unwrap_or("")).map_err(|_| ApiError::bad_request("malformed query string"))
}

/// The limit, whether only resolved (or only open) ones, and after which.
fn list_params(query: Option<&str>) -> Result<(u32, Option<bool>, Option<String>), ApiError> {
    let (mut limit, mut resolved, mut after) = (DEFAULT_LIMIT, None, None);
    for (k, v) in pairs(query)? {
        match k.as_str() {
            "limit" => {
                limit = v.parse().ok().filter(|n| (1..=MAX_LIMIT).contains(n)).ok_or_else(|| {
                    ApiError::bad_request(format!("`limit` must be a whole number from 1 to {MAX_LIMIT}"))
                })?;
            }
            "state" => {
                resolved = match v.as_str() {
                    "all" => None,
                    "open" => Some(false),
                    "resolved" => Some(true),
                    _ => return Err(ApiError::bad_request("`state` is open, resolved or all")),
                }
            }
            "after" => after = Some(v),
            _ => {}
        }
    }
    Ok((limit, resolved, after))
}

fn whole_thread(query: Option<&str>) -> Result<bool, ApiError> {
    let mut whole = false;
    for (k, v) in pairs(query)? {
        if k == "thread" {
            whole = match v.as_str() {
                "true" => true,
                "false" => false,
                _ => return Err(ApiError::bad_request("`thread` is true or false")),
            };
        }
    }
    Ok(whole)
}

pub async fn list_entry_comments(
    State(state): State<AppState>,
    access: Access,
    Path((name, id)): Path<(String, String)>,
    lp: LocaleParams,
    RawQuery(query): RawQuery,
) -> Result<Json<CommentList>, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    let target = Target::entry(&state, &access, &api.model, &id, &lp).await?;
    target.list(query.as_deref()).await
}

pub async fn add_entry_comment(
    State(state): State<AppState>,
    access: Access,
    Path((name, id)): Path<(String, String)>,
    lp: LocaleParams,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    let target = Target::entry(&state, &access, &api.model, &id, &lp).await?;
    target.add(&headers, &bytes).await
}

pub async fn review_entry(
    State(state): State<AppState>,
    access: Access,
    Path((name, id)): Path<(String, String)>,
    lp: LocaleParams,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    let target = Target::entry(&state, &access, &api.model, &id, &lp).await?;
    target.review(&headers, &bytes).await
}

pub async fn update_entry_comment(
    State(state): State<AppState>,
    access: Access,
    Path((name, id, comment)): Path<(String, String, String)>,
    lp: LocaleParams,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Json<CommentThread>, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    let target = Target::entry(&state, &access, &api.model, &id, &lp).await?;
    target.change(&comment, &headers, &bytes).await
}

pub async fn apply_entry_comment(
    State(state): State<AppState>,
    access: Access,
    Path((name, id, comment)): Path<(String, String, String)>,
    lp: LocaleParams,
) -> Result<Json<CommentThread>, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    let target = Target::entry(&state, &access, &api.model, &id, &lp).await?;
    target.apply(&comment).await
}

pub async fn delete_entry_comment(
    State(state): State<AppState>,
    access: Access,
    Path((name, id, comment)): Path<(String, String, String)>,
    lp: LocaleParams,
    RawQuery(query): RawQuery,
) -> Result<StatusCode, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    let target = Target::entry(&state, &access, &api.model, &id, &lp).await?;
    target.delete(&comment, query.as_deref()).await
}

pub async fn list_singleton_comments(
    State(state): State<AppState>,
    access: Access,
    Path(name): Path<String>,
    lp: LocaleParams,
    RawQuery(query): RawQuery,
) -> Result<Json<CommentList>, ApiError> {
    let api = singleton_api(&state, &name)?;
    let target = Target::singleton(&state, &access, &api.model, &lp).await?;
    target.list(query.as_deref()).await
}

pub async fn add_singleton_comment(
    State(state): State<AppState>,
    access: Access,
    Path(name): Path<String>,
    lp: LocaleParams,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response, ApiError> {
    let api = singleton_api(&state, &name)?;
    let target = Target::singleton(&state, &access, &api.model, &lp).await?;
    target.add(&headers, &bytes).await
}

pub async fn review_singleton(
    State(state): State<AppState>,
    access: Access,
    Path(name): Path<String>,
    lp: LocaleParams,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response, ApiError> {
    let api = singleton_api(&state, &name)?;
    let target = Target::singleton(&state, &access, &api.model, &lp).await?;
    target.review(&headers, &bytes).await
}

pub async fn update_singleton_comment(
    State(state): State<AppState>,
    access: Access,
    Path((name, comment)): Path<(String, String)>,
    lp: LocaleParams,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Json<CommentThread>, ApiError> {
    let api = singleton_api(&state, &name)?;
    let target = Target::singleton(&state, &access, &api.model, &lp).await?;
    target.change(&comment, &headers, &bytes).await
}

pub async fn apply_singleton_comment(
    State(state): State<AppState>,
    access: Access,
    Path((name, comment)): Path<(String, String)>,
    lp: LocaleParams,
) -> Result<Json<CommentThread>, ApiError> {
    let api = singleton_api(&state, &name)?;
    let target = Target::singleton(&state, &access, &api.model, &lp).await?;
    target.apply(&comment).await
}

pub async fn delete_singleton_comment(
    State(state): State<AppState>,
    access: Access,
    Path((name, comment)): Path<(String, String)>,
    lp: LocaleParams,
    RawQuery(query): RawQuery,
) -> Result<StatusCode, ApiError> {
    let api = singleton_api(&state, &name)?;
    let target = Target::singleton(&state, &access, &api.model, &lp).await?;
    target.delete(&comment, query.as_deref()).await
}

pub async fn mentionable_on_entry(
    State(state): State<AppState>,
    access: Access,
    Path((name, id)): Path<(String, String)>,
    lp: LocaleParams,
    RawQuery(query): RawQuery,
) -> Result<Json<PersonList>, ApiError> {
    let api = collection_api(&state, &access, &name)?;
    let target = Target::entry(&state, &access, &api.model, &id, &lp).await?;
    target.people(query.as_deref()).await
}

pub async fn mentionable_on_singleton(
    State(state): State<AppState>,
    access: Access,
    Path(name): Path<String>,
    lp: LocaleParams,
    RawQuery(query): RawQuery,
) -> Result<Json<PersonList>, ApiError> {
    let api = singleton_api(&state, &name)?;
    let target = Target::singleton(&state, &access, &api.model, &lp).await?;
    target.people(query.as_deref()).await
}

/// What the admin event stream says about it.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = CommentEvent)]
pub struct CommentEventBody {
    pub collection: String,
    /// The entry.
    pub id: String,
    /// Localized models: the language. Left out otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    /// The thread, which may be gone.
    pub thread: String,
}

impl CommentEventBody {
    pub(crate) fn of(c: &CommentChange, collection: &str) -> Value {
        let body = Self {
            collection: collection.to_owned(),
            id: c.place.entry_id.clone(),
            locale: Some(c.place.locale.clone()).filter(|l| !l.is_empty()),
            thread: c.thread.clone(),
        };
        serde_json::to_value(body).expect("event serializes")
    }
}
