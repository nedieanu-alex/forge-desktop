CREATE TABLE planner_cards (
    session_id INTEGER PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
    rank INTEGER NOT NULL,
    queued_brief TEXT,
    created_by TEXT NOT NULL,
    claimed_ms INTEGER,
    done_ms INTEGER,
    done_by TEXT,
    removed_ms INTEGER
);

CREATE TABLE verify_runs (
    id INTEGER PRIMARY KEY,
    session_id INTEGER REFERENCES sessions(id) ON DELETE CASCADE,
    project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    started_ms INTEGER NOT NULL,
    finished_ms INTEGER,
    passed INTEGER,
    failed INTEGER,
    total INTEGER
);
CREATE INDEX verify_runs_project ON verify_runs(project_id, id);

CREATE TABLE mcp_servers (
    name TEXT PRIMARY KEY,
    doc_json TEXT NOT NULL,
    origin TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 0,
    reason TEXT,
    test_json TEXT,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL,
    rev INTEGER NOT NULL
);

CREATE TABLE approval_rules (
    id INTEGER PRIMARY KEY,
    action TEXT NOT NULL,
    project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    session_id INTEGER REFERENCES sessions(id) ON DELETE CASCADE,
    role TEXT,
    expires_ms INTEGER,
    created_ms INTEGER NOT NULL,
    created_by TEXT NOT NULL
);
CREATE INDEX approval_rules_project ON approval_rules(project_id);

CREATE TABLE hydra_pairs (
    id TEXT PRIMARY KEY,
    doc_json TEXT NOT NULL,
    rev INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL
);

CREATE TABLE session_origins (
    session_id INTEGER PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
    created_by TEXT NOT NULL
);
