-- Why a scheduled publish or unpublish did not happen, as JSON, until the version is scheduled, published or unpublished
-- again.
ALTER TABLE hazel_entries ADD COLUMN schedule_failed TEXT;

-- The ids that published copies mention, so that whether a file is public need not be looked for in all of them.
-- `row_id` is hazel_entries.id. An entry whose published copy has changed since is in hazel_media_refs_due as well, until it is
-- read again. Both only name the entries to look at: the published copy itself decides.
CREATE TABLE hazel_media_refs (
    media_id TEXT NOT NULL,
    row_id   TEXT NOT NULL,
    PRIMARY KEY (media_id, row_id)
) WITHOUT ROWID;
CREATE INDEX hazel_media_refs_row ON hazel_media_refs (row_id);

CREATE TABLE hazel_media_refs_due (
    row_id TEXT NOT NULL PRIMARY KEY
) WITHOUT ROWID;

INSERT INTO hazel_media_refs_due (row_id) SELECT id FROM hazel_entries WHERE published IS NOT NULL;

CREATE TRIGGER hazel_media_refs_insert AFTER INSERT ON hazel_entries WHEN NEW.published IS NOT NULL BEGIN
    INSERT INTO hazel_media_refs_due (row_id) SELECT NEW.id
        WHERE NOT EXISTS (SELECT 1 FROM hazel_media_refs_due WHERE row_id = NEW.id);
END;
CREATE TRIGGER hazel_media_refs_update AFTER UPDATE OF published ON hazel_entries WHEN NEW.published IS NOT OLD.published BEGIN
    INSERT INTO hazel_media_refs_due (row_id) SELECT NEW.id
        WHERE NOT EXISTS (SELECT 1 FROM hazel_media_refs_due WHERE row_id = NEW.id);
END;
CREATE TRIGGER hazel_media_refs_delete AFTER DELETE ON hazel_entries WHEN OLD.published IS NOT NULL BEGIN
    DELETE FROM hazel_media_refs WHERE row_id = OLD.id;
    DELETE FROM hazel_media_refs_due WHERE row_id = OLD.id;
END;
