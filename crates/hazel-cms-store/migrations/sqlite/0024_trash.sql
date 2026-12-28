-- Deleted entries, kept with their history until someone restores them or their time is up. They are not in
-- hazel_entries, so no list, tree, search or link finds them, and their slugs and paths are free again.
-- One row per deleted language version.
CREATE TABLE hazel_trash (
    id              TEXT PRIMARY KEY NOT NULL,        -- of the row here: an entry can be deleted more than once
    entry_id        TEXT NOT NULL,
    locale          TEXT NOT NULL,
    collection      TEXT NOT NULL,
    title           TEXT,
    slug            TEXT,
    rev             INTEGER NOT NULL,                 -- the draft is this one of hazel_trash_revisions
    was_published   INTEGER NOT NULL,
    -- Trees: where it was.
    parent_id       TEXT,
    position        TEXT,
    path            TEXT,
    page_type       TEXT,
    created_by      TEXT NOT NULL,
    created_at      TEXT NOT NULL,
    deleted_by      TEXT NOT NULL,
    deleted_by_name TEXT,
    deleted_at      TEXT NOT NULL,
    -- What people had typed into it since its last version: its row of hazel_live_drafts.
    live_doc        TEXT,
    live_state      BLOB,
    live_base       BLOB,
    live_content    TEXT,
    live_people     TEXT
);
CREATE INDEX hazel_trash_collection ON hazel_trash (collection, id);
CREATE INDEX hazel_trash_deleted ON hazel_trash (deleted_at);

-- The columns of hazel_revisions (a column added there belongs here, too), with `trash_id` for `entry_id`.
CREATE TABLE hazel_trash_revisions (
    trash_id        TEXT NOT NULL REFERENCES hazel_trash (id) ON DELETE CASCADE,
    collection      TEXT NOT NULL,
    rev             INTEGER NOT NULL,
    data            TEXT NOT NULL,
    slug            TEXT,
    parent_id       TEXT,
    created_by      TEXT NOT NULL,
    by_name         TEXT,
    created_at      TEXT NOT NULL,
    published       INTEGER NOT NULL DEFAULT 0,
    message         TEXT,
    page_type       TEXT,
    also_by         TEXT,
    PRIMARY KEY (trash_id, rev)
);
