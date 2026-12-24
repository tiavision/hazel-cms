-- Page types (M9): which type a tree page is, in the draft, the published copy, each revision and
-- each event. NULL for models without types; the server fills in the default type when a model
-- gains types.
ALTER TABLE sintera_entries ADD COLUMN page_type TEXT;
ALTER TABLE sintera_entries ADD COLUMN published_page_type TEXT;
ALTER TABLE sintera_revisions ADD COLUMN page_type TEXT;
ALTER TABLE sintera_events ADD COLUMN page_type TEXT;
