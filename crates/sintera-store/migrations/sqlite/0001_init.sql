-- sintera CMS schema, version 1.
-- Every table is prefixed `sintera_` so the CMS can share a database file with a host app.
-- Applied migrations are recorded in `sintera_migrations`, never in sqlx's `_sqlx_migrations`.
-- Keep the SQL portable to Postgres except where a comment says otherwise.

-- Entries: JSON documents with system columns beside them. No table is created per collection.
CREATE TABLE sintera_entries (
    id            TEXT PRIMARY KEY,                 -- ULID
    collection    TEXT NOT NULL,
    slug          TEXT,
    status        TEXT NOT NULL CHECK (status IN ('draft', 'published', 'archived')),
    data          TEXT NOT NULL,                    -- current draft, JSON object
    published     TEXT,                             -- last published copy, JSON object or NULL
    rev           INTEGER NOT NULL,                 -- increments on every save of `data`
    published_rev INTEGER,                          -- the `rev` that `published` was copied from
    -- Tree collections (wiki pages). NULL for other collections.
    parent_id     TEXT REFERENCES sintera_entries (id),
    position      TEXT,                             -- fractional index among siblings
    path          TEXT,                             -- slugs joined by '/'
    created_by    TEXT NOT NULL,
    updated_by    TEXT NOT NULL,
    created_at    TEXT NOT NULL,                    -- RFC 3339 UTC, millisecond precision
    updated_at    TEXT NOT NULL,
    published_at  TEXT
);

-- Slugs are unique per flat collection; in a tree, the path is unique (so slugs are unique
-- among siblings).
CREATE UNIQUE INDEX sintera_entries_slug ON sintera_entries (collection, slug)
    WHERE path IS NULL AND slug IS NOT NULL;
CREATE UNIQUE INDEX sintera_entries_path ON sintera_entries (collection, path)
    WHERE path IS NOT NULL;
CREATE INDEX sintera_entries_parent ON sintera_entries (parent_id, position);
CREATE INDEX sintera_entries_updated ON sintera_entries (collection, updated_at);
CREATE INDEX sintera_entries_published_at ON sintera_entries (collection, published_at);

-- Links between entries, from Markdown `entry:` links and relation fields. Maintained on every
-- save and publish from M8; created now so no later migration is needed.
CREATE TABLE sintera_links (
    source_id  TEXT NOT NULL REFERENCES sintera_entries (id) ON DELETE CASCADE,
    target_id  TEXT NOT NULL,
    field      TEXT NOT NULL,
    state      TEXT NOT NULL CHECK (state IN ('draft', 'published')),
    PRIMARY KEY (source_id, state, field, target_id)
);
CREATE INDEX sintera_links_target ON sintera_links (target_id, state);

-- Full-text search (M8). SQLite only: a Postgres backend uses tsvector behind the same
-- storage trait methods.
CREATE VIRTUAL TABLE sintera_search USING fts5 (
    entry_id UNINDEXED,
    collection UNINDEXED,
    state UNINDEXED,
    title,
    body,
    tokenize = 'unicode61 remove_diacritics 2'
);
