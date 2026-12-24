-- Localization (M11): each language of a localized entry is its own row (a variant) with its own
-- draft, published copy, revisions, slug and tree path. `entry_id` is the id the APIs show,
-- shared by every variant; `id` stays the row's key (the first variant's row id is the entry id,
-- later ones are `<entry_id>~<locale>`). `locale` is '' for models that are not localized.
ALTER TABLE sintera_entries ADD COLUMN entry_id TEXT;
ALTER TABLE sintera_entries ADD COLUMN locale TEXT NOT NULL DEFAULT '';
UPDATE sintera_entries SET entry_id = id;
CREATE UNIQUE INDEX sintera_entries_variant ON sintera_entries (entry_id, locale);

-- Slugs and paths are unique per language.
DROP INDEX sintera_entries_slug;
DROP INDEX sintera_entries_path;
DROP INDEX sintera_entries_published_slug;
DROP INDEX sintera_entries_published_path;
CREATE UNIQUE INDEX sintera_entries_slug ON sintera_entries (collection, locale, slug)
    WHERE path IS NULL AND slug IS NOT NULL;
CREATE UNIQUE INDEX sintera_entries_path ON sintera_entries (collection, locale, path)
    WHERE path IS NOT NULL;
CREATE UNIQUE INDEX sintera_entries_published_slug ON sintera_entries (collection, locale, published_slug)
    WHERE published_path IS NULL AND published_slug IS NOT NULL AND published IS NOT NULL;
CREATE UNIQUE INDEX sintera_entries_published_path ON sintera_entries (collection, locale, published_path)
    WHERE published_path IS NOT NULL;

-- Events name the shared entry id and the variant's language.
ALTER TABLE sintera_events ADD COLUMN locale TEXT NOT NULL DEFAULT '';
