//! OpenAPI 3.1 specs for both APIs, built at runtime because the collections come from models.
//!
//! The fixed parts (error shapes, the models endpoints) are Rust types and handlers annotated
//! with utoipa. The collection parts are generated from each model's JSON Schema, which
//! OpenAPI 3.1 accepts as is; `x-cms-*` keywords pass through.

use std::collections::BTreeMap;

use hazel_cms_core::model::pascal_case;
use hazel_cms_core::{CommentRules, Model, ModelKind, Models, PageType, blocks};
use serde_json::{Map, Value, json};
use utoipa::OpenApi;

use crate::admin::{ModelInfo, ModelList};
use crate::admin_auth::{
    ApiKeyBody, ApiKeyCreate, ApiKeyCreated, ApiKeyList, AuditEntryBody, AuditList, MeBody, RoleName, UserBody,
    UserList, UserUpdate,
};
use crate::auth::AuthConfig;
use crate::error::{ConflictBody, ErrorBody, FieldErrorBody, UnauthenticatedBody, ValidationErrorBody};
use crate::events::ContentEventBody;
use crate::listing::MAX_LIMIT;
use crate::media::{MediaBody, MediaInUseBody, MediaList, MediaUpdate, MediaUpload, MediaUsage, MediaUseBody};
use crate::related;

#[derive(OpenApi)]
#[openapi(
    paths(crate::public::openapi, crate::events::public_events, crate::media::public_media),
    components(schemas(
        ErrorBody,
        ContentEventBody,
        MediaBody,
        crate::tree::TreeNodeBody,
        crate::tree::TreeBody,
        crate::tree::Breadcrumb,
        crate::wiki::LinkInfo,
        crate::wiki::BacklinkBody,
        crate::wiki::BacklinkList,
        crate::wiki::SearchResultBody,
        crate::wiki::SearchResults,
        crate::wiki::SnippetBody,
        crate::wiki::SnippetPartBody
    ))
)]
struct PublicFixed;

#[derive(OpenApi)]
#[openapi(
    paths(
        crate::admin::openapi,
        crate::admin::list_models,
        crate::admin::get_model,
        crate::content_types::put_model,
        crate::locales::put_locales,
        crate::content_types::delete_model,
        crate::content_types::model_file,
        crate::admin_auth::me,
        crate::admin_auth::list_users,
        crate::admin_auth::update_user,
        crate::admin_auth::delete_user,
        crate::admin_auth::list_api_keys,
        crate::admin_auth::create_api_key,
        crate::admin_auth::revoke_api_key,
        crate::admin_auth::list_audit,
        crate::events::admin_events,
        crate::changes::list_changes,
        crate::notifications::list_notifications,
        crate::notifications::mark_read,
        crate::media::upload_media,
        crate::uploads::start_upload,
        crate::uploads::get_upload,
        crate::uploads::send_upload_part,
        crate::uploads::finish_upload,
        crate::uploads::cancel_upload,
        crate::media::list_media,
        crate::media::get_media,
        crate::media::update_media,
        crate::media::delete_media,
        crate::media::media_usage,
        crate::webhooks::list_webhooks,
        crate::webhooks::create_webhook,
        crate::webhooks::get_webhook,
        crate::webhooks::update_webhook,
        crate::webhooks::delete_webhook,
        crate::webhooks::rotate_secret,
        crate::webhooks::list_deliveries,
        crate::webhooks::test_webhook,
        crate::webhooks::retry_delivery,
        crate::wiki::admin_backlinks,
        crate::wiki::admin_search,
        crate::wiki::admin_linked,
        crate::spaces::list_spaces,
        crate::spaces::create_space,
        crate::spaces::get_space,
        crate::spaces::update_space,
        crate::spaces::delete_space,
        crate::spaces::list_members,
        crate::spaces::add_space_member,
        crate::spaces::update_member,
        crate::spaces::remove_space_member,
    ),
    components(schemas(
        ErrorBody,
        FieldErrorBody,
        ValidationErrorBody,
        ConflictBody,
        UnauthenticatedBody,
        ModelInfo,
        ModelList,
        crate::locales::Locales,
        crate::content_types::ModelChange,
        crate::content_types::Migrate,
        MeBody,
        UserBody,
        UserList,
        UserUpdate,
        RoleName,
        ApiKeyBody,
        ApiKeyList,
        ApiKeyCreate,
        ApiKeyCreated,
        AuditEntryBody,
        AuditList,
        crate::changes::ChangeBody,
        crate::changes::ChangeList,
        ContentEventBody,
        MediaBody,
        MediaList,
        MediaUseBody,
        MediaUsage,
        MediaInUseBody,
        MediaUpload,
        crate::uploads::UploadStart,
        crate::uploads::UploadBody,
        crate::uploads::UploadConflictBody,
        MediaUpdate,
        crate::webhooks::WebhookBody,
        crate::webhooks::WebhookList,
        crate::webhooks::WebhookCreate,
        crate::webhooks::WebhookUpdate,
        crate::webhooks::WebhookCreated,
        crate::webhooks::DeliveryBody,
        crate::webhooks::DeliveryList,
        crate::webhooks::WebhookPayload,
        crate::webhooks::WebhookEvent,
        crate::transfer::ImportBody,
        crate::transfer::ImportedEntryBody,
        crate::transfer::ImportChangeName,
        crate::transfer::ImportProblemBody,
        crate::transfer::ImportUpload,
        crate::tree::AdminTreeNodeBody,
        crate::tree::AdminTreeBody,
        crate::wiki::AdminBacklinkBody,
        crate::wiki::AdminBacklinkList,
        crate::wiki::AdminLinkedList,
        crate::wiki::AdminSearchResultBody,
        crate::wiki::AdminSearchResults,
        crate::wiki::SnippetBody,
        crate::wiki::SnippetPartBody,
        crate::admin::EntryLinkedBody,
        crate::trash::TrashItem,
        crate::trash::TrashList,
        crate::trash::RestoreBody,
        crate::comments::CommentsOn,
        crate::comments::CommentItem,
        crate::comments::CommentThread,
        crate::comments::CommentPassage,
        crate::comments::CommentSpan,
        crate::comments::CommentSuggestion,
        crate::comments::NewPassage,
        crate::comments::CommentList,
        crate::comments::Review,
        crate::comments::NewCommentBody,
        crate::comments::EditCommentBody,
        crate::comments::CommentEventBody,
        crate::notifications::Person,
        crate::notifications::PersonList,
        crate::notifications::Reason,
        crate::notifications::NotificationSpace,
        crate::notifications::NotificationComment,
        crate::notifications::NotificationBody,
        crate::notifications::NotificationList,
        crate::notifications::NotificationsRead,
        crate::spaces::SpaceBody,
        crate::spaces::SpaceSize,
        crate::spaces::SpaceList,
        crate::spaces::SpaceWrite,
        crate::spaces::SpaceRoleName,
        crate::spaces::MemberBody,
        crate::spaces::MemberList,
        crate::spaces::MemberAdd,
        crate::spaces::MemberUpdate,
        crate::spaces::SpaceNotEmptyBody,
    ))
)]
struct AdminFixed;

fn schema_ref(name: &str) -> Value {
    json!({ "$ref": format!("#/components/schemas/{name}") })
}

fn json_content(schema: Value) -> Value {
    json!({ "application/json": { "schema": schema } })
}

/// The model's data schema, self-contained, for validating request bodies: the compiled schema
/// without `$schema`, blocks checked item by item ([`blocks::for_validation`]).
pub fn inline_data(m: &Model) -> Value {
    let mut s = blocks::for_validation(&m.schema);
    if let Value::Object(o) = &mut s {
        o.remove("$schema");
    }
    s
}

/// The data schema of page type `ty`, or of the whole model. A blocks field's items refer to
/// the field's union of kinds (see [`block_components`]).
fn data_of(m: &Model, ty: Option<&PageType>) -> Value {
    let mut s = ty.map_or_else(|| m.schema.clone(), |t| t.schema.clone());
    if let Value::Object(o) = &mut s {
        o.remove("$schema");
        if let Some(Value::Object(props)) = o.get_mut("properties") {
            for (name, p) in props.iter_mut() {
                if blocks::kinds(p).is_some() && blocks::is_blocks(p) {
                    p["items"] = schema_ref(&block_union_name(m, "", name));
                }
            }
        }
    }
    s
}

/// `{T}{Field}Block`: the union of a blocks field's kinds. `view` sets a second set of them apart
/// in the same spec (`Page`: as published), and is empty for the first.
fn block_union_name(m: &Model, view: &str, field: &str) -> String {
    format!("{}{view}{}Block", m.type_name(), pascal_case(field))
}

/// `{T}{Field}{Kind}Block`: one kind of item of a blocks field.
fn block_kind_name(m: &Model, view: &str, field: &str, kind: &str) -> String {
    format!(
        "{}{view}{}{}Block",
        m.type_name(),
        pascal_case(field),
        pascal_case(kind)
    )
}

/// Registers, for each blocks field, a schema per kind and their union, a `oneOf` with a
/// discriminator on `type` (sinter narrows an item by `item.type == 'hero'`). In the public API a
/// relation in an item may be dropped (unpublished target), so none is required there.
fn block_components(schemas: &mut Value, m: &Model, view: &str, public: bool) {
    for f in m.blocks_fields() {
        let Some(kinds) = blocks::kinds(&f.schema) else {
            continue;
        };
        let mut refs = Vec::new();
        let mut mapping = Map::new();
        for k in kinds {
            let name = block_kind_name(m, view, &f.name, k.name);
            let mut s = k.schema.clone();
            if public {
                let relations: Vec<String> = k
                    .fields()
                    .filter(|(_, s)| {
                        [Some(*s), s.get("items")]
                            .into_iter()
                            .flatten()
                            .any(|x| x.get("x-cms-relation").is_some())
                    })
                    .map(|(n, _)| n.to_owned())
                    .collect();
                if let Some(Value::Array(req)) = s.get_mut("required") {
                    req.retain(|r| !r.as_str().is_some_and(|r| relations.iter().any(|x| x == r)));
                }
            }
            mapping.insert(k.name.to_owned(), json!(format!("#/components/schemas/{name}")));
            refs.push(schema_ref(&name));
            schemas[name] = s;
        }
        schemas[block_union_name(m, view, &f.name)] = json!({
            "oneOf": refs,
            "discriminator": { "propertyName": blocks::KIND_KEY, "mapping": mapping },
        });
    }
}

/// The data of a published entry: relations to unpublished entries are dropped, so relation
/// fields are never required.
fn public_data(m: &Model, ty: Option<&PageType>) -> Value {
    let mut s = data_of(m, ty);
    let relations: Vec<&str> = m.relation_targets().into_iter().map(|(f, _)| f).collect();
    if let Some(Value::Array(req)) = s.get_mut("required") {
        req.retain(|f| !f.as_str().is_some_and(|f| relations.contains(&f)));
    }
    s
}

/// [`public_data`] in the admin spec, beside the schemas of the draft: its blocks are the ones of
/// the view `Page`.
fn page_data(m: &Model, ty: Option<&PageType>) -> Value {
    let mut s = public_data(m, ty);
    for f in m.blocks_fields() {
        if let Some(p) = s["properties"].get_mut(&f.name) {
            p["items"] = schema_ref(&block_union_name(m, "Page", &f.name));
        }
    }
    s
}

/// The data schema with nothing required, for list items that `fields` may trim.
fn partial_data(m: &Model, ty: Option<&PageType>) -> Value {
    let mut s = data_of(m, ty);
    if let Value::Object(o) = &mut s {
        o.remove("required");
        o.insert(
            "description".into(),
            json!("The entry data. With `fields`, only the named fields."),
        );
    }
    s
}

/// The data of a PATCH, self-contained (for validating requests).
pub fn patch_data(m: &Model) -> Value {
    patch_of(inline_data(m))
}

/// The data of a PATCH: any subset of fields, where `null` removes a field.
fn patch_of(mut s: Value) -> Value {
    if let Value::Object(o) = &mut s {
        o.remove("required");
        if let Some(Value::Object(props)) = o.get_mut("properties") {
            for (_, p) in props.iter_mut() {
                if blocks::is_blocks(p) {
                    // Not an `anyOf`, so an item's errors still point at its field.
                    p["type"] = json!(["array", "null"]);
                } else {
                    *p = json!({ "anyOf": [p.clone(), { "type": "null" }] });
                }
            }
        }
    }
    s
}

/// The component name of a data schema: `{T}{kind}`, or `{T}{Type}{kind}` for a page type.
fn data_name(m: &Model, ty: Option<&PageType>, kind: &str) -> String {
    match ty {
        None => format!("{}{kind}", m.type_name()),
        Some(t) => format!("{}{}{kind}", m.type_name(), t.type_name()),
    }
}

/// Registers a data schema per page type under [`data_name`] (nothing for a model without types).
fn type_data(schemas: &mut Value, m: &Model, kind: &str, make: impl Fn(&Model, Option<&PageType>) -> Value) {
    for t in &m.types {
        schemas[data_name(m, Some(t), kind)] = make(m, Some(t));
    }
}

/// An entry schema: `make` once, or for a model with page types, once per type as a `oneOf`
/// told apart by `type` (so `doc.type` narrows `doc.data`).
fn by_type(m: &Model, make: impl Fn(Option<&PageType>) -> Value) -> Value {
    if !m.has_types() {
        return make(None);
    }
    let variants: Vec<Value> = m
        .types
        .iter()
        .map(|t| {
            let mut v = make(Some(t));
            v["properties"]["type"] = json!({ "type": "string", "const": t.name, "description": t.label });
            if let Some(r) = v["required"].as_array_mut() {
                r.push(json!("type"));
            }
            v
        })
        .collect();
    json!({ "oneOf": variants })
}

fn message_schema() -> Value {
    json!({ "type": "string", "maxLength": 500, "description": "An edit summary, kept with the revision." })
}

/// `type` in a request body, for a tree with page types.
fn type_schema(m: &Model, what: &str) -> Value {
    let names: Vec<&str> = m.types.iter().map(|t| t.name.as_str()).collect();
    json!({ "type": "string", "enum": names, "description": what })
}

pub fn create_body_schema(m: &Model, data: Value) -> Value {
    let mut props = Map::new();
    props.insert("data".into(), data);
    props.insert("message".into(), message_schema());
    if m.has_types() {
        props.insert(
            "type".into(),
            type_schema(m, "The page type. Without it, the model's default type."),
        );
    }
    if m.is_tree() {
        props.insert(
            "parent_id".into(),
            json!({ "type": ["string", "null"], "description": "The parent page, or null for a top-level page." }),
        );
    }
    json!({
        "type": "object",
        "required": ["data"],
        "properties": props,
        "additionalProperties": false,
    })
}

pub fn patch_body_schema(m: &Model, data: Value) -> Value {
    let mut props = Map::new();
    props.insert("data".into(), data);
    props.insert("message".into(), message_schema());
    if m.has_types() {
        props.insert(
            "type".into(),
            type_schema(
                m,
                "Changes the page type. Fields the new type does not have are dropped.",
            ),
        );
    }
    if m.is_tree() {
        props.insert(
            "parent_id".into(),
            json!({ "type": ["string", "null"], "description": "Moves the page below another one, or to the top level with null." }),
        );
    }
    json!({ "type": "object", "properties": props, "additionalProperties": false })
}

pub fn put_body_schema(data: Value) -> Value {
    json!({
        "type": "object",
        "required": ["data"],
        "properties": { "data": data, "message": message_schema() },
        "additionalProperties": false,
    })
}

fn timestamp(nullable: bool) -> Value {
    if nullable {
        json!({ "type": ["string", "null"], "format": "date-time" })
    } else {
        json!({ "type": "string", "format": "date-time" })
    }
}

fn admin_entry_schema(m: &Model, data: Value) -> Value {
    let mut p = Map::new();
    p.insert("id".into(), json!({ "type": "string" }));
    p.insert("collection".into(), json!({ "type": "string", "const": m.name }));
    if !m.is_singleton() {
        p.insert("slug".into(), json!({ "type": ["string", "null"] }));
    }
    p.insert(
        "status".into(),
        json!({ "type": "string", "enum": ["draft", "published", "archived"] }),
    );
    p.insert(
        "changed".into(),
        json!({ "type": "boolean", "description": "Whether the draft differs from the published copy." }),
    );
    if m.is_shareable() {
        p.insert("public".into(), public_flag());
    }
    p.insert(
        "rev".into(),
        json!({ "type": "integer", "description": "Revision of the draft. Send it as `If-Match` when saving." }),
    );
    if m.is_tree() {
        p.insert("parent_id".into(), json!({ "type": ["string", "null"] }));
        p.insert(
            "position".into(),
            json!({ "type": ["string", "null"], "description": "Sort key among siblings." }),
        );
        p.insert(
            "path".into(),
            json!({ "type": ["string", "null"], "description": "Slugs from the root, joined by `/`." }),
        );
    }
    p.insert("data".into(), data);
    p.insert("created_by".into(), json!({ "type": "string" }));
    p.insert("updated_by".into(), json!({ "type": "string" }));
    p.insert("created_at".into(), timestamp(false));
    p.insert("updated_at".into(), timestamp(false));
    p.insert("published_at".into(), timestamp(true));
    p.insert(
        "publish_at".into(),
        json!({ "type": ["string", "null"], "format": "date-time", "description": "A scheduled publish." }),
    );
    p.insert(
        "unpublish_at".into(),
        json!({ "type": ["string", "null"], "format": "date-time", "description": "A scheduled unpublish." }),
    );
    p.insert("schedule_failed".into(), schedule_failed_schema());
    let required: Vec<&String> = p.keys().collect();
    json!({ "type": "object", "required": required, "properties": p, "additionalProperties": false })
}

fn public_entry_schema(m: &Model, data: Value, single: bool) -> Value {
    with_view_schema(m, public_entry_schema_base(m, data, single))
}

fn public_flag() -> Value {
    json!({ "type": "boolean", "description": "Whether everyone can read what is published of it, and not only the people in the space." })
}

/// An entry of a space that was made public. It leaves out where the entry is.
fn shared_entry_schema(m: &Model, data: Value) -> Value {
    let mut s = public_entry_schema(m, data, false);
    let hidden = ["parent_id", "path"];
    if let Some(p) = s["properties"].as_object_mut() {
        p.retain(|k, _| !hidden.contains(&k.as_str()));
    }
    if let Some(r) = s["required"].as_array_mut() {
        r.retain(|k| !k.as_str().is_some_and(|k| hidden.contains(&k)));
    }
    s
}

/// Adds `links` and `md` ([`view_params`]) to the entry schema of a model with Markdown fields.
fn with_view_schema(m: &Model, mut s: Value) -> Value {
    if m.has_markdown() {
        let p = &mut s["properties"];
        p["links"] = json!({
            "type": "object",
            "description": "Every entry its Markdown fields link to, by id.",
            "additionalProperties": schema_ref("LinkInfo"),
        });
        let mut fields: Map<String, Value> = m
            .markdown_fields()
            .into_iter()
            .map(|f| (f.to_owned(), schema_ref("MdRoot")))
            .collect();
        // A blocks field: per item, its Markdown fields' trees, or null.
        for (field, _, sub) in m.block_markdown_fields() {
            let entry = fields.entry(field.to_owned()).or_insert_with(|| {
                json!({
                    "type": "array",
                    "description": "One entry per item: its Markdown fields as trees, or null when it has none.",
                    "items": { "type": ["object", "null"], "properties": {}, "additionalProperties": false },
                })
            });
            entry["items"]["properties"][sub] = schema_ref("MdRoot");
        }
        p["md"] = json!({
            "type": "object",
            "description": "With `md=tree`: the Markdown fields as parsed trees (sinter-markdown's `Root`), links rewritten like the Markdown.",
            "properties": fields,
            "additionalProperties": false,
        });
        if let Some(r) = s["required"].as_array_mut() {
            r.push(json!("links"));
        }
    }
    s
}

/// The component name of an entry of `m` in the `related` of another. In the admin spec (not `public`) the plain names are
/// the drafts', so there it is a kind of the view `Page`.
fn related_name(m: &Model, public: bool) -> String {
    format!("{}{}Related", m.type_name(), if public { "" } else { "Page" })
}

/// Adds `related` to the entry schema of a model with relations (through `oneOf`): per field the entries it points to.
fn with_related(models: &Models, m: &Model, public: bool, mut s: Value) -> Value {
    let relations = related::relations(models, m, public);
    if relations.is_empty() {
        return s;
    }
    if let Some(Value::Array(variants)) = s.get_mut("oneOf") {
        for v in variants.iter_mut() {
            *v = with_related(models, m, public, v.take());
        }
        return s;
    }
    let shape = |schema: &Value, target: &Model| {
        let one = schema_ref(&related_name(target, public));
        if schema.get("x-cms-relation").is_some() {
            one
        } else {
            json!({ "type": "array", "items": one })
        }
    };
    let mut fields = Map::new();
    for f in &m.fields {
        if let Some((_, _, t)) = relations.iter().find(|(name, sub, _)| *name == f.name && sub.is_none()) {
            fields.insert(f.name.clone(), shape(&f.schema, t));
        }
    }
    // A blocks field: per item, the entries of its relation fields, or null.
    for f in m.blocks_fields() {
        let mut subs: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
        for k in blocks::kinds(&f.schema).unwrap_or_default() {
            for (sub, schema) in k.fields() {
                let target = [Some(schema), schema.get("items")]
                    .into_iter()
                    .flatten()
                    .find_map(|s| s.get("x-cms-relation")?.as_str());
                let relation =
                    |r: &&related::Relation| r.0 == f.name && r.1 == Some(sub) && Some(r.2.name.as_str()) == target;
                if let Some((_, _, t)) = relations.iter().find(relation) {
                    let shape = shape(schema, t);
                    let shapes = subs.entry(sub).or_default();
                    if !shapes.contains(&shape) {
                        shapes.push(shape);
                    }
                }
            }
        }
        if subs.is_empty() {
            continue;
        }
        // Kinds of blocks may use one name for relations to different collections.
        let properties: Map<String, Value> = subs
            .into_iter()
            .map(|(sub, mut shapes)| {
                let shape = if shapes.len() == 1 {
                    shapes.remove(0)
                } else {
                    json!({ "anyOf": shapes })
                };
                (sub.to_owned(), shape)
            })
            .collect();
        fields.insert(
            f.name.clone(),
            json!({
                "type": "array",
                "description": "One entry per item: the entries its fields point to, or null when there are none.",
                "items": { "type": ["object", "null"], "properties": properties, "additionalProperties": false },
            }),
        );
    }
    s["properties"]["related"] = json!({
        "type": "object",
        "description": "With `related=`: the entries the named fields point to, as reading them one by one returns them. An entry that is not published, or that the caller may not read, is left out.",
        "properties": fields,
        "additionalProperties": false,
    });
    s
}

/// Registers what [`with_related`] refers to: an entry schema for each collection that `sources` relate to.
fn related_components<'a>(
    schemas: &mut Value,
    models: &Models,
    sources: impl Iterator<Item = &'a Model>,
    public: bool,
) {
    let (view, kind) = if public { ("", "Data") } else { ("Page", "PageData") };
    for m in sources {
        for (_, _, t) in related::relations(models, m, public) {
            let name = related_name(t, public);
            if schemas.get(&name).is_some() {
                continue;
            }
            // Public collections and trees have these already.
            let make = if public { public_data } else { page_data };
            block_components(schemas, t, view, true);
            schemas[data_name(t, None, kind)] = make(t, None);
            type_data(schemas, t, kind, make);
            schemas[&name] = by_type(t, |ty| {
                let data = schema_ref(&data_name(t, ty, kind));
                if public && t.is_scoped() {
                    shared_entry_schema(t, data)
                } else {
                    public_entry_schema(t, data, false)
                }
            });
        }
    }
}

/// `related=` for a model with relations.
fn related_param(models: &Models, m: &Model, public: bool) -> Option<Value> {
    let fields = related::related_fields(models, m, public);
    if fields.is_empty() {
        return None;
    }
    let alt = fields.iter().map(|f| regex_escape(f)).collect::<Vec<_>>().join("|");
    Some(json!({
        "name": "related",
        "in": "query",
        "description": format!("Comma-separated fields whose related entries to return in full, in `related`: {}.", fields.join(", ")),
        "schema": { "type": "string", "pattern": format!("^({alt})(,({alt}))*$") },
    }))
}

/// A page as `by-path` returns it to a signed-in person: published, plus what matters only to them.
fn page_schema(m: &Model, data: Value) -> Value {
    let mut s = public_entry_schema(m, data, true);
    s["properties"]["changed"] = json!({
        "type": "boolean",
        "description": "Whether the draft has changes since. Only for people who may edit the page.",
    });
    if m.is_shareable() {
        s["properties"]["public"] = public_flag();
        if let Some(r) = s["required"].as_array_mut() {
            r.push(json!("public"));
        }
    }
    s
}

/// The schema of a type for `components.schemas`.
fn component<T: utoipa::PartialSchema>() -> Value {
    serde_json::to_value(T::schema()).expect("a schema serializes")
}

fn public_entry_schema_base(m: &Model, data: Value, single: bool) -> Value {
    let mut p = Map::new();
    p.insert("id".into(), json!({ "type": "string" }));
    p.insert("collection".into(), json!({ "type": "string", "const": m.name }));
    if !m.is_singleton() {
        p.insert("slug".into(), json!({ "type": ["string", "null"] }));
    }
    p.insert(
        "rev".into(),
        json!({ "type": "integer", "description": "The revision that was published." }),
    );
    p.insert("published_at".into(), timestamp(false));
    if m.is_tree() {
        p.insert("parent_id".into(), json!({ "type": ["string", "null"] }));
        p.insert("path".into(), json!({ "type": "string" }));
        if single {
            p.insert(
                "breadcrumbs".into(),
                json!({
                    "type": "array",
                    "items": schema_ref("Breadcrumb"),
                    "description": "The published ancestors, root first.",
                }),
            );
        }
    }
    p.insert("data".into(), data);
    let mut s = json!({
        "type": "object",
        "required": p.keys().collect::<Vec<_>>(),
        "properties": p,
        "additionalProperties": false,
    });
    if single && !m.is_singleton() && (m.is_tree() || m.slug_field.is_some()) {
        s["properties"]["moved_from"] = json!({
            "type": "string",
            "description": "Only when the entry was asked for by an address it was published at before: that address. A site redirects to the current one.",
        });
    }
    s
}

/// An admin list item: the entry plus its own `cursor`.
fn list_item(mut entry: Value) -> Value {
    if let Some(Value::Array(variants)) = entry.get_mut("oneOf") {
        for v in variants.iter_mut() {
            *v = list_item(v.take());
        }
        return entry;
    }
    entry["properties"]["cursor"] = json!({
        "type": "string",
        "description": "The `cursor` for the page after this item.",
    });
    if let Some(r) = entry["required"].as_array_mut() {
        r.push(json!("cursor"));
    }
    entry
}

fn list_schema(item: Value) -> Value {
    json!({
        "type": "object",
        "required": ["items", "next"],
        "properties": {
            "items": { "type": "array", "items": item },
            "next": { "type": ["string", "null"], "description": "Pass as `cursor` for the next page; null on the last page." },
        },
        "additionalProperties": false,
    })
}

/// Adds `locale` and `locales` to the entry schemas of a localized model (through `oneOf`).
fn localize_entry(s: &mut Value, locales: &[String], admin: bool) {
    if let Some(Value::Array(variants)) = s.get_mut("oneOf") {
        for v in variants.iter_mut() {
            localize_entry(v, locales, admin);
        }
        return;
    }
    let Some(p) = s.get_mut("properties").and_then(Value::as_object_mut) else {
        return;
    };
    p.insert(
        "locale".into(),
        json!({ "type": "string", "enum": locales, "description": "The language of this version." }),
    );
    p.insert(
        "locales".into(),
        if admin {
            json!({ "type": "array", "items": schema_ref("VariantStatus"),
                    "description": "Every language this entry has, with its status." })
        } else {
            json!({ "type": "array", "items": { "type": "string", "enum": locales },
                    "description": "The languages this entry is published in." })
        },
    );
    if let Some(r) = s.get_mut("required").and_then(Value::as_array_mut) {
        r.push(json!("locale"));
        r.push(json!("locales"));
    }
}

/// `?locale=` (and on public reads and admin lists `?fallback=`) on every operation of a localized model, and
/// `locale`/`locales` in its entry schemas.
fn localize(spec_paths: &mut Value, schemas: &mut Value, models: &Models, locales: &[String], admin: bool) {
    for m in models
        .iter()
        .filter(|m| m.localized && (admin || m.public || m.is_shareable()))
    {
        let t = m.type_name();
        // A page by its path is shown as published, like in the public API.
        for (name, admin) in [
            (t.clone(), admin),
            (format!("{t}ListItem"), admin),
            (format!("{t}Page"), false),
            (related_name(m, true), false),
            (related_name(m, false), false),
        ] {
            if let Some(s) = schemas.get_mut(&name) {
                localize_entry(s, locales, admin);
            }
        }
        let bases = if admin {
            vec![
                format!("/admin/api/collections/{}/", m.name),
                format!("/admin/api/singletons/{}", m.name),
            ]
        } else {
            vec![format!("/api/v1/{}", m.name)]
        };
        let Some(paths) = spec_paths.as_object_mut() else {
            return;
        };
        for (path, item) in paths.iter_mut() {
            let own = bases.iter().any(|b| {
                path.starts_with(b.as_str())
                    && (b.ends_with('/') || path.len() == b.len() || path[b.len()..].starts_with('/'))
            });
            if !own
                || path.ends_with("/translations")
                || path.starts_with(&format!("/admin/api/collections/{}/trash", m.name))
            {
                continue;
            }
            let Some(ops) = item.as_object_mut() else { continue };
            for (method, op) in ops.iter_mut() {
                if method == "parameters" {
                    continue;
                }
                let mut extra = vec![json!({
                    "name": "locale", "in": "query",
                    "description": "The language version to use; the default language when left out.",
                    "schema": { "type": "string", "enum": locales },
                })];
                let list = path.ends_with("/entries");
                if method == "get" && (!admin || list || path.ends_with("/by-path")) {
                    extra.push(json!({
                        "name": "fallback", "in": "query",
                        "description": if admin && !list {
                            "`true` serves the default language where the page has no version in the requested one."
                        } else if admin {
                            "`true` lists the default language's version of entries missing in the requested one."
                        } else {
                            "`true` serves the default language where the requested one is not published."
                        },
                        "schema": { "type": "string", "enum": ["true", "false"] },
                    }));
                }
                match op.get_mut("parameters").and_then(Value::as_array_mut) {
                    Some(params) => params.extend(extra),
                    None => op["parameters"] = Value::Array(extra),
                }
                op["responses"]["400"] = resp_ref("BadRequest");
            }
        }
    }
}

/// `links=raw` and `md=tree` for a model with Markdown fields, or with relations to one, and `related=`.
fn view_params(models: &Models, m: &Model, public: bool) -> Vec<Value> {
    let related = related_param(models, m, public);
    let mut relations = related::relations(models, m, public).into_iter();
    if !m.has_markdown() && !relations.any(|(_, _, t)| t.has_markdown()) {
        return related.into_iter().collect();
    }
    let mut params = vec![
        json!({ "name": "links", "in": "query", "description": "`raw` keeps `entry:` links in Markdown as stored.", "schema": { "type": "string", "enum": ["raw"] } }),
        json!({ "name": "md", "in": "query", "description": "`tree` adds `md`: the Markdown fields as parsed trees.", "schema": { "type": "string", "enum": ["tree"] } }),
    ];
    params.extend(related);
    params
}

/// On every route that saves a draft.
fn publish_param() -> Value {
    json!({ "name": "publish", "in": "query", "description": "`true` also publishes what is saved, for those who may publish. If that is refused, nothing is saved.", "schema": { "type": "string", "enum": ["true", "false"] } })
}

fn force_param() -> Value {
    json!({ "name": "force", "in": "query", "description": "`true` deletes even when other entries link here.", "schema": { "type": "string", "enum": ["true", "false"] } })
}

/// 409 on delete: a stale `If-Match`, or entries that link here.
fn linked_conflict() -> Value {
    json!({
        "description": "Stale `If-Match` revision, or other entries link here (`entry_linked`, with `backlinks`).",
        "content": json_content(json!({ "oneOf": [schema_ref("ConflictBody"), schema_ref("EntryLinkedBody")] })),
    })
}

fn param_ref(name: &str) -> Value {
    json!({ "$ref": format!("#/components/parameters/{name}") })
}

fn resp_ref(name: &str) -> Value {
    json!({ "$ref": format!("#/components/responses/{name}") })
}

fn list_params(m: &Model, admin: bool) -> Vec<Value> {
    let mut params = vec![param_ref("Limit"), param_ref("Cursor")];
    params.push(json!({
        "name": "sort",
        "in": "query",
        "description": "Sort key; prefix `-` for descending. Lists are paginated by this key.",
        "schema": { "type": "string", "enum": m.sort_keys() },
    }));
    let names: Vec<String> = m.fields.iter().map(|f| regex_escape(&f.name)).collect();
    let alt = names.join("|");
    params.push(json!({
        "name": "fields",
        "in": "query",
        "description": "Comma-separated fields to include in `data`.",
        "schema": { "type": "string", "pattern": format!("^({alt})(,({alt}))*$") },
    }));
    if m.has_types() {
        let names: Vec<String> = m.types.iter().map(|t| regex_escape(&t.name)).collect();
        let alt = names.join("|");
        params.push(json!({
            "name": "type",
            "in": "query",
            "description": "Comma-separated page types to keep.",
            "schema": { "type": "string", "pattern": format!("^({alt})(,({alt}))*$") },
        }));
    }
    if admin {
        params.push(json!({
            "name": "links",
            "in": "query",
            "description": "`broken`: entries linking to an entry that no longer exists. `orphans`: entries nothing links to (tree roots left out).",
            "schema": { "type": "string", "enum": ["broken", "orphans"] },
        }));
        params.push(json!({
            "name": "status",
            "in": "query",
            "schema": { "type": "string", "enum": ["draft", "published"] },
        }));
        if let Some(t) = &m.title_field {
            params.push(json!({
                "name": "q",
                "in": "query",
                "description": format!("Only entries whose `{t}` contains this text, ignoring case."),
                "schema": { "type": "string" },
            }));
        }
    }
    for f in m.fields.iter().filter(|f| f.filterable()) {
        let kind = match &f.kind {
            hazel_cms_core::FieldKind::Array(k) => k.as_ref(),
            k => k,
        };
        let ty = match kind {
            hazel_cms_core::FieldKind::Integer => "integer",
            hazel_cms_core::FieldKind::Number => "number",
            hazel_cms_core::FieldKind::Boolean => "boolean",
            _ => "string",
        };
        let what = if matches!(f.kind, hazel_cms_core::FieldKind::Array(_)) {
            "contains"
        } else {
            "equals"
        };
        params.push(json!({
            "name": format!("filter[{}]", f.name),
            "in": "query",
            "description": format!("Only entries whose `{}` {what} this value.", f.name),
            "schema": { "type": ty },
        }));
    }
    let mut dates = Vec::new();
    for f in &m.fields {
        let Some(kind) = crate::listing::ordered(f) else {
            continue;
        };
        let schema = match kind {
            crate::listing::Ordered::Number => json!({ "type": "number" }),
            crate::listing::Ordered::Date => {
                dates.push(f.name.as_str());
                json!({ "type": "string", "pattern": "^(today|now|[0-9]{4}-[0-9]{2}-[0-9]{2})$" })
            }
            crate::listing::Ordered::DateTime => {
                dates.push(f.name.as_str());
                json!({ "type": "string" })
            }
        };
        let values = match kind {
            crate::listing::Ordered::Number => "",
            crate::listing::Ordered::Date => " A date (`2026-12-24`), or `today` (in the CMS's time zone).",
            crate::listing::Ordered::DateTime => {
                " A time (`2026-12-24T18:00:00Z`), `now`, or a date or `today` for the start of that day in the CMS's time zone."
            }
        };
        for (side, what) in [("after", "later than"), ("before", "earlier than")] {
            params.push(json!({
                "name": format!("filter[{}][{side}]", f.name),
                "in": "query",
                "description": format!("Only entries whose `{}` is {what} this value; entries without one are left out.{values}", f.name),
                "schema": schema,
            }));
        }
    }
    if !dates.is_empty() {
        let mut choices: Vec<String> = dates.iter().map(|d| (*d).to_owned()).collect();
        for start in &dates {
            for end in &dates {
                if start != end {
                    choices.push(format!("{start},{end}"));
                }
            }
        }
        for (name, what) in [
            (
                "upcoming",
                "Only entries still to come, soonest first unless `sort` says otherwise.",
            ),
            (
                "past",
                "Only entries that are over, latest first unless `sort` says otherwise.",
            ),
        ] {
            params.push(json!({
                "name": name,
                "in": "query",
                "description": format!(
                    "{what} Name the start field, and optionally the end field (`starts_at,ends_at`). An entry is upcoming until its end, when it has one, and otherwise until the end of the day it starts, in the CMS's time zone; `now` is the time of the request. Use `upcoming` or `past`, not both."
                ),
                "schema": { "type": "string", "enum": choices },
            }));
        }
    }
    params
}

fn regex_escape(s: &str) -> String {
    s.chars().fold(String::new(), |mut out, c| {
        if !c.is_ascii_alphanumeric() && c != '_' {
            out.push('\\');
        }
        out.push(c);
        out
    })
}

fn ok_json(desc: &str, schema: Value, etag: bool) -> Value {
    let mut r = json!({ "description": desc, "content": json_content(schema) });
    if etag {
        r["headers"] = json!({ "ETag": { "$ref": "#/components/headers/ETag" } });
    }
    r
}

fn id_param() -> Value {
    json!({ "name": "id", "in": "path", "required": true, "schema": { "type": "string" } })
}

fn common_components(spec: &mut Value) {
    let c = &mut spec["components"];
    c["headers"]["ETag"] = json!({
        "description": "Entity tag of the response. Send it back as `If-None-Match` to get 304 when nothing changed.",
        "schema": { "type": "string" },
    });
    c["parameters"]["Limit"] = json!({
        "name": "limit", "in": "query", "description": "Page size.",
        "schema": { "type": "integer", "minimum": 1, "maximum": MAX_LIMIT, "default": 20 },
    });
    c["parameters"]["Cursor"] = json!({
        "name": "cursor", "in": "query", "description": "The `next` value of the previous page.",
        "schema": { "type": "string" },
    });
    c["parameters"]["IfNoneMatch"] = json!({
        "name": "If-None-Match", "in": "header", "schema": { "type": "string" },
    });
    let err = |desc: &str| json!({ "description": desc, "content": json_content(schema_ref("ErrorBody")) });
    c["responses"]["BadRequest"] = err("A query parameter or header is not valid.");
    c["responses"]["NotFound"] = err("No such entry, or the collection does not exist.");
    c["responses"]["NotModified"] = json!({ "description": "Not modified since the ETag in `If-None-Match`." });
}

fn base_spec(fixed: utoipa::openapi::OpenApi, title: &str, description: &str, models: &Models, server: &str) -> Value {
    let mut spec = serde_json::to_value(fixed).expect("spec serializes");
    spec["openapi"] = json!("3.1.0");
    spec["info"] = json!({
        "title": title,
        "description": description,
        "version": models.revision(),
        "license": { "name": "MIT", "identifier": "MIT" },
        "x-hazel-version": env!("CARGO_PKG_VERSION"),
    });
    spec["servers"] = json!([{ "url": server }]);
    if spec.get("components").is_none() {
        spec["components"] = json!({});
    }
    common_components(&mut spec);
    spec
}

/// The public read API: published content only.
pub fn public_spec(models: &Models, server: &str, auth: &AuthConfig, locales: &[String]) -> Value {
    let mut spec = base_spec(
        PublicFixed::openapi(),
        "hazel-cms public API",
        "Published content. Lists use cursor pagination; responses carry an ETag.",
        models,
        server,
    );
    let key_required = auth.public_api_key_required;
    if key_required {
        spec["components"]["securitySchemes"]["apiKey"] = api_key_scheme();
        spec["components"]["responses"]["Unauthenticated"] = json!({
            "description": "No API key, or not a valid one.", "content": json_content(schema_ref("ErrorBody")),
        });
        spec["components"]["responses"]["Forbidden"] = json!({
            "description": "The API key lacks `read:public`.", "content": json_content(schema_ref("ErrorBody")),
        });
        spec["security"] = json!([{ "apiKey": [] }]);
    }
    let get_responses = |ok: Value| {
        let mut r = json!({ "200": ok, "304": resp_ref("NotModified"), "404": resp_ref("NotFound") });
        if key_required {
            r["401"] = resp_ref("Unauthenticated");
            r["403"] = resp_ref("Forbidden");
        }
        r
    };
    let mut schemas = spec["components"]["schemas"].take();
    let mut paths = spec["paths"].take();
    for m in models.iter().filter(|m| m.public) {
        let t = m.type_name();
        let schemas = &mut schemas;
        block_components(schemas, m, "", true);
        schemas[format!("{t}Data")] = public_data(m, None);
        type_data(schemas, m, "Data", public_data);
        let entry = by_type(m, |ty| {
            public_entry_schema(m, schema_ref(&data_name(m, ty, "Data")), true)
        });
        schemas[&t] = with_related(models, m, true, entry);
        let base = format!("/api/v1/{}", m.name);
        let paths = &mut paths;
        if m.kind == ModelKind::Singleton {
            paths[&base]["get"] = json!({
                "operationId": format!("get{t}"),
                "summary": format!("Get {}", m.label),
                "tags": [m.label],
                "parameters": [param_ref("IfNoneMatch")],
                "responses": get_responses(ok_json(&m.label, schema_ref(&t), true)),
            });
            continue;
        }
        schemas[format!("{t}Fields")] = partial_data(m, None);
        type_data(schemas, m, "Fields", partial_data);
        let item = by_type(m, |ty| {
            public_entry_schema(m, schema_ref(&data_name(m, ty, "Fields")), false)
        });
        schemas[format!("{t}ListItem")] = with_related(models, m, true, item);
        schemas[format!("{t}List")] = list_schema(schema_ref(&format!("{t}ListItem")));
        let mut params = list_params(m, false);
        params.push(param_ref("IfNoneMatch"));
        let mut list_responses = get_responses(ok_json(
            &format!("Published {}", m.label),
            schema_ref(&format!("{t}List")),
            true,
        ));
        list_responses["400"] = resp_ref("BadRequest");
        paths[&base]["get"] = json!({
            "operationId": format!("list{t}"),
            "summary": format!("List published {}", m.label),
            "tags": [m.label],
            "parameters": params,
            "responses": list_responses,
        });
        paths[format!("{base}/{{id}}")]["get"] = json!({
            "operationId": format!("get{t}"),
            "summary": format!("Get one of {} by id", m.label),
            "tags": [m.label],
            "parameters": [id_param(), param_ref("IfNoneMatch")],
            "responses": get_responses(ok_json("The entry", schema_ref(&t), true)),
        });
        if m.is_tree() {
            let mut r = get_responses(ok_json("The page tree", schema_ref("TreeBody"), true));
            r["400"] = resp_ref("BadRequest");
            paths[format!("{base}/tree")]["get"] = json!({
                "operationId": format!("get{t}Tree"),
                "summary": format!("The published {} as a tree, for navigation", m.label),
                "tags": [m.label],
                "parameters": [
                    { "name": "root", "in": "query",
                      "description": "Only the pages below this one (an id or a path); the whole tree when left out.",
                      "schema": { "type": "string" } },
                    { "name": "depth", "in": "query", "description": "How many levels to include.",
                      "schema": { "type": "integer", "minimum": 1, "maximum": crate::tree::MAX_TREE_DEPTH } },
                    param_ref("IfNoneMatch"),
                ],
                "responses": r,
            });
            let mut params = list_params(m, false);
            params.insert(0, id_param());
            params.push(param_ref("IfNoneMatch"));
            let mut r = get_responses(ok_json(
                "Published child pages, by position unless sorted otherwise",
                schema_ref(&format!("{t}List")),
                true,
            ));
            r["400"] = resp_ref("BadRequest");
            paths[format!("{base}/{{id}}/children")]["get"] = json!({
                "operationId": format!("list{t}Children"),
                "summary": format!("List the published child pages of one of {}", m.label),
                "tags": [m.label],
                "parameters": params,
                "responses": r,
            });
            let mut r = get_responses(ok_json("The entry", schema_ref(&t), true));
            r["400"] = resp_ref("BadRequest");
            paths[format!("{base}/by-path")]["get"] = json!({
                "operationId": format!("get{t}ByPath"),
                "summary": format!("Get one of {} by path", m.label),
                "tags": [m.label],
                "parameters": [
                    { "name": "path", "in": "query", "required": true,
                      "description": "Slugs from the root joined by `/`, e.g. `guides/setup/linux`.",
                      "schema": { "type": "string" } },
                    param_ref("IfNoneMatch"),
                ],
                "responses": r,
            });
        } else if m.slug_field.is_some() {
            paths[format!("{base}/by-slug/{{slug}}")]["get"] = json!({
                "operationId": format!("get{t}BySlug"),
                "summary": format!("Get one of {} by slug", m.label),
                "tags": [m.label],
                "parameters": [
                    { "name": "slug", "in": "path", "required": true, "schema": { "type": "string" } },
                    param_ref("IfNoneMatch"),
                ],
                "responses": get_responses(ok_json("The entry", schema_ref(&t), true)),
            });
        }
        paths[format!("{base}/{{id}}/backlinks")]["get"] = json!({
            "operationId": format!("list{t}Backlinks"),
            "summary": format!("Published entries that link to one of {}", m.label),
            "tags": [m.label],
            "parameters": [id_param(), param_ref("IfNoneMatch")],
            "responses": get_responses(ok_json("Entries linking here", schema_ref("BacklinkList"), true)),
        });
    }
    // Of a collection kept in spaces, only single entries that someone made public.
    for m in models.iter().filter(|m| m.is_shareable()) {
        let t = m.type_name();
        block_components(&mut schemas, m, "", true);
        schemas[format!("{t}Data")] = public_data(m, None);
        type_data(&mut schemas, m, "Data", public_data);
        let entry = by_type(m, |ty| shared_entry_schema(m, schema_ref(&data_name(m, ty, "Data"))));
        schemas[&t] = with_related(models, m, true, entry);
        paths[format!("/api/v1/{}/{{id}}", m.name)]["get"] = json!({
            "operationId": format!("get{t}"),
            "summary": format!("Get one of {} that was made public, by id", m.label),
            "description": "These entries are kept in people's spaces. Someone who may edit one can make it readable by everyone; nothing lists those.",
            "tags": [m.label],
            "parameters": [id_param(), param_ref("IfNoneMatch")],
            "responses": get_responses(ok_json("The entry", schema_ref(&t), true)),
        });
    }
    let readable = || {
        models
            .iter()
            .map(|m| m.as_ref())
            .filter(|m| m.public || m.is_shareable())
    };
    related_components(&mut schemas, models, readable(), true);
    // `links=raw`, `md=tree` and `related=` wherever entries come back.
    for m in readable() {
        let base = format!("/api/v1/{}", m.name);
        for p in [
            base.clone(),
            format!("{base}/{{id}}"),
            format!("{base}/{{id}}/children"),
            format!("{base}/by-path"),
            format!("{base}/by-slug/{{slug}}"),
        ] {
            let view = view_params(models, m, true);
            if view.is_empty() {
                continue;
            }
            if let Some(get) = paths.get_mut(&p).and_then(|x| x.get_mut("get")) {
                if let Some(params) = get.get_mut("parameters").and_then(Value::as_array_mut) {
                    params.extend(view);
                }
                get["responses"]["400"] = resp_ref("BadRequest");
            }
        }
    }
    // `?preview=` on single-entry reads (M14).
    for m in models.iter().filter(|m| m.public) {
        let base = format!("/api/v1/{}", m.name);
        let singles = if m.is_singleton() {
            vec![base]
        } else {
            vec![
                format!("{base}/{{id}}"),
                format!("{base}/by-path"),
                format!("{base}/by-slug/{{slug}}"),
            ]
        };
        for p in singles {
            if let Some(get) = paths.get_mut(&p).and_then(|x| x.get_mut("get")) {
                let param = json!({
                    "name": "preview", "in": "query",
                    "description": "A preview token from the admin API: serves this entry's draft instead (never cached).",
                    "schema": { "type": "string" },
                });
                match get.get_mut("parameters").and_then(Value::as_array_mut) {
                    Some(params) => params.push(param),
                    None => get["parameters"] = json!([param]),
                }
                get["responses"]["403"] = json!({
                    "description": "The preview token is unknown or has expired.",
                    "content": json_content(schema_ref("ErrorBody")),
                });
            }
        }
    }
    let mut r = get_responses(ok_json(
        "Published entries that match, best first",
        schema_ref("SearchResults"),
        true,
    ));
    r["400"] = resp_ref("BadRequest");
    r.as_object_mut().map(|o| o.remove("404"));
    let searchable: Vec<&str> = models
        .iter()
        .filter(|m| m.public && !m.is_singleton())
        .map(|m| m.name.as_str())
        .collect();
    paths["/api/v1/search"]["get"] = json!({
        "operationId": "search",
        "summary": "Full-text search over published entries",
        "tags": ["Search"],
        "parameters": [
            { "name": "q", "in": "query", "required": true, "description": "Words to find; all must match.",
              "schema": { "type": "string", "minLength": 1, "maxLength": 200 } },
            { "name": "collections", "in": "query", "description": format!("Comma-separated, from: {}. All when left out.", searchable.join(", ")),
              "schema": { "type": "string" } },
            { "name": "limit", "in": "query", "schema": { "type": "integer", "minimum": 1, "maximum": crate::wiki::MAX_SEARCH_LIMIT, "default": 20 } },
            param_ref("Cursor"),
            param_ref("IfNoneMatch"),
        ],
        "responses": r,
    });
    if !locales.is_empty() {
        paths["/api/v1/search"]["get"]["parameters"]
            .as_array_mut()
            .expect("parameters")
            .extend([
                json!({
                    "name": "locale", "in": "query",
                    "description": "The language to search in localized collections; the default language when left out.",
                    "schema": { "type": "string", "enum": locales },
                }),
                json!({
                    "name": "fallback", "in": "query",
                    "description": "`true` also finds entries that are not published in the requested language, in the default one.",
                    "schema": { "type": "string", "enum": ["true", "false"] },
                }),
            ]);
    }
    localize(&mut paths, &mut schemas, models, locales, false);
    md_schemas(&mut schemas);
    spec["components"]["schemas"] = schemas;
    spec["paths"] = paths;
    spec
}

/// sinter-markdown's tree (`Root` and its nodes) as JSON Schema, for `md=tree`.
fn md_schemas(schemas: &mut Value) {
    let node = |ty: &str, props: Value, required: &[&str]| {
        let mut p = props;
        p["type"] = json!({ "const": ty });
        let mut req = vec!["type"];
        req.extend_from_slice(required);
        json!({ "type": "object", "required": req, "properties": p, "additionalProperties": false })
    };
    let inlines = json!({ "type": "array", "items": schema_ref("MdInline") });
    let blocks = json!({ "type": "array", "items": schema_ref("MdBlock") });
    let nullable = |t: &str| json!({ "type": [t, "null"] });
    schemas["MdRoot"] = node("root", json!({ "children": blocks }), &["children"]);
    schemas["MdBlock"] = json!({ "oneOf": [
        node("paragraph", json!({ "children": inlines }), &["children"]),
        node("heading", json!({ "depth": { "type": "integer", "enum": [1, 2, 3, 4, 5, 6] }, "slug": { "type": "string" }, "children": inlines }), &["depth", "slug", "children"]),
        node("thematicBreak", json!({}), &[]),
        node("blockquote", json!({ "children": blocks }), &["children"]),
        node("list", json!({ "ordered": { "type": "boolean" }, "start": nullable("integer"), "spread": { "type": "boolean" }, "children": { "type": "array", "items": schema_ref("MdListItem") } }), &["ordered", "start", "spread", "children"]),
        node("code", json!({ "lang": nullable("string"), "meta": nullable("string"), "value": { "type": "string" } }), &["lang", "meta", "value"]),
        node("table", json!({ "align": { "type": "array", "items": { "enum": ["left", "right", "center", null] } }, "children": { "type": "array", "items": schema_ref("MdTableRow") } }), &["align", "children"]),
    ] });
    schemas["MdListItem"] = node(
        "listItem",
        json!({ "checked": nullable("boolean"), "children": blocks }),
        &["checked", "children"],
    );
    schemas["MdTableRow"] = node(
        "tableRow",
        json!({ "children": { "type": "array", "items": schema_ref("MdTableCell") } }),
        &["children"],
    );
    schemas["MdTableCell"] = node("tableCell", json!({ "children": inlines }), &["children"]);
    schemas["MdInline"] = json!({ "oneOf": [
        node("text", json!({ "value": { "type": "string" } }), &["value"]),
        node("emphasis", json!({ "children": inlines }), &["children"]),
        node("strong", json!({ "children": inlines }), &["children"]),
        node("delete", json!({ "children": inlines }), &["children"]),
        node("inlineCode", json!({ "value": { "type": "string" } }), &["value"]),
        node("break", json!({}), &[]),
        node("link", json!({ "url": { "type": "string" }, "title": nullable("string"), "children": inlines }), &["url", "title", "children"]),
        node("image", json!({ "url": { "type": "string" }, "title": nullable("string"), "alt": { "type": "string" } }), &["url", "title", "alt"]),
    ] });
}

/// The admin API: drafts, publishing and models, for the backoffice and machine clients.
pub fn admin_spec(models: &Models, server: &str, auth: &AuthConfig, locales: &[String]) -> Value {
    let mut spec = base_spec(
        AdminFixed::openapi(),
        "hazel-cms admin API",
        "Entries with drafts, publishing and models. Writes take `If-Match: <rev>` for optimistic locking.",
        models,
        server,
    );
    {
        let c = &mut spec["components"]["responses"];
        c["Unauthenticated"] =
            json!({ "description": "Not signed in.", "content": json_content(schema_ref("UnauthenticatedBody")) });
        c["Forbidden"] = json!({ "description": "Not allowed for this role or API key, or the `X-CMS-Request` header is missing.", "content": json_content(schema_ref("ErrorBody")) });
        c["Conflict"] = json!({ "description": "Stale `If-Match` revision, or not possible in the entry's state.", "content": json_content(schema_ref("ConflictBody")) });
        c["ValidationFailed"] = json!({ "description": "The body does not match the model.", "content": json_content(schema_ref("ValidationErrorBody")) });
        c["UnsupportedMediaType"] =
            json!({ "description": "The body is not JSON.", "content": json_content(schema_ref("ErrorBody")) });
        spec["components"]["securitySchemes"]["session"] = json!({
            "type": "apiKey",
            "in": "cookie",
            "name": auth.cookie_name,
            "description": "The session of the built-in OIDC login (`/auth/login`). State-changing requests also need the header `X-CMS-Request: 1`.",
        });
        spec["components"]["securitySchemes"]["apiKey"] = api_key_scheme();
        spec["security"] = json!([{ "session": [] }, { "apiKey": [] }]);
        let sc = &mut spec["components"]["schemas"];
        sc["MoveBody"] = crate::tree::move_body_schema();
        schedule_schemas(sc);
        sc["LiveSave"] = live_save_schema();
        sc["RevisionSummary"] = revision_summary_schema();
        sc["RevisionList"] = json!({
            "type": "object",
            "required": ["items", "next"],
            "properties": {
                "items": { "type": "array", "items": schema_ref("RevisionSummary") },
                "next": { "type": ["integer", "null"], "description": "Pass as `before` for older revisions; null when there are none." },
            },
            "additionalProperties": false,
        });
        spec["components"]["parameters"]["IfMatch"] = json!({
            "name": "If-Match", "in": "header",
            "description": "The `rev` you last read. The write fails with 409 if the entry changed since.",
            "schema": { "type": "string", "pattern": "^(W/)?(\"[0-9]{1,15}\"|[0-9]{1,15})$" },
        });
    }
    let mut schemas = spec["components"]["schemas"].take();
    let mut paths = spec["paths"].take();
    for m in models.iter() {
        let t = m.type_name();
        let data_ref = schema_ref(&format!("{t}Data"));
        let schemas = &mut schemas;
        block_components(schemas, m, "", false);
        schemas[format!("{t}Data")] = data_of(m, None);
        type_data(schemas, m, "Data", data_of);
        schemas[&t] = by_type(m, |ty| admin_entry_schema(m, schema_ref(&data_name(m, ty, "Data"))));
        let entry = schema_ref(&t);
        let paths = &mut paths;
        let tags = json!([m.label]);
        let body = |schema: Value| json!({ "required": true, "content": json_content(schema) });

        if m.kind == ModelKind::Singleton {
            schemas[format!("{t}Put")] = put_body_schema(data_ref.clone());
            let base = format!("/admin/api/singletons/{}", m.name);
            paths[&base]["get"] = json!({
                "operationId": format!("get{t}"),
                "summary": format!("Get the {} draft", m.label),
                "tags": tags,
                "responses": {
                    "200": ok_json(&m.label, entry.clone(), true),
                    "401": resp_ref("Unauthenticated"),
                    "404": resp_ref("NotFound"),
                },
            });
            paths[&base]["put"] = json!({
                "operationId": format!("put{t}"),
                "summary": format!("Save the {} draft", m.label),
                "tags": tags,
                "parameters": [param_ref("IfMatch"), publish_param()],
                "requestBody": body(schema_ref(&format!("{t}Put"))),
                "responses": {
                    "200": ok_json("Saved", entry.clone(), true),
                    "201": ok_json("Created", entry.clone(), true),
                    "400": resp_ref("BadRequest"),
                    "401": resp_ref("Unauthenticated"),
                    "404": resp_ref("NotFound"),
                    "409": resp_ref("Conflict"),
                    "415": resp_ref("UnsupportedMediaType"),
                    "422": resp_ref("ValidationFailed"),
                },
            });
            publish_ops(paths, &base, &t, &m.label, &entry, &tags, false, m.public);
            schemas[format!("{t}Revision")] = revision_schema(m.is_singleton(), m.is_tree(), data_ref.clone());
            revision_ops(paths, &base, &t, &m.label, vec![], &entry, &tags);
            if let Some(rules) = m.comments() {
                let bodies = comment_bodies(schemas, &t, &rules);
                comment_ops(paths, &base, &t, &m.label, vec![], bodies, &tags);
            }
            continue;
        }

        schemas[format!("{t}Create")] = create_body_schema(m, data_ref.clone());
        schemas[format!("{t}Patch")] = patch_body_schema(m, patch_of(data_of(m, None)));
        schemas[format!("{t}Fields")] = partial_data(m, None);
        type_data(schemas, m, "Fields", partial_data);
        schemas[format!("{t}ListItem")] = list_item(by_type(m, |ty| {
            admin_entry_schema(m, schema_ref(&data_name(m, ty, "Fields")))
        }));
        schemas[format!("{t}List")] = list_schema(schema_ref(&format!("{t}ListItem")));
        let base = format!("/admin/api/collections/{}/entries", m.name);
        let item = format!("{base}/{{id}}");
        let links = json!({
            "Get": { "operationId": format!("get{t}"), "parameters": { "id": "$response.body#/id" } },
            "Update": { "operationId": format!("update{t}"), "parameters": { "id": "$response.body#/id" } },
            "Delete": { "operationId": format!("delete{t}"), "parameters": { "id": "$response.body#/id" } },
            "Publish": { "operationId": format!("publish{t}"), "parameters": { "id": "$response.body#/id" } },
        });
        let mut created = ok_json("Created", entry.clone(), true);
        created["headers"]["Location"] =
            json!({ "description": "URL of the new entry.", "schema": { "type": "string" } });
        created["links"] = links;
        paths[&base]["get"] = json!({
            "operationId": format!("list{t}"),
            "summary": format!("List {}", m.label),
            "tags": tags,
            "parameters": list_params(m, true),
            "responses": {
                "200": ok_json(&m.label, schema_ref(&format!("{t}List")), false),
                "400": resp_ref("BadRequest"),
                "401": resp_ref("Unauthenticated"),
            },
        });
        paths[&base]["post"] = json!({
            "operationId": format!("create{t}"),
            "summary": format!("Create a draft in {}", m.label),
            "tags": tags,
            "parameters": [publish_param()],
            "requestBody": body(schema_ref(&format!("{t}Create"))),
            "responses": {
                "201": created,
                "400": resp_ref("BadRequest"),
                "401": resp_ref("Unauthenticated"),
                "415": resp_ref("UnsupportedMediaType"),
                "422": resp_ref("ValidationFailed"),
            },
        });
        paths[&item]["parameters"] = json!([id_param()]);
        paths[&item]["get"] = json!({
            "operationId": format!("get{t}"),
            "summary": format!("Get one of {}", m.label),
            "tags": tags,
            "responses": {
                "200": ok_json("The entry", entry.clone(), true),
                "401": resp_ref("Unauthenticated"),
                "404": resp_ref("NotFound"),
            },
        });
        paths[&item]["patch"] = json!({
            "operationId": format!("update{t}"),
            "summary": format!("Save changes to a draft in {}", m.label),
            "description": "Each field in `data` replaces the stored one; `null` removes it.",
            "tags": tags,
            "parameters": [param_ref("IfMatch"), publish_param()],
            "requestBody": body(schema_ref(&format!("{t}Patch"))),
            "responses": {
                "200": ok_json("Saved", entry.clone(), true),
                "400": resp_ref("BadRequest"),
                "401": resp_ref("Unauthenticated"),
                "404": resp_ref("NotFound"),
                "409": resp_ref("Conflict"),
                "415": resp_ref("UnsupportedMediaType"),
                "422": resp_ref("ValidationFailed"),
            },
        });
        paths[&item]["delete"] = json!({
            "operationId": format!("delete{t}"),
            "summary": format!("Delete one of {}", m.label),
            "description": "Moves it to the trash, with its history: `trash` lists what is there, and `restore` brings it back. Refused with 409 `entry_linked` while other entries link here, unless `force=true`.",
            "tags": tags,
            "parameters": [param_ref("IfMatch"), force_param()],
            "responses": {
                "204": { "description": "Moved to the trash" },
                "400": resp_ref("BadRequest"),
                "401": resp_ref("Unauthenticated"),
                "404": resp_ref("NotFound"),
                "409": linked_conflict(),
            },
        });
        trash_ops(
            paths,
            &format!("/admin/api/collections/{}", m.name),
            &t,
            &m.label,
            vec![],
            &entry,
            &tags,
        );
        transfer_ops(paths, m, &t, &tags);
        publish_ops(paths, &item, &t, &m.label, &entry, &tags, true, m.public);
        if m.is_scoped() {
            paths[format!("{item}/publish")]["post"]["description"] = json!(
                "Shows the draft, as it is now, to the people in the space, and to everyone if the entry is public. Until then only those who may edit it find it."
            );
            // Neither scheduling nor preview links.
            if let Some(all) = paths.as_object_mut() {
                all.remove(&format!("{item}/schedule"));
            }
        }
        if m.is_shareable() {
            share_ops(paths, &item, &t, &m.label, &entry, &tags);
        }
        if m.is_tree() {
            tree_ops(
                paths,
                &format!("/admin/api/collections/{}", m.name),
                &t,
                &m.label,
                vec![],
                &entry,
                &tags,
            );
        }
        if m.is_tree() {
            // Published data: an unpublished relation is left out, even a required one.
            block_components(schemas, m, "Page", true);
            schemas[format!("{t}PageData")] = page_data(m, None);
            type_data(schemas, m, "PageData", page_data);
            let page = by_type(m, |ty| page_schema(m, schema_ref(&data_name(m, ty, "PageData"))));
            schemas[format!("{t}Page")] = with_related(models, m, false, page);
            let description = if m.is_scoped() {
                "For a site for signed-in people, with the person's session: the published copy, also for who may edit the page. Links lead to the published pages of the same space, and of every shared collection the person may read."
            } else {
                "For a site for signed-in people, with the person's session: the published copy, also of a collection that is not public. Links lead to the published pages of every collection the person may read."
            };
            let mut params = vec![json!({
                "name": "path", "in": "query", "required": true,
                "description": "Slugs from the root joined by `/`, e.g. `guides/setup/linux`.",
                "schema": { "type": "string" },
            })];
            params.extend(view_params(models, m, false));
            paths[format!("/admin/api/collections/{}/by-path", m.name)]["get"] = json!({
                "operationId": format!("get{t}ByPath"),
                "summary": format!("Get one of the published {} by path, ready to show on a site", m.label),
                "description": format!("{description} `entry:` links come as site URLs unless `links=raw`, so do not save what this returns: edit the entry by its id."),
                "tags": tags,
                "parameters": params,
                "responses": {
                    "200": ok_json("The page", schema_ref(&format!("{t}Page")), false),
                    "400": resp_ref("BadRequest"),
                    "401": resp_ref("Unauthenticated"),
                    "404": resp_ref("NotFound"),
                },
            });
        }
        schemas[format!("{t}Revision")] = revision_schema(false, m.is_tree(), data_ref.clone());
        if m.has_types() {
            schemas[format!("{t}Revision")]["properties"]["type"] = type_schema(m, "The page type at this revision.");
            if let Some(r) = schemas[format!("{t}Revision")]["required"].as_array_mut() {
                r.push(json!("type"));
            }
        }
        revision_ops(paths, &item, &t, &m.label, vec![id_param()], &entry, &tags);
        if let Some(rules) = m.comments() {
            let bodies = comment_bodies(schemas, &t, &rules);
            comment_ops(paths, &item, &t, &m.label, vec![id_param()], bodies, &tags);
        }
        if crate::live::any_live(m) {
            live_ops(paths, &item, &t, &m.label, vec![id_param()], &entry, &tags);
        }
        if m.localized {
            paths[format!("{item}/translations")]["post"] = json!({
                "operationId": format!("translate{t}"),
                "summary": format!("Start another language version of one of {}", m.label),
                "description": "Copies the draft of an existing language version (`from`, default: the default language) into a new draft in `locale`, to be translated and published on its own.",
                "tags": tags,
                "parameters": [id_param()],
                "requestBody": body(schema_ref("TranslateBody")),
                "responses": {
                    "201": ok_json("Created", entry.clone(), true),
                    "400": resp_ref("BadRequest"),
                    "401": resp_ref("Unauthenticated"),
                    "404": resp_ref("NotFound"),
                    "415": resp_ref("UnsupportedMediaType"),
                    "422": resp_ref("ValidationFailed"),
                },
            });
        }
    }
    let trees = models.iter().map(|m| m.as_ref()).filter(|m| m.is_tree());
    related_components(&mut schemas, models, trees, false);
    if models.iter().any(|m| m.is_tree()) {
        schemas["Breadcrumb"] = component::<crate::tree::Breadcrumb>();
        schemas["LinkInfo"] = component::<crate::wiki::LinkInfo>();
        md_schemas(&mut schemas);
    }
    if models.iter().any(|m| m.localized) {
        schemas["TranslateBody"] = json!({
            "type": "object",
            "required": ["locale"],
            "properties": {
                "locale": { "type": "string", "enum": locales, "description": "The language of the new version." },
                "from": { "type": "string", "enum": locales, "description": "The language to copy; the default language when left out." },
            },
            "additionalProperties": false,
        });
        schemas["VariantStatus"] = json!({
            "type": "object",
            "required": ["locale", "status", "changed"],
            "properties": {
                "locale": { "type": "string", "enum": locales },
                "status": { "type": "string", "enum": ["draft", "published"] },
                "changed": { "type": "boolean", "description": "Published, with draft changes since." },
            },
            "additionalProperties": false,
        });
    }
    localize(&mut paths, &mut schemas, models, locales, true);
    let mut kept: Vec<String> = models
        .iter()
        .filter(|m| m.spaces)
        .map(|m| format!("/admin/api/collections/{}/", m.name))
        .collect();
    if !kept.is_empty() {
        // Backlinks are one operation for every collection.
        kept.push("/admin/api/collections/{collection}/".into());
        add_space_paths(&mut paths, &kept);
    }
    spec["components"]["schemas"] = schemas;
    add_auth_responses(&mut paths);
    spec["paths"] = paths;
    spec
}

/// The operations below each of `bases` once more for one space, under
/// `/admin/api/spaces/{space}`. The space is a parameter, so that creating one changes no spec.
fn add_space_paths(paths: &mut Value, bases: &[String]) {
    let Some(all) = paths.as_object_mut() else { return };
    let space = json!({
        "name": "space", "in": "path", "required": true,
        "description": "The id of the space; `home` is the caller's personal space.",
        "schema": { "type": "string" },
    });
    let copies: Vec<(String, Value)> = all
        .iter()
        .filter(|(path, _)| bases.iter().any(|b| path.starts_with(b.as_str())))
        .map(|(path, item)| {
            let rest = path.strip_prefix("/admin/api").unwrap_or(path);
            let mut item = item.clone();
            for (method, op) in item.as_object_mut().into_iter().flatten() {
                if method == "parameters" {
                    continue;
                }
                let id = |v: &Value| json!(format!("{}InSpace", v.as_str().unwrap_or_default()));
                op["operationId"] = id(&op["operationId"]);
                if let Some(s) = op["summary"].as_str() {
                    op["summary"] = json!(format!("{s}, in a space"));
                }
                op["responses"]["404"] = resp_ref("NotFound");
                if let Some(links) = op.pointer_mut("/responses/201/links").and_then(Value::as_object_mut) {
                    for link in links.values_mut() {
                        link["operationId"] = id(&link["operationId"]);
                        link["parameters"]["space"] = json!("$request.path.space");
                    }
                }
                if method == "patch"
                    || path.contains("/revisions/") && path.ends_with("/restore")
                    || path.ends_with("/publish")
                {
                    op["responses"]["428"] = json!({
                        "description": "In a shared space, `If-Match` is required.",
                        "content": json_content(schema_ref("ErrorBody")),
                    });
                }
            }
            match item.get_mut("parameters").and_then(Value::as_array_mut) {
                Some(p) => p.insert(0, space.clone()),
                None => item["parameters"] = json!([space]),
            }
            (format!("/admin/api/spaces/{{space}}{rest}"), item)
        })
        .collect();
    all.extend(copies);
}

/// The trash of a collection under `base` (`/admin/api/collections/{name}`).
fn trash_ops(paths: &mut Value, base: &str, t: &str, label: &str, params: Vec<Value>, entry: &Value, tags: &Value) {
    let list = format!("{base}/trash");
    if !params.is_empty() {
        paths[&list]["parameters"] = json!(params);
    }
    paths[&list]["get"] = json!({
        "operationId": format!("list{t}Trash"),
        "summary": format!("What was deleted of {label}, the latest first"),
        "description": "What the caller may delete, they also find here, restore and delete for good.",
        "tags": tags,
        "parameters": [
            { "name": "limit", "in": "query", "schema": { "type": "integer", "minimum": 1, "maximum": 100, "default": 50 } },
            { "name": "before", "in": "query", "description": "Only what was deleted before this item (the `next` of the previous page).", "schema": { "type": "string" } },
            { "name": "direction", "in": "query", "description": "Sent by the admin UI's pager; the list only goes back, by `before`.", "schema": { "type": "string", "enum": ["first", "next"] } },
        ],
        "responses": {
            "200": ok_json("Deleted entries", schema_ref("TrashList"), false),
            "400": resp_ref("BadRequest"),
            "401": resp_ref("Unauthenticated"),
            "404": resp_ref("NotFound"),
        },
    });
    let mut params = params;
    params.push(json!({
        "name": "id", "in": "path", "required": true,
        "description": "The `id` of the item in the trash, not the entry's.",
        "schema": { "type": "string" },
    }));
    let item = format!("{list}/{{id}}");
    paths[&item]["parameters"] = json!(params);
    paths[&item]["delete"] = json!({
        "operationId": format!("delete{t}ForGood"),
        "summary": format!("Delete something in the trash of {label} for good"),
        "description": "With its history. This cannot be undone.",
        "tags": tags,
        "responses": {
            "204": { "description": "Deleted for good" },
            "401": resp_ref("Unauthenticated"),
            "404": resp_ref("NotFound"),
        },
    });
    let restore = format!("{item}/restore");
    paths[&restore]["parameters"] = json!(params);
    paths[&restore]["post"] = json!({
        "operationId": format!("restore{t}FromTrash"),
        "summary": format!("Bring back something that was deleted of {label}"),
        "description": "It comes back as a draft, under its own id and with its history, so links to it work again. When another entry has its slug by now, it gets one with a number.",
        "tags": tags,
        "requestBody": { "required": false, "content": json_content(schema_ref("RestoreBody")) },
        "responses": {
            "200": ok_json("The entry", entry.clone(), true),
            "400": resp_ref("BadRequest"),
            "401": resp_ref("Unauthenticated"),
            "404": resp_ref("NotFound"),
            "409": {
                "description": "`entry_exists`: the entry is there again, in this language",
                "content": json_content(schema_ref("ErrorBody")),
            },
            "415": resp_ref("UnsupportedMediaType"),
            "422": resp_ref("ValidationFailed"),
        },
    });
}

/// `…/export` and `…/import` of a collection.
fn transfer_ops(paths: &mut Value, m: &Model, t: &str, tags: &Value) {
    let base = format!("/admin/api/collections/{}", m.name);
    let flag = |name: &str, description: &str| {
        json!({ "name": name, "in": "query", "description": description,
                "schema": { "type": "string", "enum": ["true", "false"] } })
    };
    paths[format!("{base}/export")]["get"] = json!({
        "operationId": format!("export{t}"),
        "summary": format!("What is published of {} as a zip archive of Markdown files", m.label),
        "description": "One file per entry, its fields as YAML front matter, with the images and other files they use under `media/`. Links between them are relative links between the files. `import` reads it again.",
        "tags": tags,
        "responses": {
            "200": {
                "description": "The archive",
                "content": { "application/zip": { "schema": { "type": "string", "format": "binary" } } },
            },
            "401": resp_ref("Unauthenticated"),
        },
    });
    let mut params = vec![
        flag("dry_run", "`true` says what the import would do, and writes nothing."),
        flag("publish", "`true` publishes what is imported."),
    ];
    if m.localized {
        params.push(json!({ "name": "locale", "in": "query",
            "description": "The language of a folder of notes (default: the default language). An export has a folder per language.",
            "schema": { "type": "string" } }));
    }
    paths[format!("{base}/import")]["post"] = json!({
        "operationId": format!("import{t}"),
        "summary": format!("Import Markdown files into {}", m.label),
        "description": "Takes a zip archive (up to 2 GB) that `export` made, or one of a folder of notes, such as an Obsidian vault. A file that has the `id` of an entry, or its path, replaces it, as a new revision; any other becomes a new entry. Files that cannot be imported are left out and listed.",
        "tags": tags,
        "parameters": params,
        "requestBody": {
            "required": true,
            "content": { "multipart/form-data": { "schema": schema_ref("ImportUpload") } },
        },
        "responses": {
            "200": ok_json("What was imported", schema_ref("ImportBody"), false),
            "400": {
                "description": "`not_an_archive`, `no_markdown`, or not a form with a `file`",
                "content": json_content(schema_ref("ErrorBody")),
            },
            "401": resp_ref("Unauthenticated"),
            "413": { "description": "The archive is too large", "content": json_content(schema_ref("ErrorBody")) },
        },
    });
}

/// The admin tree and the move operation of a tree collection under `base`
/// (`/admin/api/collections/{name}`).
fn tree_ops(paths: &mut Value, base: &str, t: &str, label: &str, params: Vec<Value>, entry: &Value, tags: &Value) {
    let tree = format!("{base}/tree");
    if !params.is_empty() {
        paths[&tree]["parameters"] = json!(params);
    }
    paths[&tree]["get"] = json!({
        "operationId": format!("get{t}Tree"),
        "summary": format!("Every page of {label} as a tree, drafts included"),
        "tags": tags,
        "parameters": [
            { "name": "root", "in": "query", "description": "Only the pages below this one (an id or a path).", "schema": { "type": "string" } },
            { "name": "depth", "in": "query", "schema": { "type": "integer", "minimum": 1, "maximum": crate::tree::MAX_TREE_DEPTH } },
            { "name": "published", "in": "query", "description": "`true` lists only the published pages, with the titles and paths they were published with: the navigation of a site for signed-in people.", "schema": { "type": "string", "enum": ["true", "false"] } },
        ],
        "responses": {
            "200": ok_json("The tree", schema_ref("AdminTreeBody"), false),
            "400": resp_ref("BadRequest"),
            "401": resp_ref("Unauthenticated"),
            "404": resp_ref("NotFound"),
        },
    });
    let mv = format!("{base}/entries/{{id}}/move");
    let mut p = params;
    p.push(id_param());
    paths[&mv]["parameters"] = json!(p);
    paths[&mv]["post"] = json!({
        "operationId": format!("move{t}"),
        "summary": format!("Move one of {label} under another parent or among its siblings"),
        "description": "A new parent saves a new revision; a reorder only changes the position.",
        "tags": tags,
        "parameters": [param_ref("IfMatch")],
        "requestBody": { "required": true, "content": json_content(schema_ref("MoveBody")) },
        "responses": {
            "200": ok_json("Moved", entry.clone(), true),
            "400": resp_ref("BadRequest"),
            "401": resp_ref("Unauthenticated"),
            "404": resp_ref("NotFound"),
            "409": resp_ref("Conflict"),
            "415": resp_ref("UnsupportedMediaType"),
            "422": resp_ref("ValidationFailed"),
        },
    });
}

fn revision_summary_schema() -> Value {
    json!({
        "type": "object",
        "required": ["rev", "created_by", "by_name", "also_by", "created_at", "published", "current", "live", "message"],
        "properties": {
            "rev": { "type": "integer" },
            "created_by": { "type": "string", "description": "Who saved it." },
            "by_name": { "type": ["string", "null"], "description": "Their display name when they saved it." },
            "also_by": { "type": "array", "items": { "type": "string" }, "description": "Others who typed in it, when several people edited the entry live." },
            "created_at": timestamp(false),
            "published": { "type": "boolean", "description": "Whether this revision was ever published. Published revisions are never pruned." },
            "current": { "type": "boolean", "description": "Whether this is the current draft." },
            "live": { "type": "boolean", "description": "Whether this is what the public API serves now." },
            "message": { "type": ["string", "null"], "description": "The edit summary, if any." },
        },
        "additionalProperties": false,
    })
}

/// A revision with its data.
fn revision_schema(singleton: bool, tree: bool, data: Value) -> Value {
    let mut s = revision_summary_schema();
    let p = &mut s["properties"];
    if !singleton {
        p["slug"] = json!({ "type": ["string", "null"] });
    }
    if tree {
        p["parent_id"] = json!({ "type": ["string", "null"], "description": "The parent at this revision. Restoring does not move the page." });
    }
    p["data"] = data;
    let keys: Vec<Value> = p.as_object().expect("object").keys().map(|k| json!(k)).collect();
    s["required"] = Value::Array(keys);
    s
}

/// `…/revisions`, `…/revisions/{rev}` and `…/revisions/{rev}/restore` under `base`.
fn revision_ops(paths: &mut Value, base: &str, t: &str, label: &str, params: Vec<Value>, entry: &Value, tags: &Value) {
    let rev = json!({ "name": "rev", "in": "path", "required": true, "schema": { "type": "integer", "minimum": 1 } });
    let with = |extra: Vec<Value>| Value::Array(params.iter().cloned().chain(extra).collect());
    paths[format!("{base}/revisions")]["get"] = json!({
        "operationId": format!("list{t}Revisions"),
        "summary": format!("List the revisions of {label}"),
        "description": "Newest first. Every save is a revision; old ones are pruned, except those that were published.",
        "tags": tags,
        "parameters": with(vec![
            param_ref("Limit"),
            json!({ "name": "before", "in": "query", "description": "Only revisions older than this one (the `next` of the previous page).", "schema": { "type": "integer", "minimum": 1 } }),
        ]),
        "responses": {
            "200": ok_json("Revisions", schema_ref("RevisionList"), false),
            "400": resp_ref("BadRequest"),
            "404": resp_ref("NotFound"),
        },
    });
    paths[format!("{base}/revisions/{{rev}}")]["get"] = json!({
        "operationId": format!("get{t}Revision"),
        "summary": format!("Get one revision of {label}"),
        "tags": tags,
        "parameters": with(vec![rev.clone()]),
        "responses": {
            "200": ok_json("The revision", schema_ref(&format!("{t}Revision")), false),
            "404": resp_ref("NotFound"),
        },
    });
    paths[format!("{base}/revisions/{{rev}}/restore")]["post"] = json!({
        "operationId": format!("restore{t}Revision"),
        "summary": format!("Restore a revision of {label} as the draft"),
        "description": "Saves the revision's data as a new draft revision. The published copy is unchanged until the next publish.",
        "tags": tags,
        "parameters": with(vec![rev, param_ref("IfMatch")]),
        "responses": {
            "200": ok_json("Restored", entry.clone(), true),
            "400": resp_ref("BadRequest"),
            "404": resp_ref("NotFound"),
            "409": resp_ref("Conflict"),
            "422": resp_ref("ValidationFailed"),
        },
    });
}

/// The bodies to add and to change a comment: their own for a model that says how comments look.
fn comment_bodies(schemas: &mut Value, t: &str, rules: &CommentRules) -> (Value, Value) {
    if *rules == CommentRules::default() {
        return (schema_ref("NewCommentBody"), schema_ref("EditCommentBody"));
    }
    let own = |schemas: &mut Value, of: &str, name: String| {
        let mut schema = schemas[of].clone();
        schema["properties"]["body"] = rules.schema();
        schemas[&name] = schema;
        schema_ref(&name)
    };
    (
        own(schemas, "NewCommentBody", format!("{t}NewComment")),
        own(schemas, "EditCommentBody", format!("{t}EditComment")),
    )
}

/// `…/comments` under `base`; `(new, edit)` are the schemas of the bodies.
fn comment_ops(
    paths: &mut Value,
    base: &str,
    t: &str,
    label: &str,
    params: Vec<Value>,
    (new, edit): (Value, Value),
    tags: &Value,
) {
    let error =
        |description: &str| json!({ "description": description, "content": json_content(schema_ref("ErrorBody")) });
    let too_many = || error("`too_many_comments`: the entry has as many as it can have");
    let slow_down = || error("`too_many_comments_at_once`: API keys write 300 comments an hour at most");
    let list = format!("{base}/comments");
    if !params.is_empty() {
        paths[&list]["parameters"] = json!(params);
    }
    paths[&list]["get"] = json!({
        "operationId": format!("list{t}Comments"),
        "summary": format!("The comments on {label}, by thread"),
        "description": "The oldest thread first, each with all of its comments. Who sees no drafts does not get the threads on them. 404 `comments_off` when the content type takes none.",
        "tags": tags,
        "parameters": [
            { "name": "state", "in": "query", "description": "Only open or only resolved threads.", "schema": { "type": "string", "enum": ["open", "resolved", "all"], "default": "all" } },
            { "name": "limit", "in": "query", "description": "How many threads.", "schema": { "type": "integer", "minimum": 1, "maximum": 100, "default": 50 } },
            { "name": "after", "in": "query", "description": "Only threads started after this one (the `next` of the previous page).", "schema": { "type": "string" } },
        ],
        "responses": {
            "200": ok_json("The threads", schema_ref("CommentList"), false),
            "400": resp_ref("BadRequest"),
            "401": resp_ref("Unauthenticated"),
            "404": resp_ref("NotFound"),
        },
    });
    paths[&list]["post"] = json!({
        "operationId": format!("add{t}Comment"),
        "summary": format!("Comment on {label}, or answer a comment"),
        "description": "For everyone with a role that reads the entry, viewers included, and API keys that may save it or comment on it. With `passage` it is about some words of a field: 422 `passage_not_found` or `passage_ambiguous` when they are not there, or more than once, and nothing is saved then. Answers with the thread. Neither the entry nor its history changes.",
        "tags": tags,
        "requestBody": { "required": true, "content": json_content(new.clone()) },
        "responses": {
            "201": {
                "description": "The thread with the comment",
                "headers": { "Location": { "description": "The comment", "schema": { "type": "string" } } },
                "content": json_content(schema_ref("CommentThread")),
            },
            "400": resp_ref("BadRequest"),
            "401": resp_ref("Unauthenticated"),
            "404": resp_ref("NotFound"),
            "409": too_many(),
            "415": resp_ref("UnsupportedMediaType"),
            "422": resp_ref("ValidationFailed"),
            "429": slow_down(),
        },
    });
    let review = format!("{base}/review");
    if !params.is_empty() {
        paths[&review]["parameters"] = json!(params);
    }
    paths[&review]["post"] = json!({
        "operationId": format!("review{t}"),
        "summary": format!("Leave several comments on {label} at once"),
        "description": "For who may comment. All of them are saved, or none: a 422 names everything that is wrong, such as `/comments/2/passage`. Who created the entry is told once.",
        "tags": tags,
        "requestBody": { "required": true, "content": json_content(json!({
            "type": "object",
            "properties": { "comments": { "type": "array", "minItems": 1, "maxItems": 50, "items": new } },
            "required": ["comments"],
            "additionalProperties": false,
        })) },
        "responses": {
            "201": ok_json("The threads of these comments, in their order", schema_ref("Review"), false),
            "400": resp_ref("BadRequest"),
            "401": resp_ref("Unauthenticated"),
            "404": resp_ref("NotFound"),
            "409": too_many(),
            "415": resp_ref("UnsupportedMediaType"),
            "422": resp_ref("ValidationFailed"),
            "429": slow_down(),
        },
    });
    let people = format!("{base}/mentionable");
    if !params.is_empty() {
        paths[&people]["parameters"] = json!(params);
    }
    paths[&people]["get"] = json!({
        "operationId": format!("list{t}Mentionable"),
        "summary": format!("Whom a comment on {label} can mention"),
        "description": "The people who can read the comment, without the caller: in a space its members, else who has a role that reads the collection. People without a name are left out.",
        "tags": tags,
        "parameters": [
            { "name": "q", "in": "query", "description": "Only people with this in their name.", "schema": { "type": "string" } },
            { "name": "on", "in": "query", "description": "What the comment is about (the thread's `on`): who sees no drafts cannot be mentioned on them. Default: as for a new thread.", "schema": { "type": "string", "enum": ["draft", "published"] } },
        ],
        "responses": {
            "200": ok_json("By name, 20 at most", schema_ref("PersonList"), false),
            "400": resp_ref("BadRequest"),
            "401": resp_ref("Unauthenticated"),
            "404": resp_ref("NotFound"),
        },
    });
    let mut params = params;
    params.push(json!({ "name": "comment", "in": "path", "required": true, "schema": { "type": "string" } }));
    let item = format!("{list}/{{comment}}");
    paths[&item]["parameters"] = json!(params);
    paths[&item]["patch"] = json!({
        "operationId": format!("update{t}Comment"),
        "summary": "Change a comment, or resolve its thread",
        "description": "Who wrote a comment changes its text. Who started the thread and who may save the entry resolves it and opens it again. Answers with the thread.",
        "tags": tags,
        "requestBody": { "required": true, "content": json_content(edit) },
        "responses": {
            "200": ok_json("The thread", schema_ref("CommentThread"), false),
            "400": resp_ref("BadRequest"),
            "401": resp_ref("Unauthenticated"),
            "403": resp_ref("Forbidden"),
            "404": resp_ref("NotFound"),
            "415": resp_ref("UnsupportedMediaType"),
            "422": resp_ref("ValidationFailed"),
        },
    });
    let apply = format!("{item}/apply");
    paths[&apply]["parameters"] = paths[&item]["parameters"].clone();
    paths[&apply]["post"] = json!({
        "operationId": format!("apply{t}Comment"),
        "summary": "Apply what a comment suggests",
        "description": "For who may save the entry. Puts the `suggestion` of the thread in the place of its passage in the saved draft, as a new version, and resolves the thread. What is published stays as it is. Answers with the thread.",
        "tags": tags,
        "responses": {
            "200": ok_json("The thread", schema_ref("CommentThread"), false),
            "400": resp_ref("BadRequest"),
            "401": resp_ref("Unauthenticated"),
            "403": resp_ref("Forbidden"),
            "404": resp_ref("NotFound"),
            "409": error("`passage_changed`: the words that it replaces are not in the draft as they were. `no_suggestion`: it suggests nothing. `resolved`: the thread is resolved. `conflict`: someone saved the entry at the same moment"),
            "422": resp_ref("ValidationFailed"),
        },
    });
    paths[&item]["delete"] = json!({
        "operationId": format!("delete{t}Comment"),
        "summary": "Delete a comment",
        "description": "For who wrote it, and who may publish the entry. This cannot be undone. While there are answers to it, its place in the thread stays, without the text and who wrote it.",
        "tags": tags,
        "parameters": [
            { "name": "thread", "in": "query", "description": "Delete the whole thread that it is in: for who may publish the entry.", "schema": { "type": "string", "enum": ["true", "false"], "default": "false" } },
        ],
        "responses": {
            "204": { "description": "Deleted" },
            "400": resp_ref("BadRequest"),
            "401": resp_ref("Unauthenticated"),
            "403": resp_ref("Forbidden"),
            "404": resp_ref("NotFound"),
        },
    });
}

fn live_save_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "doc": { "type": ["string", "null"], "description": "The shared text the caller has a copy of (`doc` in `hello`). Needed with `update`." },
            "update": { "type": ["string", "null"], "description": "What the caller typed and the server may not have yet, as a Yjs update in base64." },
            "message": { "type": ["string", "null"], "maxLength": 500, "description": "An edit summary for the history." },
        },
        "additionalProperties": false,
    })
}

/// `…/live` under `base`.
fn live_ops(paths: &mut Value, base: &str, t: &str, label: &str, params: Vec<Value>, entry: &Value, tags: &Value) {
    let p = format!("{base}/live");
    paths[&p]["get"] = json!({
        "operationId": format!("live{t}"),
        "summary": format!("Edit {label} live"),
        "description": "A WebSocket, for people who may save the entry (not for API keys). The server sends `hello` as JSON (`doc`, `connection`, `people`), then the shared text as a Yjs update. Binary messages are Yjs updates, in both directions; JSON messages are `people` and `got` (a change has arrived), from the server, and `cursor`. What is typed is kept, but becomes a revision only with `POST`. 404 when live editing is off, or the entry has content blocks.",
        "tags": tags,
        "parameters": params.clone(),
        "responses": {
            "101": { "description": "The connection is a WebSocket now" },
            "404": resp_ref("NotFound"),
            "426": { "description": "Not a WebSocket request", "content": json_content(schema_ref("ErrorBody")) },
            "429": { "description": "The person has too many of these connections (`too_many_connections`)", "content": json_content(schema_ref("ErrorBody")) },
        },
    });
    paths[&p]["post"] = json!({
        "operationId": format!("saveLive{t}"),
        "summary": format!("Save the shared text of {label} as a revision"),
        "description": "Saves what everyone typed. The revision names them all. Answers with the entry; without changes, no revision is made. 409 when the shared text is not the one the caller has a copy of.",
        "tags": tags,
        "parameters": params.clone(),
        "requestBody": { "required": true, "content": json_content(schema_ref("LiveSave")) },
        "responses": {
            "200": ok_json("Saved", entry.clone(), true),
            "400": resp_ref("BadRequest"),
            "404": resp_ref("NotFound"),
            "409": { "description": "The shared text was started again (`live_restarted`)", "content": json_content(schema_ref("ErrorBody")) },
            "415": resp_ref("UnsupportedMediaType"),
            "422": resp_ref("ValidationFailed"),
        },
    });
    paths[&p]["delete"] = json!({
        "operationId": format!("discardLive{t}"),
        "summary": format!("Discard what was typed into {label} since the last save"),
        "description": "For everyone who edits it. What was saved stays.",
        "tags": tags,
        "parameters": params,
        "responses": { "204": { "description": "Discarded" }, "404": resp_ref("NotFound") },
    });
}

fn api_key_scheme() -> Value {
    json!({
        "type": "http",
        "scheme": "bearer",
        "description": "An API key, `hazel_<prefix>_<secret>`, with scopes such as `read:drafts` or `write:<collection>`.",
    })
}

/// Every generated admin operation can answer 401 and 403.
fn add_auth_responses(paths: &mut Value) {
    if let Value::Object(paths) = paths {
        for (_, item) in paths.iter_mut() {
            if let Value::Object(ops) = item {
                for (method, op) in ops.iter_mut() {
                    if method == "parameters" {
                        continue;
                    }
                    if let Some(Value::Object(r)) = op.get_mut("responses") {
                        r.entry("401").or_insert_with(|| resp_ref("Unauthenticated"));
                        r.entry("403").or_insert_with(|| resp_ref("Forbidden"));
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn publish_ops(
    paths: &mut Value,
    base: &str,
    t: &str,
    label: &str,
    entry: &Value,
    tags: &Value,
    has_id: bool,
    public: bool,
) {
    let params = |extra: Option<Value>| {
        let mut p = Vec::new();
        if has_id {
            p.push(id_param());
        }
        p.extend(extra);
        Value::Array(p)
    };
    paths[format!("{base}/publish")]["post"] = json!({
        "operationId": format!("publish{t}"),
        "summary": format!("Publish the draft of {label}"),
        "description": "Validates the draft and copies it to the published copy that the public API serves.",
        "tags": tags,
        "parameters": params(Some(param_ref("IfMatch"))),
        "responses": {
            "200": ok_json("Published", entry.clone(), false),
            "400": resp_ref("BadRequest"),
            "401": resp_ref("Unauthenticated"),
            "404": resp_ref("NotFound"),
            "409": resp_ref("Conflict"),
            "422": resp_ref("ValidationFailed"),
        },
    });
    paths[format!("{base}/unpublish")]["post"] = json!({
        "operationId": format!("unpublish{t}"),
        "summary": format!("Unpublish {label}"),
        "description": "Removes the published copy; the draft stays.",
        "tags": tags,
        "parameters": params(None),
        "responses": {
            "200": ok_json("Unpublished", entry.clone(), false),
            "401": resp_ref("Unauthenticated"),
            "404": resp_ref("NotFound"),
        },
    });
    paths[format!("{base}/schedule")]["put"] = json!({
        "operationId": format!("schedule{t}"),
        "summary": format!("Schedule publishing {label}"),
        "description": SCHEDULE_DESCRIPTION,
        "tags": tags,
        "parameters": params(None),
        "requestBody": { "required": true, "content": json_content(schema_ref("ScheduleBody")) },
        "responses": {
            "200": ok_json("Scheduled", entry.clone(), false),
            "400": resp_ref("BadRequest"),
            "401": resp_ref("Unauthenticated"),
            "404": resp_ref("NotFound"),
            "415": resp_ref("UnsupportedMediaType"),
            "422": resp_ref("ValidationFailed"),
        },
    });
    if public {
        paths[format!("{base}/preview")]["post"] = json!({
            "operationId": format!("preview{t}"),
            "summary": format!("A preview link for the draft of {label}"),
            "description": PREVIEW_DESCRIPTION,
            "tags": tags,
            "parameters": params(None),
            "responses": {
                "201": { "description": "A preview link", "content": { "application/json": { "schema": schema_ref("Preview") } } },
                "401": resp_ref("Unauthenticated"),
                "404": resp_ref("NotFound"),
            },
        });
    }
}

/// Who can read what is published of an entry in a space: the people in it, or everyone.
fn share_ops(paths: &mut Value, item: &str, t: &str, label: &str, entry: &Value, tags: &Value) {
    paths[format!("{item}/share")]["post"] = json!({
        "operationId": format!("share{t}"),
        "summary": format!("Let everyone read one of {label}"),
        "description": "Makes what is published of the entry readable by everyone, in every language, at the model's `x-cms-share-url`: now, and whenever it is published again. Refused with 409 `not_published` while nothing is published, and with 422 while it uses files of the shared library that are not public.",
        "tags": tags,
        "parameters": [id_param()],
        "responses": {
            "200": ok_json("Public", entry.clone(), false),
            "401": resp_ref("Unauthenticated"),
            "404": resp_ref("NotFound"),
            "409": {
                "description": "Nothing of it is published (`not_published`).",
                "content": json_content(schema_ref("ErrorBody")),
            },
            "422": resp_ref("ValidationFailed"),
        },
    });
    paths[format!("{item}/unshare")]["post"] = json!({
        "operationId": format!("unshare{t}"),
        "summary": format!("Let only the people in the space read one of {label}"),
        "description": "What is published stays published in the space.",
        "tags": tags,
        "parameters": [id_param()],
        "responses": {
            "200": ok_json("Not public any more", entry.clone(), false),
            "401": resp_ref("Unauthenticated"),
            "404": resp_ref("NotFound"),
        },
    });
}

const SCHEDULE_DESCRIPTION: &str = "Sets when the draft is published and when the entry is unpublished (per language \
    version); `null` clears one. The publish takes the draft as it is then, and runs as the user who scheduled it. A \
    time that has passed runs at the next check (every 30 seconds).";
const PREVIEW_DESCRIPTION: &str = "A token that lets the public API serve this version's draft for an hour \
    (`?preview=<token>` on its single-entry reads), and the model's preview page (`x-cms-preview-url`) with it.";

/// Why a schedule did not run, on an entry.
fn schedule_failed_schema() -> Value {
    json!({
        "type": ["object", "null"],
        "description": "Why the last scheduled publish or unpublish did not happen. Null once the version is scheduled, published or unpublished again.",
        "required": ["op", "at", "message", "errors"],
        "properties": {
            "op": { "type": "string", "enum": ["publish", "unpublish"] },
            "at": { "type": "string", "format": "date-time", "description": "When it was due." },
            "message": { "type": "string" },
            "errors": { "type": "array", "items": schema_ref("FieldErrorBody"), "description": "What was wrong with the draft, as in a 422." },
        },
        "additionalProperties": false,
    })
}

/// The bodies of the scheduling and preview operations.
fn schedule_schemas(schemas: &mut Value) {
    schemas["ScheduleBody"] = json!({
        "type": "object",
        "properties": {
            "publish_at": { "type": ["string", "null"], "format": "date-time", "description": "When to publish the draft; `null` or left out: no scheduled publish." },
            "unpublish_at": { "type": ["string", "null"], "format": "date-time", "description": "When to unpublish; after `publish_at` when both are set." },
        },
        "additionalProperties": false,
    });
    schemas["Preview"] = json!({
        "type": "object",
        "required": ["token", "url", "expires_at"],
        "properties": {
            "token": { "type": "string", "description": "Pass as `?preview=` to the public API." },
            "url": { "type": ["string", "null"], "description": "The model's preview page for this draft (`x-cms-preview-url`), if it has one." },
            "expires_at": { "type": "string", "format": "date-time" },
        },
        "additionalProperties": false,
    });
}

/// The admin API as the admin UI sees it: the same fixed operations, and the entry operations
/// once, with `{collection}` and `{name}` path parameters and an untyped `data` object. The UI
/// is generic: it reads the models at run time, so its templates are checked against this
/// shape rather than against any one model.
pub fn admin_ui_spec(server: &str, auth: &AuthConfig) -> Value {
    let empty = Models::new(Vec::new()).expect("no models is valid");
    let mut spec = admin_spec(&empty, server, auth, &[]);
    spec["info"]["title"] = json!("hazel-cms admin API (generic)");
    spec["info"]["version"] = json!(env!("CARGO_PKG_VERSION"));
    let schemas = &mut spec["components"]["schemas"];
    schemas["EntryData"] = json!({
        "type": "object",
        "description": "The entry data; its shape is the model's schema (`GET /admin/api/models/{name}`).",
        "additionalProperties": true,
    });
    let entry = json!({
        "type": "object",
        "required": ["id", "collection", "status", "changed", "rev", "data", "created_by", "updated_by", "created_at", "updated_at", "published_at"],
        "properties": {
            "id": { "type": "string" },
            "collection": { "type": "string" },
            "slug": { "type": ["string", "null"] },
            "status": { "type": "string", "enum": ["draft", "published", "archived"] },
            "changed": { "type": "boolean", "description": "Whether the draft differs from the published copy." },
            "public": { "type": "boolean", "description": "Models with `x-cms-share-url` only: whether everyone can read what is published of it, and not only the people in the space." },
            "rev": { "type": "integer", "description": "Revision of the draft. Send it as `If-Match` when saving." },
            "parent_id": { "type": ["string", "null"], "description": "Trees only." },
            "position": { "type": ["string", "null"], "description": "Trees only: sort key among siblings." },
            "path": { "type": ["string", "null"], "description": "Trees only: slugs from the root, joined by `/`." },
            "type": { "type": "string", "description": "Trees with page types only: the page type." },
            "locale": { "type": "string", "description": "Localized models only: the language of this version." },
            "locales": { "type": "array", "items": schema_ref("VariantStatus"), "description": "Localized models only: every language the entry has." },
            "data": schema_ref("EntryData"),
            "created_by": { "type": "string" },
            "updated_by": { "type": "string" },
            "created_at": timestamp(false),
            "updated_at": timestamp(false),
            "published_at": timestamp(true),
            "publish_at": { "type": ["string", "null"], "format": "date-time", "description": "A scheduled publish." },
            "unpublish_at": { "type": ["string", "null"], "format": "date-time", "description": "A scheduled unpublish." },
            "schedule_failed": schedule_failed_schema(),
        },
    });
    schemas["EntryListItem"] = list_item(entry.clone());
    schemas["Entry"] = entry;
    schemas["EntryList"] = list_schema(schema_ref("EntryListItem"));
    schemas["EntryCreate"] = json!({
        "type": "object",
        "required": ["data"],
        "properties": {
            "data": schema_ref("EntryData"),
            "parent_id": { "type": ["string", "null"], "description": "Trees only: the parent, or null for the top level." },
            "type": { "type": "string", "description": "Trees with page types only: the page type (default: the model's default type)." },
            "message": message_schema(),
        },
    });
    schemas["EntryPatch"] = json!({
        "type": "object",
        "properties": {
            "data": { "type": "object", "additionalProperties": true, "description": "Each field replaces the stored one; `null` removes it." },
            "parent_id": { "type": ["string", "null"], "description": "Trees only: moves the entry." },
            "type": { "type": "string", "description": "Trees with page types only: changes the type; fields the new type lacks are dropped." },
            "message": message_schema(),
        },
    });
    schemas["SingletonPut"] = put_body_schema(schema_ref("EntryData"));
    schemas["VariantStatus"] = json!({
        "type": "object",
        "required": ["locale", "status", "changed"],
        "properties": {
            "locale": { "type": "string" },
            "status": { "type": "string", "enum": ["draft", "published"] },
            "changed": { "type": "boolean", "description": "Published, with draft changes since." },
        },
        "additionalProperties": false,
    });
    schemas["TranslateBody"] = json!({
        "type": "object",
        "required": ["locale"],
        "properties": {
            "locale": { "type": "string", "description": "The language of the new version." },
            "from": { "type": "string", "description": "The language to copy; the default language when left out." },
        },
        "additionalProperties": false,
    });
    let mut revision = revision_schema(false, true, schema_ref("EntryData"));
    if let Some(Value::Array(req)) = revision.get_mut("required") {
        req.retain(|k| k != "slug" && k != "parent_id");
    }
    revision["properties"]["slug"]["description"] = json!("Collections only.");
    revision["properties"]["type"] =
        json!({ "type": "string", "description": "Trees with page types only: the page type." });
    schemas["EntryRevision"] = revision.clone();
    schemas["SingletonRevision"] = revision;

    let coll = json!({ "name": "collection", "in": "path", "required": true, "schema": { "type": "string" } });
    let name = json!({ "name": "name", "in": "path", "required": true, "schema": { "type": "string" } });
    let tags = json!(["Entries"]);
    let body = |schema: Value| json!({ "required": true, "content": json_content(schema) });
    let entry_ref = schema_ref("Entry");
    let write = |ok: Value| {
        json!({
            "200": ok,
            "400": resp_ref("BadRequest"),
            "404": resp_ref("NotFound"),
            "409": resp_ref("Conflict"),
            "415": resp_ref("UnsupportedMediaType"),
            "422": resp_ref("ValidationFailed"),
        })
    };
    let paths = &mut spec["paths"];
    let list = "/admin/api/collections/{collection}/entries";
    paths[list]["parameters"] = json!([coll]);
    paths[list]["get"] = json!({
        "operationId": "listEntries",
        "summary": "List entries of a collection",
        "tags": tags,
        "parameters": [
            param_ref("Limit"),
            param_ref("Cursor"),
            { "name": "sort", "in": "query", "description": "A field or `created_at`, `updated_at`, `published_at`, `slug`, `path`, `position`; prefix `-` for descending.", "schema": { "type": "string" } },
            { "name": "fields", "in": "query", "description": "Comma-separated fields to include in `data`.", "schema": { "type": "string" } },
            { "name": "status", "in": "query", "schema": { "type": "string", "enum": ["draft", "published"] } },
            { "name": "q", "in": "query", "description": "Only entries whose title field contains this text.", "schema": { "type": "string" } },
            { "name": "links", "in": "query", "description": "`broken` or `orphans`.", "schema": { "type": "string", "enum": ["broken", "orphans"] } },
            { "name": "direction", "in": "query", "description": "Sent by the admin UI's pager; lists only go forward, by `cursor`.", "schema": { "type": "string", "enum": ["first", "next"] } },
        ],
        "responses": { "200": ok_json("Entries", schema_ref("EntryList"), false), "400": resp_ref("BadRequest"), "404": resp_ref("NotFound") },
    });
    paths[list]["post"] = json!({
        "operationId": "createEntry",
        "summary": "Create a draft",
        "tags": tags,
        "parameters": [publish_param()],
        "requestBody": body(schema_ref("EntryCreate")),
        "responses": {
            "201": ok_json("Created", entry_ref.clone(), true),
            "400": resp_ref("BadRequest"),
            "404": resp_ref("NotFound"),
            "409": resp_ref("Conflict"),
            "415": resp_ref("UnsupportedMediaType"),
            "422": resp_ref("ValidationFailed"),
        },
    });
    let item = "/admin/api/collections/{collection}/entries/{id}";
    paths[item]["parameters"] = json!([coll, id_param()]);
    paths[item]["get"] = json!({
        "operationId": "getEntry", "summary": "Get an entry's draft", "tags": tags,
        "responses": { "200": ok_json("The entry", entry_ref.clone(), true), "404": resp_ref("NotFound") },
    });
    paths[item]["patch"] = json!({
        "operationId": "updateEntry", "summary": "Save changes to a draft", "tags": tags,
        "parameters": [param_ref("IfMatch"), publish_param()],
        "requestBody": body(schema_ref("EntryPatch")),
        "responses": write(ok_json("Saved", entry_ref.clone(), true)),
    });
    paths[item]["delete"] = json!({
        "operationId": "deleteEntry", "summary": "Move an entry to the trash", "tags": tags,
        "parameters": [param_ref("IfMatch"), force_param()],
        "responses": { "204": { "description": "Deleted" }, "400": resp_ref("BadRequest"), "404": resp_ref("NotFound"), "409": linked_conflict() },
    });
    for (suffix, op, summary) in [
        ("publish", "publishEntry", "Publish the draft"),
        ("unpublish", "unpublishEntry", "Unpublish"),
    ] {
        let p = format!("{item}/{suffix}");
        paths[&p]["parameters"] = json!([coll, id_param()]);
        paths[&p]["post"] = json!({
            "operationId": op, "summary": summary, "tags": tags,
            "parameters": if suffix == "publish" { json!([param_ref("IfMatch")]) } else { json!([]) },
            "responses": write(ok_json(summary, entry_ref.clone(), false)),
        });
    }
    for (base, params, suffix) in [
        (item, json!([coll, id_param()]), "Entry"),
        ("/admin/api/singletons/{name}", json!([name]), "Singleton"),
    ] {
        let p = format!("{base}/schedule");
        paths[&p]["parameters"] = params.clone();
        paths[&p]["put"] = json!({
            "operationId": format!("schedule{suffix}"), "summary": "Schedule publishing and unpublishing",
            "description": SCHEDULE_DESCRIPTION, "tags": tags,
            "requestBody": body(schema_ref("ScheduleBody")),
            "responses": write(ok_json("Scheduled", entry_ref.clone(), false)),
        });
        let p = format!("{base}/preview");
        paths[&p]["parameters"] = params;
        paths[&p]["post"] = json!({
            "operationId": format!("preview{suffix}"), "summary": "A preview link for the draft",
            "description": PREVIEW_DESCRIPTION, "tags": tags,
            "responses": {
                "201": { "description": "A preview link", "content": { "application/json": { "schema": schema_ref("Preview") } } },
                "404": resp_ref("NotFound"),
                "422": resp_ref("ValidationFailed"),
            },
        });
    }
    revision_ops(
        paths,
        item,
        "Entry",
        "an entry",
        vec![coll.clone(), id_param()],
        &entry_ref,
        &tags,
    );
    let bodies = || (schema_ref("NewCommentBody"), schema_ref("EditCommentBody"));
    comment_ops(
        paths,
        item,
        "Entry",
        "an entry",
        vec![coll.clone(), id_param()],
        bodies(),
        &tags,
    );
    live_ops(
        paths,
        item,
        "Entry",
        "an entry",
        vec![coll.clone(), id_param()],
        &entry_ref,
        &tags,
    );
    tree_ops(
        paths,
        "/admin/api/collections/{collection}",
        "Entry",
        "a tree collection",
        vec![coll.clone()],
        &entry_ref,
        &tags,
    );
    let single = "/admin/api/singletons/{name}";
    paths[single]["parameters"] = json!([name]);
    paths[single]["get"] = json!({
        "operationId": "getSingleton", "summary": "Get a singleton's draft", "tags": tags,
        "responses": { "200": ok_json("The singleton", entry_ref.clone(), true), "404": resp_ref("NotFound") },
    });
    let mut put = write(ok_json("Saved", entry_ref.clone(), true));
    put["201"] = ok_json("Created", entry_ref.clone(), true);
    paths[single]["put"] = json!({
        "operationId": "putSingleton", "summary": "Save a singleton's draft", "tags": tags,
        "parameters": [param_ref("IfMatch"), publish_param()],
        "requestBody": body(schema_ref("SingletonPut")),
        "responses": put,
    });
    for (suffix, op, summary) in [
        ("publish", "publishSingleton", "Publish the draft"),
        ("unpublish", "unpublishSingleton", "Unpublish"),
    ] {
        let p = format!("{single}/{suffix}");
        paths[&p]["parameters"] = json!([name]);
        paths[&p]["post"] = json!({
            "operationId": op, "summary": summary, "tags": tags,
            "parameters": if suffix == "publish" { json!([param_ref("IfMatch")]) } else { json!([]) },
            "responses": write(ok_json(summary, entry_ref.clone(), false)),
        });
    }
    revision_ops(
        paths,
        single,
        "Singleton",
        "a singleton",
        vec![name.clone()],
        &entry_ref,
        &tags,
    );
    comment_ops(
        paths,
        single,
        "Singleton",
        "a singleton",
        vec![name.clone()],
        bodies(),
        &tags,
    );
    trash_ops(
        paths,
        "/admin/api/collections/{collection}",
        "Entry",
        "a collection",
        vec![coll.clone()],
        &entry_ref,
        &tags,
    );
    let translations = format!("{item}/translations");
    paths[&translations]["parameters"] = json!([coll, id_param()]);
    paths[&translations]["post"] = json!({
        "operationId": "translateEntry",
        "summary": "Start another language version of an entry",
        "description": "Localized models only: copies an existing version's draft into a new language.",
        "tags": tags,
        "requestBody": body(schema_ref("TranslateBody")),
        "responses": {
            "201": ok_json("Created", entry_ref.clone(), true),
            "400": resp_ref("BadRequest"),
            "404": resp_ref("NotFound"),
            "415": resp_ref("UnsupportedMediaType"),
            "422": resp_ref("ValidationFailed"),
        },
    });
    // `?locale=` on every entry operation (ignored for models that are not localized).
    if let Some(all) = paths.as_object_mut() {
        for (path, item) in all.iter_mut() {
            let entries = path.starts_with("/admin/api/collections/{collection}/") || path.starts_with(single);
            if !entries || path.ends_with("/translations") || path.contains("/{collection}/trash") {
                continue;
            }
            let Some(ops) = item.as_object_mut() else { continue };
            for (method, op) in ops.iter_mut().filter(|(m, _)| *m != "parameters") {
                let p = json!({ "name": "locale", "in": "query",
                    "description": "Localized models: the language version (default: the default language).",
                    "schema": { "type": "string" } });
                let mut extra = vec![p];
                if path == "/admin/api/collections/{collection}/entries" && method == "get" {
                    extra.push(json!({ "name": "fallback", "in": "query",
                        "description": "Localized models: `true` lists the default language's version of entries missing in `locale`.",
                        "schema": { "type": "string", "enum": ["true", "false"] } }));
                }
                match op.get_mut("parameters").and_then(Value::as_array_mut) {
                    Some(params) => params.extend(extra),
                    None => op["parameters"] = json!(extra),
                }
                op["responses"]["400"] = resp_ref("BadRequest");
            }
        }
    }
    // The admin names the space of a collection kept in spaces in the query, so that one URL serves
    // every collection.
    for (path, item) in paths.as_object_mut().into_iter().flatten() {
        if !path.starts_with("/admin/api/collections/{collection}/") {
            continue;
        }
        let space = json!({ "name": "space", "in": "query",
            "description": "Collections kept in spaces: the space (default: the caller's personal space).",
            "schema": { "type": "string" } });
        match item.get_mut("parameters").and_then(Value::as_array_mut) {
            Some(p) => p.push(space),
            None => item["parameters"] = json!([space]),
        }
    }
    add_auth_responses(paths);
    spec
}
