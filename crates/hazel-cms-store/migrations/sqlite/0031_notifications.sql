-- Who a comment mentions: a JSON array of {"id", "name"}.
ALTER TABLE hazel_comments ADD COLUMN mentions TEXT NOT NULL DEFAULT '[]';

-- What people hear about comments: a row per comment and person. They see them by thread.
CREATE TABLE hazel_notifications (
    seq         INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id     TEXT NOT NULL,                     -- as in created_by: a host's people have the host's id
    comment_id  TEXT NOT NULL REFERENCES hazel_comments (id) ON DELETE CASCADE,
    reason      TEXT NOT NULL CHECK (reason IN ('mention', 'reply', 'thread')),
    read_at     TEXT,
    UNIQUE (user_id, comment_id)
);
CREATE INDEX hazel_notifications_comment ON hazel_notifications (comment_id);
CREATE INDEX hazel_notifications_read ON hazel_notifications (read_at) WHERE read_at IS NOT NULL;
