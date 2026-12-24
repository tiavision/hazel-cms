-- sintera CMS schema, version 4: the event log behind the SSE streams (M5).

-- One row per change, written in the same transaction as the change. `seq` never repeats
-- (AUTOINCREMENT), so it is the SSE event id a client resumes from. Rows older than the
-- retention are pruned, but the newest row is always kept, so the CMS can tell a client whose
-- `Last-Event-ID` was pruned to reload.
CREATE TABLE sintera_events (
    seq           INTEGER PRIMARY KEY AUTOINCREMENT,
    at            TEXT NOT NULL,
    op            TEXT NOT NULL CHECK (op IN ('create', 'update', 'move', 'publish', 'unpublish', 'delete')),
    collection    TEXT NOT NULL,
    entry_id      TEXT NOT NULL,
    rev           INTEGER,
    path          TEXT,                             -- trees: the path after the change
    old_path      TEXT,                             -- trees: the path before, when it changed
    by            TEXT NOT NULL,
    public        INTEGER NOT NULL DEFAULT 0        -- 1: on the public stream (publish, unpublish, delete of a published entry)
);
CREATE INDEX sintera_events_at ON sintera_events (at);
