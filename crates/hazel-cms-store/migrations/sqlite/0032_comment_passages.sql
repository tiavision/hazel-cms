-- The words a thread is about, and where they stood then (JSON: from, to, quote, before, after). NULL: about a whole
-- field or entry.
ALTER TABLE hazel_comments ADD COLUMN passage TEXT;
