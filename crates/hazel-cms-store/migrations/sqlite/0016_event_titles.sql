-- Recent changes name entries by their current title. A deleted entry has none any more, so
-- deleting it writes its last title on its events (null for entries that exist).
ALTER TABLE hazel_events ADD COLUMN title TEXT;
