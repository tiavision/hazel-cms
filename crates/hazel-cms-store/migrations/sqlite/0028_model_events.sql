-- hazel-cms schema, version 28: changes to content types in the event log.

-- A content type created, changed or deleted through the admin API is an event of the op `model`: `collection` is its
-- name, `entry_id` is empty. SQLite cannot change a CHECK, so the table is made anew. `seq` stays what it is for every
-- row, and goes on from there.
CREATE TABLE hazel_events_new (
    seq           INTEGER PRIMARY KEY AUTOINCREMENT,
    at            TEXT NOT NULL,
    op            TEXT NOT NULL CHECK (op IN ('create', 'update', 'move', 'publish', 'unpublish', 'delete', 'model')),
    collection    TEXT NOT NULL,
    entry_id      TEXT NOT NULL,
    rev           INTEGER,
    path          TEXT,
    old_path      TEXT,
    by            TEXT NOT NULL,
    public        INTEGER NOT NULL DEFAULT 0,
    affected      TEXT,
    page_type     TEXT,
    locale        TEXT NOT NULL DEFAULT '',
    title         TEXT
);
INSERT INTO hazel_events_new (seq, at, op, collection, entry_id, rev, path, old_path, by, public, affected, page_type, locale, title)
SELECT seq, at, op, collection, entry_id, rev, path, old_path, by, public, affected, page_type, locale, title FROM hazel_events;
DROP TABLE hazel_events;
ALTER TABLE hazel_events_new RENAME TO hazel_events;
CREATE INDEX hazel_events_at ON hazel_events (at);
CREATE INDEX hazel_events_collection ON hazel_events (collection, seq, public);
