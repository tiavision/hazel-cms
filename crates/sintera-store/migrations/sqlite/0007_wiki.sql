-- sintera CMS schema, version 7: wiki support (M8).

-- Settings the CMS keeps about its own data, such as the search mode the index was built with.
CREATE TABLE sintera_meta (
    key    TEXT PRIMARY KEY,
    value  TEXT NOT NULL
);

-- Links get a locale column for content localization (always '' until then). The table was
-- empty before M8, so it is simply recreated.
DROP TABLE sintera_links;
CREATE TABLE sintera_links (
    source_id  TEXT NOT NULL REFERENCES sintera_entries (id) ON DELETE CASCADE,
    target_id  TEXT NOT NULL,
    field      TEXT NOT NULL,
    state      TEXT NOT NULL CHECK (state IN ('draft', 'published')),
    locale     TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (source_id, state, locale, field, target_id)
);
CREATE INDEX sintera_links_target ON sintera_links (target_id, state);

-- The search index, as the default mode builds it. SQLite only (FTS5). The original text sits
-- beside the indexed text (stems in a language mode) for snippets. The store recreates the
-- table when the configured mode changes, and the CMS then reindexes.
DROP TABLE sintera_search;
CREATE VIRTUAL TABLE sintera_search USING fts5 (
    entry_id UNINDEXED,
    collection UNINDEXED,
    state UNINDEXED,
    locale UNINDEXED,
    title UNINDEXED,
    lead UNINDEXED,
    body UNINDEXED,
    title_idx,
    lead_idx,
    body_idx,
    tokenize = 'unicode61 remove_diacritics 2'
);
-- No mode yet: the first start builds the index for the configured mode from the entries.
INSERT INTO sintera_meta (key, value) VALUES ('search_mode', '');

-- The published copy's Markdown fields as parsed trees (sinter-markdown's Root), with the
-- parser version: {"parser": 1, "fields": {"body": {...}}}.
ALTER TABLE sintera_entries ADD COLUMN published_md TEXT;

-- Entries whose rendered output an event changes indirectly (JSON array, or "all").
ALTER TABLE sintera_events ADD COLUMN affected TEXT;
