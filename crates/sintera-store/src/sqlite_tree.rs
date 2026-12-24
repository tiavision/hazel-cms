//! Tree reads: navigation nodes and ancestors. SQLite-specific for the title (`json_extract`).

use sqlx::SqlitePool;

use crate::types::{Source, TreeNode};
use crate::{Result, StoreError};

#[derive(sqlx::FromRow)]
struct NodeRow {
    id: String,
    parent_id: Option<String>,
    position: Option<String>,
    path: Option<String>,
    slug: Option<String>,
    title: Option<String>,
    published: bool,
    status: String,
    page_type: Option<String>,
}

impl From<NodeRow> for TreeNode {
    fn from(r: NodeRow) -> Self {
        TreeNode {
            id: r.id,
            parent_id: r.parent_id,
            position: r.position.unwrap_or_default(),
            path: r.path.unwrap_or_default(),
            slug: r.slug.unwrap_or_default(),
            title: r.title,
            published: r.published,
            status: r.status,
            page_type: r.page_type,
        }
    }
}

/// The columns of a node, for the copy `source` reads. The title is read with `json_extract`
/// only when it is a string.
fn node_columns(source: Source, title_field: Option<&str>) -> Result<String> {
    let (parent, path, slug, data, ty) = match source {
        Source::Draft => ("e.parent_id", "e.path", "e.slug", "e.data", "e.page_type"),
        Source::Published => (
            "CASE WHEN e.published IS NOT NULL THEN e.published_parent_id ELSE e.parent_id END",
            "COALESCE(e.published_path, e.path)",
            "COALESCE(e.published_slug, e.slug)",
            "COALESCE(e.published, e.data)",
            "COALESCE(e.published_page_type, e.page_type)",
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
            format!("CASE WHEN json_type({data}, '$.{t}') = 'text' THEN json_extract({data}, '$.{t}') END")
        }
        None => "NULL".into(),
    };
    // Parent columns hold the parent variant's row; nodes name entry ids.
    Ok(format!(
        "COALESCE(e.entry_id, e.id) AS id, (SELECT p.entry_id FROM sintera_entries p WHERE p.id = {parent}) AS parent_id, e.position AS position, {path} AS path, {slug} AS slug, \
         {title} AS title, e.published IS NOT NULL AS published, e.status AS status, {ty} AS page_type"
    ))
}

pub(crate) async fn nodes(
    pool: &SqlitePool,
    collection: &str,
    locale: &str,
    source: Source,
    title_field: Option<&str>,
) -> Result<Vec<TreeNode>> {
    let cols = node_columns(source, title_field)?;
    let rows: Vec<NodeRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {cols} FROM sintera_entries e WHERE e.collection = ? AND e.locale = ? AND e.path IS NOT NULL"
    )))
    .bind(collection)
    .bind(locale)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(TreeNode::from).collect())
}

/// Trees are at most this deep when walking up; a deeper chain means corrupt data.
const MAX_DEPTH: i64 = 256;

pub(crate) async fn ancestors(
    pool: &SqlitePool,
    collection: &str,
    id: &str,
    locale: &str,
    source: Source,
    title_field: Option<&str>,
) -> Result<Vec<TreeNode>> {
    let cols = node_columns(source, title_field)?;
    let parent = |t: &str| match source {
        Source::Draft => format!("{t}.parent_id"),
        Source::Published => {
            format!("CASE WHEN {t}.published IS NOT NULL THEN {t}.published_parent_id ELSE {t}.parent_id END")
        }
    };
    // Portable recursive CTE (SQLite and Postgres).
    let sql = format!(
        "WITH RECURSIVE up(id, depth) AS ( \
           SELECT {start}, 1 FROM sintera_entries s WHERE s.collection = ? AND s.entry_id = ? AND s.locale = ? \
           UNION ALL \
           SELECT {step}, up.depth + 1 FROM sintera_entries p JOIN up ON p.id = up.id \
           WHERE up.depth < {MAX_DEPTH} \
         ) \
         SELECT {cols} FROM up JOIN sintera_entries e ON e.id = up.id \
         WHERE e.collection = ? ORDER BY up.depth DESC",
        start = parent("s"),
        step = parent("p"),
    );
    let rows: Vec<NodeRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(collection)
        .bind(id)
        .bind(locale)
        .bind(collection)
        .fetch_all(pool)
        .await?;
    Ok(rows.into_iter().map(TreeNode::from).collect())
}
