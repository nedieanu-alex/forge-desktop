ALTER TABLE sessions ADD COLUMN context_epoch INTEGER NOT NULL DEFAULT 0;
ALTER TABLE turns ADD COLUMN context_tokens INTEGER;

CREATE TABLE session_ledgers (
    session_id INTEGER PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
    rev INTEGER NOT NULL,
    doc_json TEXT NOT NULL,
    updated_ms INTEGER NOT NULL
);

CREATE TABLE session_links (
    id INTEGER PRIMARY KEY,
    from_session INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    to_session INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    created_ms INTEGER NOT NULL
);
CREATE INDEX session_links_from ON session_links(from_session);
CREATE INDEX session_links_to ON session_links(to_session);

CREATE TABLE session_seeds (
    session_id INTEGER PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
    seed TEXT NOT NULL,
    fresh INTEGER NOT NULL,
    then_prompt TEXT,
    created_ms INTEGER NOT NULL
);

CREATE TABLE settings (
    project_id INTEGER NOT NULL,
    key TEXT NOT NULL,
    value_json TEXT NOT NULL,
    rev INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL,
    updated_by TEXT NOT NULL,
    PRIMARY KEY (project_id, key)
);

CREATE TABLE settings_counter (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    rev INTEGER NOT NULL
);
INSERT INTO settings_counter (id, rev) VALUES (1, 0);
