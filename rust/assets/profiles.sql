CREATE TABLE IF NOT EXISTS profiles (
    id TEXT PRIMARY KEY,
    password_salt TEXT NOT NULL,
    password_kdf TEXT NOT NULL,
    key_by_password TEXT NOT NULL,
    key_by_link TEXT NOT NULL,
    link_token TEXT NOT NULL,
    config TEXT NOT NULL,
    key_version INTEGER NOT NULL,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    last_used_at BIGINT NOT NULL
  );
CREATE INDEX IF NOT EXISTS profiles_last_used ON profiles (last_used_at);
CREATE TABLE IF NOT EXISTS profile_sessions (
    id TEXT PRIMARY KEY,
    profile_id TEXT NOT NULL REFERENCES profiles (id) ON DELETE CASCADE,
    profile_key TEXT NOT NULL,
    key_version INTEGER NOT NULL,
    remembered INTEGER NOT NULL,
    created_at BIGINT NOT NULL,
    last_used_at BIGINT NOT NULL,
    expires_at BIGINT NOT NULL
  );
CREATE INDEX IF NOT EXISTS profile_sessions_profile ON profile_sessions (profile_id);
CREATE INDEX IF NOT EXISTS profile_sessions_expires ON profile_sessions (expires_at);
CREATE TABLE IF NOT EXISTS profile_store (name TEXT PRIMARY KEY, value TEXT NOT NULL);
