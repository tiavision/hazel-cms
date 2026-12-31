-- An API key that acts for one person: with their name and role, and in the spaces they are in. NULL: it belongs to nobody.
ALTER TABLE hazel_api_keys ADD COLUMN user_id TEXT;
