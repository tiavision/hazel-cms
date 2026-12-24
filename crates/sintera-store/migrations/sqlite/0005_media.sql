-- Uploaded files. The bytes live in a blob store (disk or S3) under their SHA-256, so a file
-- uploaded twice is stored once; each upload still gets its own row (name, alt text).
CREATE TABLE sintera_media (
    id TEXT PRIMARY KEY,
    hash TEXT NOT NULL,
    filename TEXT NOT NULL,
    mime_type TEXT NOT NULL,
    size INTEGER NOT NULL,
    width INTEGER,
    height INTEGER,
    alt TEXT NOT NULL DEFAULT '',
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX sintera_media_hash ON sintera_media (hash);
