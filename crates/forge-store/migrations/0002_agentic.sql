ALTER TABLE sessions ADD COLUMN last_active_ms INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sessions ADD COLUMN settings_json TEXT NOT NULL DEFAULT '{}';
UPDATE sessions SET last_active_ms = created_at_ms;

CREATE TABLE turns (
    id INTEGER PRIMARY KEY,
    session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    n INTEGER NOT NULL,
    mode TEXT NOT NULL,
    engine TEXT NOT NULL,
    model TEXT,
    effort TEXT,
    started_ms INTEGER NOT NULL,
    ended_ms INTEGER,
    outcome TEXT,
    resume_token TEXT,
    input_tokens INTEGER,
    output_tokens INTEGER,
    cost_usd_micros INTEGER,
    checkpoint_ref TEXT,
    UNIQUE(session_id, n)
);
CREATE INDEX turns_session ON turns(session_id);

CREATE TABLE kv (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
