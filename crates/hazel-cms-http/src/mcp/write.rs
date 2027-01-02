//! The MCP tools that write: they create pages and change drafts, and a person publishes.
//!
//! What they promise, beyond the rights of the caller: nothing they do changes what readers of the site
//! see. So they do not publish or delete, and they refuse two changes that would get online by
//! themselves: to a draft that is scheduled, and to the place of a page that is published (its order among
//! its siblings is not kept with the published copy).
//!
//! A change names the revision it was made from, so an agent never overwrites what it has not read.

use http::Method;
use serde_json::{Map, Value, json};

use super::{ApiFail, Ctx, ToolFail, ToolOut, arg, enc, model_of, page_id, segment};
use hazel_cms_core::Model;

pub(super) const INSTRUCTIONS: &str = "If `create_page` and `update_page` are among the tools, you can write, too. \
Everything you write is a draft: readers see it once a person publishes it, so tell the person what is waiting and \
give them its `edit_url`. Read a page with `get_page` and `drafts: true` before you change it, and pass its `rev`. \
For a small change to a long text use `edits` instead of sending the whole text. Link to other pages with \
`[text](entry:<id>)`, or `[[Page title]]`. For a picture or another file, call `upload_file` and put the Markdown it \
answers into the page.";

const MAX_EDITS: usize = 100;

pub(super) fn is_write(tool: &str) -> bool {
    matches!(
        tool,
        "create_page" | "update_page" | "start_translation" | "upload_file"
    )
}

pub(super) fn tool(name: &str, title: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    let mut t = super::tool(name, title, description, properties, required);
    // An update replaces what the draft said; the other two only add.
    let update = name == "update_page";
    t["annotations"] = json!({
        "readOnlyHint": false, "destructiveHint": update, "idempotentHint": update, "openWorldHint": false,
    });
    t
}

pub(super) fn tools(locales: &[String]) -> Vec<Value> {
    let collection = json!({ "type": "string", "description": "The collection (see list_models)." });
    let message = json!({ "type": "string", "maxLength": 500, "description": "What was changed and why, in a few words. Kept in the page's history." });
    let page_type = json!({ "type": "string", "description": "The page type, where the collection has some (see describe_model)." });
    let id = json!({ "type": "string", "description": "The entry id (from search results, the tree, or an `entry:<id>` link)." });
    let path = json!({ "type": "string", "description": "Instead of `id`: the path of the page's draft in a tree, such as `guides/setup`." });
    let mut create = json!({
        "collection": collection,
        "data": { "type": "object", "description": "The fields by name (see describe_model), such as `title` and `body`. Markdown fields take Markdown. The slug is made from the title when left out." },
        "parent": { "type": "string", "description": "Trees only: the page to put it below, by id or path. Default: the top level." },
        "type": page_type,
        "message": message,
    });
    let mut update = json!({
        "id": id,
        "path": path,
        "collection": collection,
        "rev": { "type": "integer", "minimum": 1, "description": "The `rev` of the draft you read. If someone has changed the page since, nothing is saved." },
        "data": { "type": "object", "description": "The fields to replace, by name; the others stay. `null` empties a field." },
        "edits": {
            "type": "array",
            "minItems": 1,
            "maxItems": MAX_EDITS,
            "description": "Replacements within text fields, made in order. Instead of sending a long text in `data`.",
            "items": {
                "type": "object",
                "properties": {
                    "field": { "type": "string", "description": "The field. Default: the first Markdown field, usually `body`." },
                    "old_text": { "type": "string", "minLength": 1, "description": "The text to replace, exactly as it is in the field. It must be there once: include enough around it." },
                    "new_text": { "type": "string", "description": "What to put there. Empty deletes the old text." },
                },
                "required": ["old_text", "new_text"],
                "additionalProperties": false,
            },
        },
        "parent": { "type": ["string", "null"], "description": "Trees only: moves the page below this one (an id or a path), or to the top level with null. Only while it is not published." },
        "type": page_type,
        "message": message,
    });
    if !locales.is_empty() {
        let locale = |what: &str| json!({ "type": "string", "enum": locales, "description": format!("{what} (default: {}).", locales[0]) });
        create["locale"] = locale("The language to write it in, for localized content");
        update["locale"] = locale("The language version to change, for localized content");
    }
    let mut list = vec![
        tool(
            "create_page",
            "Create a page",
            "Creates an entry as a draft: a page in a tree, or an entry in any other collection. A person publishes it.",
            create,
            &["collection", "data"],
        ),
        tool(
            "update_page",
            "Change a page",
            "Changes the draft of an entry and keeps the version before in its history. What is published stays as it is until a person publishes the draft.",
            update,
            &["collection", "rev"],
        ),
    ];
    if !locales.is_empty() {
        list.push(tool(
            "start_translation",
            "Start a translation",
            "Adds a language version to an entry of a localized collection, as a draft with a copy of the text to translate. Then translate it with `update_page` and the same `locale`.",
            json!({
                "id": id,
                "path": path,
                "collection": collection,
                "locale": { "type": "string", "enum": locales, "description": "The new language." },
                "from": { "type": "string", "enum": locales, "description": "The language to copy from (default: the default language, else any)." },
            }),
            &["collection", "locale"],
        ));
    }
    list.push(super::upload::tool());
    list
}

pub(super) fn entries(m: &Model) -> String {
    format!("/admin/api/collections/{}/entries", segment(&m.name))
}

/// `?locale=` for a request that writes: exactly that language, without a fallback to another.
pub(super) fn locale_query(ctx: &Ctx, m: &Model) -> String {
    match &ctx.locale {
        Some(l) if m.localized => format!("?locale={}", enc(l)),
        _ => String::new(),
    }
}

/// The model to write to. Singletons are changed in the admin.
fn collection_of(ctx: &Ctx, args: &Map<String, Value>) -> Result<std::sync::Arc<Model>, ToolFail> {
    let m = model_of(ctx, args)?;
    if m.is_singleton() {
        return Err(ToolFail(format!(
            "`{}` is a single entry of settings, which cannot be changed here",
            m.name
        )));
    }
    Ok(m)
}

/// The id of a parent page given by id or path.
async fn parent_id(ctx: &Ctx, m: &Model, parent: &str) -> Result<String, ToolFail> {
    if !m.is_tree() {
        return Err(ToolFail(format!(
            "{} is not a page tree, so it has no `parent`",
            m.name
        )));
    }
    let tree = ctx
        .get(&format!("/admin/api/collections/{}/tree", segment(&m.name)))
        .await?;
    let nodes = tree["items"].as_array().map(Vec::as_slice).unwrap_or_default();
    let path = parent.trim_matches('/');
    nodes
        .iter()
        .find(|n| n["id"] == parent)
        .or_else(|| nodes.iter().find(|n| n["path"] == path))
        .and_then(|n| n["id"].as_str())
        .map(str::to_owned)
        .ok_or_else(|| {
            ToolFail(format!(
                "not found: no page with the id or path `{parent}` in {}",
                m.name
            ))
        })
}

pub(super) async fn create_page(ctx: &Ctx, args: &Map<String, Value>) -> ToolOut {
    let m = collection_of(ctx, args)?;
    let mut body = json!({ "data": args["data"] });
    if let Some(p) = arg(args, "parent") {
        body["parent_id"] = json!(parent_id(ctx, &m, p).await?);
    }
    for k in ["type", "message"] {
        if let Some(v) = arg(args, k) {
            body[k] = json!(v);
        }
    }
    let uri = format!("{}{}", entries(&m), locale_query(ctx, &m));
    let e = ctx.request(Method::POST, &uri, Some(body), None).await?;
    Ok(saved(ctx, &m, &e, "Created"))
}

/// The page changed since the agent read it.
fn stale(rev: &Value) -> ToolFail {
    ToolFail(format!(
        "conflict: the page has changed since you read it (its draft is at rev {rev} now). Nothing was saved. Read it \
         again with get_page and `drafts: true`, and make your change to what it says now"
    ))
}

fn save_fail(e: ApiFail) -> ToolFail {
    if e.body["code"] == "conflict" {
        stale(&e.body["current"]["rev"])
    } else {
        e.into()
    }
}

pub(super) async fn update_page(ctx: &Ctx, args: &Map<String, Value>) -> ToolOut {
    let m = collection_of(ctx, args)?;
    if !["data", "edits", "parent", "type"]
        .iter()
        .any(|k| args.contains_key(*k))
    {
        return Err(ToolFail(
            "nothing to change: give `data`, `edits`, `parent` or `type`".into(),
        ));
    }
    let rev = args["rev"].as_i64().unwrap_or_default();
    let id = page_id(ctx, &m, args, true).await?;
    let uri = format!("{}/{}{}", entries(&m), segment(&id), locale_query(ctx, &m));
    let current = ctx.request(Method::GET, &uri, None, None).await?;
    if current["rev"] != rev {
        return Err(stale(&current["rev"]));
    }

    let mut data = args.get("data").and_then(Value::as_object).cloned().unwrap_or_default();
    if let Some(edits) = args.get("edits").and_then(Value::as_array) {
        apply_edits(&m, &current, edits, &mut data)?;
    }
    let mut body = json!({});
    if let Some(p) = args.get("parent") {
        let parent = match p.as_str().filter(|p| !p.is_empty()) {
            Some(p) => Some(parent_id(ctx, &m, p).await?),
            None if !m.is_tree() => return Err(ToolFail(format!("{} is not a page tree", m.name))),
            None => None,
        };
        if json!(parent) != current["parent_id"] {
            stays_where_it_is(&current)?;
            body["parent_id"] = json!(parent);
        }
    }
    for k in ["type", "message"] {
        if let Some(v) = arg(args, k) {
            body[k] = json!(v);
        }
    }
    not_scheduled(ctx, &m, &id, &current, &data, &body).await?;
    if !data.is_empty() {
        body["data"] = Value::Object(data);
    }
    let e = ctx
        .request(Method::PATCH, &uri, Some(body), Some(rev))
        .await
        .map_err(save_fail)?;
    Ok(saved(ctx, &m, &e, "Saved"))
}

/// Makes the replacements in the draft's texts and puts the results into `data`.
fn apply_edits(m: &Model, current: &Value, edits: &[Value], data: &mut Map<String, Value>) -> Result<(), ToolFail> {
    let mut texts: Map<String, Value> = Map::new();
    for (i, e) in edits.iter().enumerate() {
        let fail = |what: String| ToolFail(format!("edit {}: {what}. Nothing was saved", i + 1));
        let field = match e["field"].as_str() {
            Some(f) => f.to_owned(),
            None => m
                .markdown_fields()
                .first()
                .map(|f| (*f).to_owned())
                .ok_or_else(|| fail("give the `field`; this collection has no Markdown field".into()))?,
        };
        if data.contains_key(&field) {
            return Err(fail(format!("`{field}` is in `data`, too; use one of the two")));
        }
        let text = texts
            .get(&field)
            .unwrap_or(&current["data"][&field])
            .as_str()
            .ok_or_else(|| fail(format!("`{field}` has no text to change; set it with `data`")))?;
        let old = e["old_text"].as_str().unwrap_or_default();
        let new = e["new_text"].as_str().unwrap_or_default();
        let changed = match text.matches(old).count() {
            1 => text.replacen(old, new, 1),
            0 => return Err(fail(format!("its `old_text` is not in `{field}`"))),
            n => {
                return Err(fail(format!(
                    "its `old_text` is in `{field}` {n} times; include more of the text around it"
                )));
            }
        };
        texts.insert(field, Value::String(changed));
    }
    data.extend(texts);
    Ok(())
}

/// Refuses to move a page that is published in any language: its new place among its siblings would show at
/// once.
fn stays_where_it_is(current: &Value) -> Result<(), ToolFail> {
    let published = current["status"] == "published"
        || current["locales"]
            .as_array()
            .is_some_and(|l| l.iter().any(|v| v["status"] == "published"));
    if published {
        return Err(ToolFail(
            "not allowed: a published page is moved by a person, in the admin. Nothing was saved".into(),
        ));
    }
    Ok(())
}

/// Refuses a change to a draft that will be published by itself. Fields that all languages share, the type
/// and the parent are also written to the drafts of the other languages.
async fn not_scheduled(
    ctx: &Ctx,
    m: &Model,
    id: &str,
    current: &Value,
    data: &Map<String, Value>,
    body: &Value,
) -> Result<(), ToolFail> {
    let check = |e: &Value| match e["publish_at"].as_str() {
        Some(at) => Err(ToolFail(format!(
            "not allowed: this draft is scheduled to be published at {at}, so the change would go online unseen. Ask a \
             person to make it, or to cancel the schedule first. Nothing was saved"
        ))),
        None => Ok(()),
    };
    check(current)?;
    let shared = m.shared_fields();
    let reaches_others = body.get("parent_id").is_some()
        || body.get("type").is_some()
        || data.keys().any(|k| shared.contains(&k.as_str()));
    if !m.localized || !reaches_others {
        return Ok(());
    }
    for v in current["locales"].as_array().into_iter().flatten() {
        let Some(l) = v["locale"].as_str().filter(|l| current["locale"] != **l) else {
            continue;
        };
        let uri = format!("{}/{}?locale={}", entries(m), segment(id), enc(l));
        check(&ctx.request(Method::GET, &uri, None, None).await?)?;
    }
    Ok(())
}

pub(super) async fn start_translation(ctx: &Ctx, args: &Map<String, Value>) -> ToolOut {
    let m = collection_of(ctx, args)?;
    if !m.localized {
        return Err(ToolFail(format!("{} has no language versions", m.name)));
    }
    let id = page_id(ctx, &m, args, true).await?;
    let mut body = json!({ "locale": args["locale"] });
    if let Some(from) = arg(args, "from") {
        body["from"] = json!(from);
    }
    let uri = format!("{}/{}/translations", entries(&m), segment(&id));
    let e = ctx.request(Method::POST, &uri, Some(body), None).await?;
    Ok(saved(ctx, &m, &e, "Started the translation of"))
}

/// Where a person finds an entry in the admin, if there is one. `id` is left out for a singleton.
pub(super) fn edit_url(ctx: &Ctx, m: &Model, id: Option<&str>, locale: Option<&str>) -> Option<String> {
    if !ctx.state.admin_ui() {
        return None;
    }
    let locale = locale.filter(|_| m.localized).map(|l| format!("locale={}", enc(l)));
    let space = ctx.space.as_ref().map(|s| format!("space={}", segment(s)));
    let query: Vec<String> = locale.into_iter().chain(space).collect();
    let query = if query.is_empty() {
        String::new()
    } else {
        format!("?{}", query.join("&"))
    };
    let origin = ctx.state.public_url().unwrap_or_default().trim_end_matches('/');
    let path = match id {
        Some(id) => format!("/admin/c/{}/{}{query}", segment(&m.name), segment(id)),
        None => format!("/admin/s/{}{query}", segment(&m.name)),
    };
    Some(format!("{origin}{}", ctx.state.url(&path)))
}

/// What a tool that wrote answers: where the draft is, not its whole text again.
fn saved(ctx: &Ctx, m: &Model, e: &Value, what: &str) -> (String, Value) {
    let title = m
        .title_field
        .as_ref()
        .and_then(|t| e["data"][t].as_str())
        .unwrap_or(&m.label);
    let id = e["id"].as_str().unwrap_or_default();
    let mut out = json!({ "title": title });
    if let Some(s) = &ctx.space {
        out["space"] = json!(s);
    }
    for k in [
        "id",
        "collection",
        "locale",
        "path",
        "slug",
        "parent_id",
        "type",
        "status",
        "changed",
        "rev",
    ] {
        if let Some(v) = e.get(k) {
            out[k] = v.clone();
        }
    }
    let mut text = format!("{what} “{title}” as a draft.\n\n- id: {id}\n");
    if let Some(p) = e["path"].as_str() {
        text.push_str(&format!("- path: {p}\n"));
    }
    if let Some(l) = e["locale"].as_str() {
        text.push_str(&format!("- locale: {l}\n"));
    }
    text.push_str(&format!("- rev: {}\n", e["rev"]));
    if let Some(url) = edit_url(ctx, m, Some(id), e["locale"].as_str()) {
        text.push_str(&format!("- edit_url: {url}\n"));
        out["edit_url"] = json!(url);
    }
    text.push_str(if e["status"] == "published" {
        "\nReaders still see the version published before, until a person publishes this one."
    } else {
        "\nReaders do not see it until a person publishes it."
    });
    (text, out)
}
