-- sintera CMS schema, version 3: revisions, and the published copy's own place in the tree (M4).

-- Every saved state of an entry's draft, newest `rev` last. The current draft is the row with
-- the entry's `rev`. Old rows are pruned per entry, except those that were ever published.
CREATE TABLE sintera_revisions (
    entry_id      TEXT NOT NULL REFERENCES sintera_entries (id) ON DELETE CASCADE,
    collection    TEXT NOT NULL,
    rev           INTEGER NOT NULL,
    data          TEXT NOT NULL,                    -- the draft at this revision, JSON object
    slug          TEXT,
    parent_id     TEXT,                             -- trees: the parent at this revision
    created_by    TEXT NOT NULL,
    by_name       TEXT,                             -- the author's display name when saved
    created_at    TEXT NOT NULL,
    published     INTEGER NOT NULL DEFAULT 0,       -- 1 once this revision was published
    message       TEXT,                             -- edit summary (M8)
    PRIMARY KEY (entry_id, rev)
);

-- What the public API serves: the slug, parent and path as of the last publish. A draft can
-- be renamed or moved without changing the public URL until it is published.
ALTER TABLE sintera_entries ADD COLUMN published_slug TEXT;
ALTER TABLE sintera_entries ADD COLUMN published_parent_id TEXT;
ALTER TABLE sintera_entries ADD COLUMN published_path TEXT;

UPDATE sintera_entries
SET published_slug = slug, published_parent_id = parent_id, published_path = path
WHERE published IS NOT NULL;

CREATE UNIQUE INDEX sintera_entries_published_slug ON sintera_entries (collection, published_slug)
    WHERE published_path IS NULL AND published_slug IS NOT NULL AND published IS NOT NULL;
CREATE UNIQUE INDEX sintera_entries_published_path ON sintera_entries (collection, published_path)
    WHERE published_path IS NOT NULL;

-- Existing entries start their history with the current draft, and the published copy when
-- it is an older revision.
INSERT INTO sintera_revisions (entry_id, collection, rev, data, slug, parent_id, created_by, created_at, published)
SELECT id, collection, rev, data, slug, parent_id, updated_by, updated_at,
       CASE WHEN published_rev = rev THEN 1 ELSE 0 END
FROM sintera_entries;

INSERT INTO sintera_revisions (entry_id, collection, rev, data, slug, parent_id, created_by, created_at, published)
SELECT id, collection, published_rev, published, slug, parent_id, updated_by, COALESCE(published_at, updated_at), 1
FROM sintera_entries
WHERE published IS NOT NULL AND published_rev IS NOT NULL AND published_rev <> rev;
