-- A page has one type in every language (like its place in the tree): every language version
-- takes the type of the entry's first version. Drafts keep their data; a later type change
-- rewrites all versions together.
UPDATE hazel_entries
SET page_type = (SELECT f.page_type FROM hazel_entries f WHERE f.id = hazel_entries.entry_id)
WHERE entry_id IS NOT NULL
  AND id <> entry_id
  AND EXISTS (SELECT 1 FROM hazel_entries f WHERE f.id = hazel_entries.entry_id)
  AND page_type IS NOT (SELECT f.page_type FROM hazel_entries f WHERE f.id = hazel_entries.entry_id);
