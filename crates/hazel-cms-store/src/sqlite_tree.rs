//! Tree reads: navigation nodes and ancestors. SQLite-specific for the title (`json_extract`).

use std::collections::{HashMap, HashSet};

use sqlx::SqlitePool;

use crate::types::{Source, TreeNode};
use crate::{Result, StoreError};

/// Read as one JSON array of arrays: sqlx hands rows over one by one, which takes longer than reading them.
#[derive(serde::Deserialize)]
struct NodeRow {
    id: String,
    locale: String,
    parent_id: Option<String>,
    position: Option<String>,
    path: Option<String>,
    slug: Option<String>,
    title: Option<String>,
    published: u8,
    changed: u8,
    is_public: u8,
    status: String,
    page_type: Option<String>,
}

impl From<NodeRow> for TreeNode {
    fn from(r: NodeRow) -> Self {
        TreeNode {
            id: r.id,
            locale: r.locale,
            parent_id: r.parent_id,
            position: r.position.unwrap_or_default(),
            path: r.path.unwrap_or_default(),
            slug: r.slug.unwrap_or_default(),
            title: r.title,
            published: r.published != 0,
            changed: r.changed != 0,
            is_public: r.is_public != 0,
            status: r.status,
            page_type: r.page_type,
        }
    }
}

pub(crate) fn read_rows<T: serde::de::DeserializeOwned>(json: &str) -> Result<Vec<T>> {
    serde_json::from_str(json).map_err(|e| StoreError::Corrupt(e.to_string()))
}

/// The parent of a page `e` in the copy `source` reads.
fn parent_of(source: Source) -> &'static str {
    match source {
        Source::Draft => "e.parent_id",
        Source::Published => "CASE WHEN e.published_rev IS NOT NULL THEN e.published_parent_id ELSE e.parent_id END",
    }
}

/// Selects nodes for the copy `source` reads, up to the condition on the collection. All but the title comes from the
/// index `hazel_entries_tree` (a published copy exists when there is a `published_rev`), and the title from
/// `hazel_search_docs`. Only a page whose title is not there, or was read from another field, is read itself.
fn select_nodes(source: Source, title_field: Option<&str>) -> Result<String> {
    let parent = parent_of(source);
    let (path, slug, data, ty, state) = match source {
        Source::Draft => ("e.path", "e.slug", "e.data", "e.page_type", "'draft'"),
        Source::Published => (
            "COALESCE(e.published_path, e.path)",
            "COALESCE(e.published_slug, e.slug)",
            "COALESCE(e.published, e.data)",
            "COALESCE(e.published_page_type, e.page_type)",
            "CASE WHEN e.published_rev IS NOT NULL THEN 'published' ELSE 'draft' END",
        ),
    };
    let title = match title_field {
        Some(t) => {
            if !t
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                || t.is_empty()
            {
                return Err(StoreError::Corrupt(format!("invalid field name `{t}`")));
            }
            format!(
                "CASE WHEN d.title_field = '{t}' THEN d.title \
                 WHEN json_type({data}, '$.{t}') = 'text' THEN json_extract({data}, '$.{t}') END"
            )
        }
        None => "NULL".into(),
    };
    Ok(format!(
        "SELECT json_group_array(json_array(COALESCE(e.entry_id, e.id), e.locale, {parent}, e.position, {path}, {slug}, \
           {title}, e.published_rev IS NOT NULL, COALESCE(e.published_rev <> e.rev, 0), \
           e.is_public AND e.published_rev IS NOT NULL, e.status, {ty})) \
         FROM hazel_entries e INDEXED BY hazel_entries_tree \
         LEFT JOIN hazel_search_docs d ON d.collection = e.collection AND d.state = {state} \
           AND d.entry_id = e.entry_id AND d.locale = e.locale \
         WHERE e.path IS NOT NULL AND e.collection = "
    ))
}

/// The pages of a tree, or only the one with the entry id `up_from` and those above it, each once: in the first of
/// `locales` it has (the tree is shared by every language). Reading the published copy, a published version wins over a
/// draft-only one.
async fn read_nodes(
    pool: &SqlitePool,
    collection: &str,
    locales: &[String],
    source: Source,
    title_field: Option<&str>,
    up_from: Option<&str>,
) -> Result<HashMap<String, TreeNode>> {
    let in_locales = |qb: &mut sqlx::QueryBuilder<sqlx::Sqlite>| {
        qb.push(" AND e.locale IN (''");
        for l in locales {
            qb.push(", ").push_bind(l.clone());
        }
        qb.push(")");
    };
    let mut qb: sqlx::QueryBuilder<sqlx::Sqlite> = sqlx::QueryBuilder::new("");
    if let Some(id) = up_from {
        // All the way up in one query. Languages may have different parents, so this can find pages too many, but none
        // twice: a chain that leads back to itself ends.
        let parent = parent_of(source);
        qb.push("WITH RECURSIVE up (id) AS (SELECT ").push_bind(id.to_owned());
        qb.push(format_args!(
            " UNION SELECT {parent} FROM up CROSS JOIN hazel_entries e INDEXED BY hazel_entries_tree \
             WHERE e.path IS NOT NULL AND e.entry_id = up.id AND {parent} IS NOT NULL AND e.collection = "
        ))
        .push_bind(collection.to_owned());
        in_locales(&mut qb);
        qb.push(") ");
    }
    qb.push(select_nodes(source, title_field)?)
        .push_bind(collection.to_owned());
    in_locales(&mut qb);
    if up_from.is_some() {
        qb.push(" AND e.entry_id IN (SELECT id FROM up)");
    }
    let rows: String = qb.build_query_scalar().fetch_one(pool).await?;
    let rows: Vec<NodeRow> = read_rows(&rows)?;
    let rank = |n: &TreeNode| {
        let published_first = source == Source::Published && !n.published;
        (
            published_first,
            locales.iter().position(|l| *l == n.locale).unwrap_or(locales.len()),
        )
    };
    let mut best: HashMap<String, TreeNode> = HashMap::new();
    for n in rows.into_iter().map(TreeNode::from) {
        match best.get(&n.id) {
            Some(o) if rank(o) <= rank(&n) => {}
            _ => {
                best.insert(n.id.clone(), n);
            }
        }
    }
    Ok(best)
}

/// Every page of a tree.
pub(crate) async fn nodes(
    pool: &SqlitePool,
    collection: &str,
    locales: &[String],
    source: Source,
    title_field: Option<&str>,
) -> Result<Vec<TreeNode>> {
    let all = read_nodes(pool, collection, locales, source, title_field, None).await?;
    let mut out: Vec<TreeNode> = all.into_values().collect();
    out.sort_by(|a, b| a.position.cmp(&b.position).then_with(|| a.id.cmp(&b.id)));
    Ok(out)
}

/// Trees are at most this deep when walking up; a deeper chain means corrupt data.
const MAX_DEPTH: i64 = 256;

/// The ancestors of a page, root first, each in the first of `locales` it has. What is published may lead back to a page
/// already passed where languages were published at different times: there, they end.
pub(crate) async fn ancestors(
    pool: &SqlitePool,
    collection: &str,
    id: &str,
    locales: &[String],
    source: Source,
    title_field: Option<&str>,
) -> Result<Vec<TreeNode>> {
    let mut found = read_nodes(pool, collection, locales, source, title_field, Some(id)).await?;
    let mut out: Vec<TreeNode> = Vec::new();
    let mut next = found.remove(id).and_then(|n| n.parent_id);
    while let Some(n) = next.and_then(|p| found.remove(&p)) {
        next = n.parent_id.clone();
        out.push(n);
    }
    out.reverse();
    Ok(out)
}

// ---- Draft paths of a tree shared by every language ----

/// A draft path that [`repath`] changed.
#[derive(Debug, Clone)]
pub(crate) struct PathChange {
    pub row_id: String,
    pub new: String,
}

struct PathEntry {
    parent: Option<String>,
    /// The entry's first version (its row id is the entry id), the last fallback for a slug.
    first: Option<String>,
    /// locale → slug
    slugs: HashMap<String, String>,
}

/// The page tree is one for every language: parent and order belong to the entry. A version's
/// path is built from the slugs of its ancestors in its language, using an ancestor's
/// `default_locale` slug (else its first version's) where it has no version in that language.
/// Recomputes the draft paths that a change to the entry `changed` can touch, its own and those below it, or with `None`
/// every one of the collection, and writes the ones that changed.
pub(crate) async fn repath(
    conn: &mut sqlx::SqliteConnection,
    collection: &str,
    default_locale: &str,
    changed: Option<&str>,
) -> Result<Vec<PathChange>> {
    /// Row id, entry id, language, slug, parent, path.
    type PathRow = (String, String, String, Option<String>, Option<String>, Option<String>);
    let rows: String = match changed {
        None => {
            sqlx::query_scalar(
                "SELECT json_group_array(json_array(id, COALESCE(entry_id, id), locale, slug, parent_id, path)) \
                 FROM hazel_entries INDEXED BY hazel_entries_tree WHERE collection = ? AND path IS NOT NULL",
            )
            .bind(collection)
            .fetch_one(&mut *conn)
            .await?
        }
        // Those above are read, too: paths are made from their slugs.
        Some(id) => {
            sqlx::query_scalar(
                "WITH RECURSIVE down (id) AS (SELECT ?2 UNION SELECT e.entry_id \
                   FROM down CROSS JOIN hazel_entries e INDEXED BY hazel_entries_parent \
                   WHERE e.parent_id = down.id AND +e.collection = ?1 AND e.path IS NOT NULL), \
                 up (id) AS (SELECT ?2 UNION SELECT e.parent_id \
                   FROM up CROSS JOIN hazel_entries v INDEXED BY hazel_entries_variant \
                   CROSS JOIN hazel_entries e INDEXED BY hazel_entries_tree \
                   WHERE v.entry_id = up.id AND e.collection = ?1 AND e.locale = v.locale AND e.entry_id = v.entry_id \
                     AND e.path IS NOT NULL AND e.parent_id IS NOT NULL) \
                 SELECT json_group_array(json_array(e.id, e.entry_id, e.locale, e.slug, e.parent_id, e.path)) \
                 FROM (SELECT id FROM down UNION SELECT id FROM up) s \
                 CROSS JOIN hazel_entries v INDEXED BY hazel_entries_variant \
                 CROSS JOIN hazel_entries e INDEXED BY hazel_entries_tree \
                 WHERE v.entry_id = s.id AND e.collection = ?1 AND e.locale = v.locale AND e.entry_id = v.entry_id \
                   AND e.path IS NOT NULL",
            )
            .bind(collection)
            .bind(id)
            .fetch_one(&mut *conn)
            .await?
        }
    };
    let rows: Vec<PathRow> = read_rows(&rows)?;
    let mut entries: HashMap<String, PathEntry> = HashMap::new();
    for (row, entry_id, locale, slug, parent, _) in &rows {
        let e = entries.entry(entry_id.clone()).or_insert_with(|| PathEntry {
            parent: parent.clone(),
            first: None,
            slugs: HashMap::new(),
        });
        if row == entry_id {
            e.first = Some(locale.clone());
            e.parent = parent.clone();
        }
        e.slugs
            .insert(locale.clone(), slug.clone().unwrap_or_else(|| entry_id.clone()));
    }
    let mut memo: HashMap<(String, String), String> = HashMap::new();
    let mut changes = Vec::new();
    for (row, entry_id, locale, _, _, old) in rows {
        let new = effective_path(&entries, &entry_id, &locale, default_locale, &mut memo, 0)?;
        if old.as_deref() != Some(new.as_str()) {
            changes.push(PathChange { row_id: row, new });
        }
    }
    // Two steps, so that paths that trade places never collide on the unique index.
    for c in &changes {
        sqlx::query("UPDATE hazel_entries SET path = ? WHERE id = ?")
            .bind(format!("\u{1}{}", c.row_id))
            .bind(&c.row_id)
            .execute(&mut *conn)
            .await?;
    }
    for c in &changes {
        sqlx::query("UPDATE hazel_entries SET path = ? WHERE id = ?")
            .bind(&c.new)
            .bind(&c.row_id)
            .execute(&mut *conn)
            .await
            .map_err(|e| crate::sqlite::map_unique(e, true))?;
    }
    Ok(changes)
}

/// A page whose published subpages are looked for.
struct Above {
    /// The public path of the nearest published page, from this one up.
    path: String,
    /// How many pages lie between that one and the subpages: this one and those above it that are not published.
    between: usize,
}

/// The public paths of the pages published below `id`, in `locale`, follow it to `path`, where it is published now.
/// `moved`: that is another path than before (or it was not published). Then the pages below it that are not
/// published (in this language) lead on to those below them, which keep the slugs they were published with.
pub(crate) async fn lead_published(
    conn: &mut sqlx::SqliteConnection,
    collection: &str,
    locale: &str,
    id: &str,
    path: &str,
    moved: bool,
) -> Result<()> {
    /// Row id, entry id, published parent, public path, public slug.
    type Below = (String, String, String, String, Option<String>);
    let mut seen = HashSet::from([id.to_owned()]);
    let top = Above {
        path: path.to_owned(),
        between: 0,
    };
    let mut level = HashMap::from([(id.to_owned(), top)]);
    // Row id, entry id, old path, new path.
    let mut changes: Vec<(String, String, String, String)> = Vec::new();
    while !level.is_empty() {
        let ids = serde_json::to_string(&level.keys().collect::<Vec<_>>()).expect("strings serialize");
        let mut next = HashMap::new();
        let published: Vec<Below> = sqlx::query_as(
            "SELECT e.id, e.entry_id, e.published_parent_id, e.published_path, e.published_slug \
             FROM json_each(?) above CROSS JOIN hazel_entries e ON e.published_parent_id = above.value \
             WHERE +e.collection = ? AND e.locale = ? AND e.published_path IS NOT NULL",
        )
        .bind(&ids)
        .bind(collection)
        .bind(locale)
        .fetch_all(&mut *conn)
        .await?;
        for (row, entry, parent, old, slug) in published {
            let Some(above) = level.get(&parent) else { continue };
            let own = match slug {
                Some(slug) if above.between == 0 => slug,
                _ => {
                    let mut last: Vec<&str> = old.rsplit('/').take(above.between + 1).collect();
                    last.reverse();
                    last.join("/")
                }
            };
            let new = format!("{}/{own}", above.path);
            // Those below a page that is where it belongs are, too.
            if new == old || !seen.insert(entry.clone()) {
                continue;
            }
            let here = Above {
                path: new.clone(),
                between: 0,
            };
            next.insert(entry.clone(), here);
            changes.push((row, entry, old, new));
        }
        if moved {
            let unpublished: Vec<(String, String)> = sqlx::query_as(
                "SELECT DISTINCT e.entry_id, e.parent_id \
                 FROM json_each(?) above CROSS JOIN hazel_entries e ON e.parent_id = above.value \
                 WHERE +e.collection = ? AND NOT EXISTS (SELECT 1 FROM hazel_entries p \
                   WHERE p.entry_id = e.entry_id AND p.locale = ? AND p.published_path IS NOT NULL)",
            )
            .bind(&ids)
            .bind(collection)
            .bind(locale)
            .fetch_all(&mut *conn)
            .await?;
            for (entry, parent) in unpublished {
                let Some(above) = level.get(&parent) else { continue };
                if seen.insert(entry.clone()) {
                    let here = Above {
                        path: above.path.clone(),
                        between: above.between + 1,
                    };
                    next.insert(entry, here);
                }
            }
        }
        level = next;
    }
    for (_, entry, old, _) in &changes {
        crate::sqlite_addresses::remember_at(conn, collection, locale, old, entry).await?;
    }
    // Two steps, as in `repath`.
    for temporary in [true, false] {
        for (row, _, _, new) in &changes {
            let path = if temporary { format!("\u{1}{row}") } else { new.clone() };
            sqlx::query("UPDATE hazel_entries SET published_path = ? WHERE id = ?")
                .bind(path)
                .bind(row)
                .execute(&mut *conn)
                .await
                .map_err(|e| crate::sqlite::map_unique(e, true))?;
        }
    }
    Ok(())
}

/// Checks that `parent`, which `id` is published below next, is not itself published below `id` in `locale`: after two
/// pages changed places, the upper one has to be published first.
pub(crate) async fn check_not_published_below(
    conn: &mut sqlx::SqliteConnection,
    collection: &str,
    locale: &str,
    id: &str,
    parent: &str,
) -> Result<()> {
    let mut up = Some(parent.to_owned());
    for _ in 0..MAX_DEPTH {
        let Some(p) = up else { return Ok(()) };
        if p == id {
            return Err(StoreError::PublishedBelow);
        }
        up = sqlx::query_scalar(
            "SELECT published_parent_id FROM hazel_entries WHERE +collection = ? AND entry_id = ? AND locale = ?",
        )
        .bind(collection)
        .bind(&p)
        .bind(locale)
        .fetch_optional(&mut *conn)
        .await?
        .flatten();
    }
    Ok(())
}

fn effective_path(
    entries: &HashMap<String, PathEntry>,
    id: &str,
    locale: &str,
    default_locale: &str,
    memo: &mut HashMap<(String, String), String>,
    depth: i64,
) -> Result<String> {
    if depth > MAX_DEPTH {
        return Err(StoreError::Cycle);
    }
    let key = (id.to_owned(), locale.to_owned());
    if let Some(p) = memo.get(&key) {
        return Ok(p.clone());
    }
    let Some(e) = entries.get(id) else {
        return Err(StoreError::ParentNotFound);
    };
    let slug = e
        .slugs
        .get(locale)
        .or_else(|| e.slugs.get(default_locale))
        .or_else(|| e.first.as_ref().and_then(|f| e.slugs.get(f)))
        .or_else(|| e.slugs.values().min())
        .cloned()
        .unwrap_or_else(|| id.to_owned());
    let path = match &e.parent {
        Some(p) if entries.contains_key(p) => {
            format!(
                "{}/{slug}",
                effective_path(entries, p, locale, default_locale, memo, depth + 1)?
            )
        }
        _ => slug,
    };
    memo.insert(key, path.clone());
    Ok(path)
}

/// Whether `candidate` is `id` or lies below it (a move there would make a cycle).
pub(crate) async fn is_in_subtree(
    conn: &mut sqlx::SqliteConnection,
    collection: &str,
    candidate: &str,
    id: &str,
) -> Result<bool> {
    let mut cur = Some(candidate.to_owned());
    for _ in 0..MAX_DEPTH {
        let Some(c) = cur else { return Ok(false) };
        if c == id {
            return Ok(true);
        }
        cur = sqlx::query_scalar(
            "SELECT parent_id FROM hazel_entries WHERE +collection = ? AND entry_id = ? AND path IS NOT NULL LIMIT 1",
        )
        .bind(collection)
        .bind(&c)
        .fetch_optional(&mut *conn)
        .await?
        .flatten();
    }
    Err(StoreError::Cycle)
}

/// Checks that a tree page `parent_id` exists (in any language).
pub(crate) async fn parent_exists(conn: &mut sqlx::SqliteConnection, collection: &str, parent_id: &str) -> Result<()> {
    let found: Option<i64> = sqlx::query_scalar(
        "SELECT 1 FROM hazel_entries WHERE +collection = ? AND entry_id = ? AND path IS NOT NULL LIMIT 1",
    )
    .bind(collection)
    .bind(parent_id)
    .fetch_optional(&mut *conn)
    .await?;
    found.map(|_| ()).ok_or(StoreError::ParentNotFound)
}

/// The path of a new page `slug` below `parent`, which must exist (in any language). `None` when `parent` has no version
/// in `locale`: then it is made of slugs in other languages, which [`repath`] finds (and refuses a tree that is too deep).
pub(crate) async fn path_below(
    conn: &mut sqlx::SqliteConnection,
    collection: &str,
    parent: &str,
    locale: &str,
    slug: &str,
) -> Result<Option<String>> {
    let found: Vec<(String, String)> = sqlx::query_as(
        "SELECT locale, path FROM hazel_entries WHERE +collection = ? AND entry_id = ? AND path IS NOT NULL",
    )
    .bind(collection)
    .bind(parent)
    .fetch_all(&mut *conn)
    .await?;
    if found.is_empty() {
        return Err(StoreError::ParentNotFound);
    }
    let too_deep = |path: &str| path.matches('/').count() as i64 >= MAX_DEPTH - 1;
    let above = found.into_iter().find(|(l, path)| l == locale && !too_deep(path));
    Ok(above.map(|(_, path)| format!("{path}/{slug}")))
}

/// The last position among the children of `parent` (the top level for `None`), in any language.
pub(crate) async fn last_position(
    conn: &mut sqlx::SqliteConnection,
    collection: &str,
    parent: Option<&str>,
) -> Result<Option<String>> {
    Ok(match parent {
        Some(p) => {
            sqlx::query_scalar("SELECT MAX(position) FROM hazel_entries WHERE +collection = ? AND parent_id = ?")
                .bind(collection)
                .bind(p)
                .fetch_one(&mut *conn)
                .await?
        }
        None => {
            sqlx::query_scalar(
                "SELECT MAX(position) FROM hazel_entries INDEXED BY hazel_entries_top \
             WHERE collection = ? AND parent_id IS NULL AND path IS NOT NULL",
            )
            .bind(collection)
            .fetch_one(&mut *conn)
            .await?
        }
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{EntryDelete, EntryMove, EntryUpdate, Lookup, NewEntry, SqliteStore, Store};

    /// The same numbers on every run.
    struct Dice(u64);

    impl Dice {
        fn below(&mut self, n: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) as usize % n
        }
    }

    /// Each change recomputes only the paths it can touch. After any of them, doing it for the whole tree changes nothing.
    #[tokio::test]
    async fn no_path_is_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(&dir.path().join("t.db")).await.unwrap();
        store.migrate().await.unwrap();
        store.normalize_locales("pages", true, "en").await.unwrap();
        let locales = ["de", "en", "fr"];
        let mut dice = Dice(7);
        // Entry id and language.
        let mut versions: Vec<(String, &str)> = Vec::new();
        let (mut done, mut led) = ([0; 5], 0);
        for i in 0..600 {
            let at = hazel_cms_core::time::now();
            let slug = Some(format!("s{i}"));
            let data = json!({ "title": "x" }).as_object().unwrap().clone();
            let op = if versions.len() < 10 { 0 } else { dice.below(5) };
            let any = (!versions.is_empty()).then(|| versions[dice.below(versions.len())].clone());
            let other = (!versions.is_empty()).then(|| versions[dice.below(versions.len())].0.clone());
            let ok = match (op, any) {
                // A page, or a page in another language.
                (0 | 1, any) => {
                    let locale = locales[dice.below(3)];
                    let id = match any {
                        Some((id, _)) if op == 1 => id,
                        _ => hazel_cms_core::entry::new_id(),
                    };
                    let new = NewEntry {
                        id: id.clone(),
                        locale: locale.into(),
                        collection: "pages".into(),
                        slug,
                        data,
                        tree: true,
                        parent_id: other.filter(|o| op == 0 && *o != id),
                        page_type: None,
                        by: "ann".into(),
                        at,
                        revision: Default::default(),
                        derived: Default::default(),
                        publish: None,
                    };
                    let ok = store.create_entry(new).await.is_ok();
                    if ok {
                        versions.push((id, locale));
                    }
                    ok
                }
                (2, Some((id, locale))) => {
                    let parent_id = (dice.below(3) == 0).then(|| other.filter(|o| *o != id));
                    let update = EntryUpdate {
                        collection: "pages".into(),
                        id,
                        locale: locale.into(),
                        expected_rev: None,
                        data,
                        slug,
                        tree: true,
                        parent_id,
                        page_type: None,
                        shared: Default::default(),
                        retyped: vec![],
                        by: "ann".into(),
                        at,
                        revision: Default::default(),
                        derived: Default::default(),
                        publish: None,
                    };
                    store.update_entry(update).await.is_ok()
                }
                (3, Some((id, locale))) => {
                    let mv = EntryMove {
                        collection: "pages".into(),
                        id,
                        locale: locale.into(),
                        expected_rev: None,
                        parent_id: other,
                        after: None,
                        by: "ann".into(),
                        at,
                        revision: Default::default(),
                    };
                    store.move_entry(mv).await.is_ok()
                }
                (_, Some((id, locale))) => {
                    let gone = EntryDelete {
                        collection: "pages".into(),
                        id: id.clone(),
                        locale: locale.into(),
                        expected_rev: None,
                        by: "ann".into(),
                        by_name: None,
                        at,
                    };
                    let ok = store.delete_entry(gone).await.is_ok();
                    if ok {
                        versions.retain(|v| *v != (id.clone(), locale));
                    }
                    ok
                }
                _ => unreachable!("there are pages from the first step on"),
            };
            done[op] += usize::from(ok);
            let mut conn = store.pool().acquire().await.unwrap();
            let missed = repath(&mut conn, "pages", "en", None).await.unwrap();
            assert!(missed.is_empty(), "step {i}, operation {op}: {missed:?}");
        }
        for (id, locale) in &versions {
            let e = store.get_entry("pages", locale, Lookup::Id(id)).await.unwrap().unwrap();
            led += usize::from(e.path.unwrap().matches('/').count() > 1);
        }
        assert!(done.iter().all(|n| *n > 20), "{done:?}");
        assert!(led > 20, "the tree is deep: {led}");
    }
}
