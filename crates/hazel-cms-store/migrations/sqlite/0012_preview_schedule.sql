-- M14: scheduled publish and unpublish (per language version), and preview tokens.
ALTER TABLE hazel_entries ADD COLUMN publish_at TEXT;
ALTER TABLE hazel_entries ADD COLUMN unpublish_at TEXT;
-- Who set the schedule: the publish runs as them.
ALTER TABLE hazel_entries ADD COLUMN schedule_by TEXT;
CREATE INDEX hazel_entries_publish_at ON hazel_entries (publish_at) WHERE publish_at IS NOT NULL;
CREATE INDEX hazel_entries_unpublish_at ON hazel_entries (unpublish_at) WHERE unpublish_at IS NOT NULL;

-- A preview link lets the public API serve one entry's draft until it expires. Only the token's
-- SHA-256 is kept.
CREATE TABLE hazel_previews (
    token_hash TEXT PRIMARY KEY NOT NULL,
    collection TEXT NOT NULL,
    entry_id TEXT NOT NULL,
    locale TEXT NOT NULL DEFAULT '',
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL
);
CREATE INDEX hazel_previews_expires ON hazel_previews (expires_at);
