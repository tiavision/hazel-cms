-- Whether a user's role was given by the login provider's claim. Such a role goes away when the
-- claim no longer gives one; a role an admin assigned stays.
ALTER TABLE hazel_users ADD COLUMN role_from_claim INTEGER NOT NULL DEFAULT 0;
