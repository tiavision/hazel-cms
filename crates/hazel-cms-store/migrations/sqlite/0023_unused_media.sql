-- Since when nothing uses a file, as the cleanup last saw it (`delete_unused_after_days`); NULL while something does, or
-- when no cleanup has looked yet.
ALTER TABLE hazel_media ADD COLUMN unused_since TEXT;
