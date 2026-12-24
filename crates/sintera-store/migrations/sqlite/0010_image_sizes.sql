-- M13 image sizes. What an image analysis found (filled on upload, or on the first resize of an
-- older upload): `kind` is `photo` or `graphic`, `color` the dominant colour (`#rrggbb`, none
-- with alpha), `alpha` whether any pixel is see-through. NULL: not analysed (or not an image).
ALTER TABLE sintera_media ADD COLUMN kind TEXT;
ALTER TABLE sintera_media ADD COLUMN color TEXT;
ALTER TABLE sintera_media ADD COLUMN alpha INTEGER;

-- Resized variants, kept in the blob store under `key` (a SHA-256 of the original's hash and the
-- variant's settings). Listed here so they are found again when the original's bytes are deleted.
CREATE TABLE sintera_media_variants (
    hash TEXT NOT NULL,
    key TEXT NOT NULL,
    size INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (hash, key)
) WITHOUT ROWID;
