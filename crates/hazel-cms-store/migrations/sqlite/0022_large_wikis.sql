-- For databases with many entries: nothing that a save, a search or a page view does may read them all.

-- A row of the search index cannot be found by its entry, only by its rowid: this table knows it. `title` is the
-- title by the field `title_field`, so that a tree can be listed without reading its pages.
CREATE TABLE hazel_search_docs (
    id          INTEGER PRIMARY KEY,              -- the rowid in hazel_search
    entry_id    TEXT NOT NULL,
    locale      TEXT NOT NULL,
    state       TEXT NOT NULL CHECK (state IN ('draft', 'published')),
    collection  TEXT NOT NULL,
    title       TEXT NOT NULL,
    title_field TEXT,
    UNIQUE (entry_id, locale, state)
);
CREATE INDEX hazel_search_docs_titles ON hazel_search_docs (collection, state, entry_id, locale, title_field, title);

-- `scope_idx` holds a word that stands for the collection and the state, so that a search in one space looks at the
-- pages of that space only.
DROP TABLE hazel_search;
CREATE VIRTUAL TABLE hazel_search USING fts5 (
    title UNINDEXED,
    lead UNINDEXED,
    body UNINDEXED,
    scope_idx,
    title_idx,
    lead_idx,
    body_idx,
    tokenize = 'unicode61 remove_diacritics 2',
    prefix = '2 3'
);
-- Filled again at the next start.
UPDATE hazel_meta SET value = '' WHERE key = 'search_mode';

-- All that a tree shows of a page besides its title. The rows themselves hold the pages' texts and are slow to walk.
CREATE INDEX hazel_entries_tree ON hazel_entries (collection, locale, entry_id, id, parent_id, position, path, slug,
    status, rev, published_rev, published_parent_id, published_path, published_slug, page_type, published_page_type,
    is_public) WHERE path IS NOT NULL;

-- What is in a space, for the size of spaces and for deleting one.
CREATE INDEX hazel_entries_scope ON hazel_entries (substr(collection, instr(collection, '~') + 1), entry_id)
    WHERE instr(collection, '~') > 0;

CREATE INDEX hazel_entries_published_parent ON hazel_entries (published_parent_id) WHERE published_parent_id IS NOT NULL;

-- Lists sort by exactly these expressions.
CREATE INDEX hazel_entries_created ON hazel_entries (collection, created_at);
DROP INDEX hazel_entries_published_at;
CREATE INDEX hazel_entries_published_at ON hazel_entries (collection, COALESCE(published_at, ''));

-- The recent changes of one space.
CREATE INDEX hazel_events_collection ON hazel_events (collection, seq, public);
