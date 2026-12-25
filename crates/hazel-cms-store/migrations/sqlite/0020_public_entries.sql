-- Whether everyone may read the published copy of an entry kept in a space, and not only the people in
-- the space. The same for every language of an entry.
ALTER TABLE hazel_entries ADD COLUMN is_public INTEGER NOT NULL DEFAULT 0;

-- From now on, reading an entry of a space shows its published copy, as everywhere else. Those there are
-- were never published, so they are now, as they stand: they stay readable to whoever could read them.
-- The keys of collections kept in spaces are the only ones with a `~`.
UPDATE hazel_revisions SET published = 1
WHERE EXISTS (SELECT 1 FROM hazel_entries e
              WHERE e.id = hazel_revisions.entry_id AND e.rev = hazel_revisions.rev
                AND e.published IS NULL AND e.collection LIKE '%~%');
UPDATE hazel_entries
SET published = data, published_rev = rev, status = 'published', published_at = updated_at,
    published_slug = slug, published_parent_id = parent_id, published_path = path,
    published_page_type = page_type
WHERE published IS NULL AND collection LIKE '%~%';
-- Their links, search rows and parsed Markdown come with the index, which the next start rebuilds.
UPDATE hazel_meta SET value = '' WHERE key = 'search_mode';
