-- Content types created and changed through the admin API while the CMS runs. Models from files
-- (or given in code) are not stored here; a name is in one place only.
CREATE TABLE sintera_models (
    name TEXT PRIMARY KEY NOT NULL,
    -- The model definition as JSON, the same shape as a model file in YAML.
    definition TEXT NOT NULL,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_by TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
