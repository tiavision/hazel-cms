-- The pages at the top of a tree, in order: a new one goes after the last, which took a look at every page.
CREATE INDEX hazel_entries_top ON hazel_entries (collection, position) WHERE parent_id IS NULL AND path IS NOT NULL;
