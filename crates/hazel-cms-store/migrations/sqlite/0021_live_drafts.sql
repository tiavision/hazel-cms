-- What people are typing into an entry together, before someone saves it as a revision. One row per
-- language version, only while it differs from the saved draft.
CREATE TABLE hazel_live_drafts (
    entry_id    TEXT PRIMARY KEY NOT NULL REFERENCES hazel_entries (id) ON DELETE CASCADE,
    -- Names this shared text: a copy of another one cannot be joined to it.
    doc         TEXT NOT NULL,
    state       BLOB NOT NULL,       -- the shared text, a Yjs update
    base        BLOB NOT NULL,       -- the same as of the last save it knows
    content     TEXT NOT NULL,       -- what it says, as JSON: the field values, the parent and the type
    people      TEXT NOT NULL,       -- who typed in it since the last save, JSON [[id, name], …]
    updated_at  TEXT NOT NULL
);

-- The names of the others who typed what a revision saved, as a JSON array.
ALTER TABLE hazel_revisions ADD COLUMN also_by TEXT;
