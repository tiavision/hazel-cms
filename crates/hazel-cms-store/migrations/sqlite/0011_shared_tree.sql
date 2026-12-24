-- The page tree is shared by every language: parent columns hold the parent's entry id (they
-- held the parent version's row), and every version of an entry has the same parent and place.
-- Paths are recomputed at startup.
UPDATE hazel_entries SET parent_id = (SELECT p.entry_id FROM hazel_entries p WHERE p.id = hazel_entries.parent_id)
WHERE parent_id IS NOT NULL AND EXISTS (SELECT 1 FROM hazel_entries p WHERE p.id = hazel_entries.parent_id);
UPDATE hazel_entries SET published_parent_id =
    (SELECT p.entry_id FROM hazel_entries p WHERE p.id = hazel_entries.published_parent_id)
WHERE published_parent_id IS NOT NULL
  AND EXISTS (SELECT 1 FROM hazel_entries p WHERE p.id = hazel_entries.published_parent_id);
UPDATE hazel_entries SET
    parent_id = (SELECT f.parent_id FROM hazel_entries f WHERE f.id = hazel_entries.entry_id),
    position = (SELECT f.position FROM hazel_entries f WHERE f.id = hazel_entries.entry_id)
WHERE path IS NOT NULL AND id <> entry_id
  AND EXISTS (SELECT 1 FROM hazel_entries f WHERE f.id = hazel_entries.entry_id);
