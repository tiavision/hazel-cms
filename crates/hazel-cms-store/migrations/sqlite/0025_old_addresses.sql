-- Addresses at which entries were published before: the path of a tree page, the slug of any other entry. A lookup
-- that finds nothing published at an address looks here for what was there last.
CREATE TABLE hazel_old_addresses (
    collection  TEXT NOT NULL,
    locale      TEXT NOT NULL,
    address     TEXT NOT NULL,
    entry_id    TEXT NOT NULL,                      -- no foreign key: a deleted entry can come back from the trash
    PRIMARY KEY (collection, locale, address)
);
