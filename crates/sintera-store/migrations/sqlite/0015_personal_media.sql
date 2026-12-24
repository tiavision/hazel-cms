-- Personal media: only the uploader (`created_by`) sees them, and they are never public.
-- (Personal entries need no column: their `collection` is `<model>~<owner>`.)
ALTER TABLE sintera_media ADD COLUMN personal INTEGER NOT NULL DEFAULT 0;
