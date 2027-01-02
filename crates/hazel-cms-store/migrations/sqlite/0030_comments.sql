-- What people write about entries. A thread is the row whose id is its thread_id, and the answers to it.
CREATE TABLE hazel_comments (
    id               TEXT PRIMARY KEY NOT NULL,
    thread_id        TEXT NOT NULL,
    collection       TEXT NOT NULL,
    entry_id         TEXT NOT NULL,                    -- and locale: a version's row can become another language's
    locale           TEXT NOT NULL,
    trash_id         TEXT,                             -- while the version is in the trash: its row in hazel_trash
    -- Only on the row that starts the thread:
    field            TEXT,                             -- NULL: about the whole entry
    on_draft         INTEGER NOT NULL DEFAULT 0,       -- about what only those who see drafts see
    rev              INTEGER,                          -- the revision it was written on
    resolved_at      TEXT,
    resolved_by      TEXT,
    resolved_by_name TEXT,
    -- All:
    body             TEXT NOT NULL,
    created_by       TEXT NOT NULL,                    -- empty: that person was deleted
    by_name          TEXT,
    agent            INTEGER NOT NULL DEFAULT 0,       -- written with an API key
    created_at       TEXT NOT NULL,
    edited_at        TEXT,
    deleted_at       TEXT                              -- kept without its text, as later ones answer it
);
CREATE INDEX hazel_comments_entry ON hazel_comments (collection, entry_id, locale, thread_id, id);
CREATE INDEX hazel_comments_thread ON hazel_comments (thread_id, id);
CREATE INDEX hazel_comments_trash ON hazel_comments (trash_id) WHERE trash_id IS NOT NULL;
CREATE INDEX hazel_comments_by ON hazel_comments (created_by);
CREATE INDEX hazel_comments_resolved_by ON hazel_comments (resolved_by) WHERE resolved_by IS NOT NULL;
