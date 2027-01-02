-- What a comment suggests to put in the place of its passage, and when that was done. NULL: it suggests nothing.
ALTER TABLE hazel_comments ADD COLUMN suggestion TEXT;
ALTER TABLE hazel_comments ADD COLUMN applied_at TEXT;
