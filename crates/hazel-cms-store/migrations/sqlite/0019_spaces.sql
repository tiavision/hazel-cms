-- Shared spaces: sets of entries and files with members of their own. The entries of a space are
-- stored under the collection key `<model>~<scope>`, as personal entries were before (their scope is
-- the owner's id), so no entry changes here. A personal space has no row: it is its owner's.
CREATE TABLE hazel_spaces (
    id          TEXT PRIMARY KEY NOT NULL,
    -- What the space's entries and files are stored under. Random, and never shown outside: whoever
    -- had it as their user id would own the space.
    scope       TEXT NOT NULL UNIQUE,
    name        TEXT NOT NULL,
    -- For public spaces, which do not exist yet: their address, and who may read them.
    slug        TEXT UNIQUE,
    visibility  TEXT NOT NULL DEFAULT 'members' CHECK (visibility IN ('members', 'public')),
    created_by  TEXT NOT NULL,
    created_at  TEXT NOT NULL,
    updated_at  TEXT NOT NULL
);

-- `user_id` is what entries have in `created_by`: a host's own people have no row in hazel_users.
CREATE TABLE hazel_space_members (
    space_id    TEXT NOT NULL REFERENCES hazel_spaces (id) ON DELETE CASCADE,
    user_id     TEXT NOT NULL,
    role        TEXT NOT NULL CHECK (role IN ('owner', 'editor', 'viewer')),
    name        TEXT,
    added_by    TEXT NOT NULL,
    added_at    TEXT NOT NULL,
    PRIMARY KEY (space_id, user_id)
);
CREATE INDEX hazel_space_members_user ON hazel_space_members (user_id);

-- The scope of the space a file belongs to (the uploader's id for a personal one); NULL for the
-- shared library. Replaces `personal`.
ALTER TABLE hazel_media ADD COLUMN space TEXT;
UPDATE hazel_media SET space = created_by WHERE personal = 1;
ALTER TABLE hazel_media DROP COLUMN personal;
CREATE INDEX hazel_media_space ON hazel_media (space);

-- Whether the login provider says that the email address is the person's own. Only then can they
-- be found by it. Filled in when they next sign in.
ALTER TABLE hazel_users ADD COLUMN email_verified INTEGER NOT NULL DEFAULT 0;
