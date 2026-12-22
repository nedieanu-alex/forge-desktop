CREATE TABLE plugins (
    id TEXT PRIMARY KEY,
    version TEXT NOT NULL,
    folder TEXT NOT NULL,
    manifest_json TEXT NOT NULL,
    manifest_sha256 TEXT NOT NULL,
    source TEXT NOT NULL,
    signer TEXT,
    enabled INTEGER NOT NULL DEFAULT 0,
    previous_json TEXT,
    installed_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL,
    rev INTEGER NOT NULL
);

CREATE TABLE plugin_grants (
    plugin TEXT NOT NULL REFERENCES plugins(id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('granted', 'off')),
    changed_ms INTEGER NOT NULL,
    PRIMARY KEY (plugin, key)
);

CREATE TABLE plugin_signers (
    key TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    added_ms INTEGER NOT NULL
);
