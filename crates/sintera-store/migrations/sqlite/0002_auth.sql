-- sintera CMS schema, version 2: users, sessions, API keys and the audit log (M2).

-- People who have signed in, keyed by (issuer, subject). For a host app's own identity the
-- issuer is `host` and the subject is the host's principal id.
CREATE TABLE sintera_users (
    id            TEXT PRIMARY KEY,                 -- ULID
    issuer        TEXT NOT NULL,
    subject       TEXT NOT NULL,
    email         TEXT,                             -- copied from the ID token, for display only
    name          TEXT,
    role          TEXT CHECK (role IN ('admin', 'editor', 'author')),   -- NULL: no access yet
    collections   TEXT,                             -- JSON array limiting an editor or author; NULL: all
    created_at    TEXT NOT NULL,
    last_seen_at  TEXT,
    UNIQUE (issuer, subject)
);

-- Sessions of the built-in OIDC login. Only a hash of the cookie's token is stored.
CREATE TABLE sintera_sessions (
    token_hash    TEXT PRIMARY KEY,
    user_id       TEXT NOT NULL REFERENCES sintera_users (id) ON DELETE CASCADE,
    provider      TEXT NOT NULL,
    id_token      TEXT,                             -- kept for RP-initiated logout (id_token_hint)
    created_at    TEXT NOT NULL,
    last_seen_at  TEXT NOT NULL,
    expires_at    TEXT NOT NULL                     -- absolute lifetime
);
CREATE INDEX sintera_sessions_user ON sintera_sessions (user_id);

-- Logins in flight: state, nonce and PKCE verifier between /auth/login and /auth/callback.
CREATE TABLE sintera_login_states (
    state          TEXT PRIMARY KEY,
    provider       TEXT NOT NULL,
    nonce          TEXT NOT NULL,
    pkce_verifier  TEXT NOT NULL,
    return_to      TEXT,
    created_at     TEXT NOT NULL
);

-- API keys. The secret is shown once and only its SHA-256 is stored.
CREATE TABLE sintera_api_keys (
    id            TEXT PRIMARY KEY,                 -- ULID
    name          TEXT NOT NULL,
    prefix        TEXT NOT NULL UNIQUE,             -- the public part of the key, for lookup
    secret_hash   TEXT NOT NULL,
    scopes        TEXT NOT NULL,                    -- JSON array
    created_by    TEXT NOT NULL,
    created_at    TEXT NOT NULL,
    last_used_at  TEXT,
    revoked_at    TEXT
);

-- Who changed what and when. `seq` is BIGSERIAL in a Postgres backend.
CREATE TABLE sintera_audit (
    seq         INTEGER PRIMARY KEY,
    at          TEXT NOT NULL,
    actor       TEXT NOT NULL,
    action      TEXT NOT NULL,
    collection  TEXT,
    target_id   TEXT,
    detail      TEXT                                -- JSON object or NULL
);
