CREATE TABLE remote_config (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    mode TEXT NOT NULL DEFAULT 'off',
    interface TEXT,
    hosts TEXT NOT NULL DEFAULT '[]',
    port INTEGER NOT NULL DEFAULT 47630,
    abilities TEXT NOT NULL DEFAULT '["watch","send","stop","seo"]',
    files TEXT NOT NULL DEFAULT 'none',
    token_days INTEGER NOT NULL DEFAULT 30,
    updated_ms INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE remote_devices (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    agent TEXT NOT NULL,
    token_sha TEXT NOT NULL,
    paired_ms INTEGER NOT NULL,
    expires_ms INTEGER NOT NULL,
    last_seen_ms INTEGER,
    revoked_ms INTEGER
);
