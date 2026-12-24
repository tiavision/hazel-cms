-- sintera CMS schema, version 6: webhooks and their delivery log (M7).

-- `secret` is encrypted by the HTTP layer (the key lives outside the database). `collections`
-- and `ops` are JSON arrays; an empty array means all. `last_seq` is the newest event of the
-- event log this webhook has looked at, so deliveries resume after a restart.
CREATE TABLE sintera_webhooks (
    id          TEXT PRIMARY KEY,
    name        TEXT NOT NULL,
    url         TEXT NOT NULL,
    secret      TEXT NOT NULL,
    collections TEXT NOT NULL DEFAULT '[]',
    ops         TEXT NOT NULL DEFAULT '[]',
    drafts      INTEGER NOT NULL DEFAULT 0,  -- 0: only changes the public site sees
    active      INTEGER NOT NULL DEFAULT 1,
    last_seq    INTEGER NOT NULL DEFAULT 0,
    created_by  TEXT NOT NULL,
    created_at  TEXT NOT NULL,
    updated_at  TEXT NOT NULL
);

-- One row per POST the CMS makes (or will make). Pending rows survive a restart.
CREATE TABLE sintera_webhook_deliveries (
    id              TEXT PRIMARY KEY,
    webhook_id      TEXT NOT NULL REFERENCES sintera_webhooks (id) ON DELETE CASCADE,
    payload         TEXT NOT NULL,
    event_count     INTEGER NOT NULL,
    status          TEXT NOT NULL CHECK (status IN ('pending', 'delivered', 'failed')),
    attempts        INTEGER NOT NULL DEFAULT 0,
    next_attempt_at TEXT,
    last_attempt_at TEXT,
    response_status INTEGER,
    error           TEXT,
    created_at      TEXT NOT NULL
);
CREATE INDEX sintera_webhook_deliveries_webhook ON sintera_webhook_deliveries (webhook_id, created_at);
CREATE INDEX sintera_webhook_deliveries_due ON sintera_webhook_deliveries (status, next_attempt_at);
