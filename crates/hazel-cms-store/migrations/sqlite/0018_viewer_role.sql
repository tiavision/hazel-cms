-- The role `viewer`, which only reads. SQLite cannot change a CHECK, and rebuilding the table would
-- delete every session (they reference it), so the column is replaced.
ALTER TABLE hazel_users ADD COLUMN role_v2 TEXT CHECK (role_v2 IN ('admin', 'editor', 'author', 'viewer'));
UPDATE hazel_users SET role_v2 = role;
ALTER TABLE hazel_users DROP COLUMN role;
ALTER TABLE hazel_users RENAME COLUMN role_v2 TO role;
