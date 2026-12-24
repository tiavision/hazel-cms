-- The page tree is shared by every language: parent columns hold the parent's entry id (they
-- held the parent version's row), and every version of an entry has the same parent and place.
-- Paths are recomputed at startup.
UPDATE sintera_entries SET parent_id = (SELECT p.entry_id FROM sintera_entries p WHERE p.id = sintera_entries.parent_id)
WHERE parent_id IS NOT NULL AND EXISTS (SELECT 1 FROM sintera_entries p WHERE p.id = sintera_entries.parent_id);
UPDATE sintera_entries SET published_parent_id =
    (SELECT p.entry_id FROM sintera_entries p WHERE p.id = sintera_entries.published_parent_id)
WHERE published_parent_id IS NOT NULL
  AND EXISTS (SELECT 1 FROM sintera_entries p WHERE p.id = sintera_entries.published_parent_id);
UPDATE sintera_entries SET
    parent_id = (SELECT f.parent_id FROM sintera_entries f WHERE f.id = sintera_entries.entry_id),
    position = (SELECT f.position FROM sintera_entries f WHERE f.id = sintera_entries.entry_id)
WHERE path IS NOT NULL AND id <> entry_id
  AND EXISTS (SELECT 1 FROM sintera_entries f WHERE f.id = sintera_entries.entry_id);
