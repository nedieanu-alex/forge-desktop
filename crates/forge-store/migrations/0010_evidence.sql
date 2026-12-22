CREATE TABLE evidence_investigations (
    id INTEGER PRIMARY KEY,
    project INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    target TEXT NOT NULL,
    kind TEXT NOT NULL,
    kind_why TEXT NOT NULL,
    outside INTEGER NOT NULL DEFAULT 0,
    by TEXT NOT NULL,
    created_ms INTEGER NOT NULL
);

CREATE TABLE evidence_runs (
    id INTEGER PRIMARY KEY,
    investigation INTEGER NOT NULL REFERENCES evidence_investigations(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    tool TEXT,
    session INTEGER,
    state TEXT NOT NULL,
    error TEXT,
    started_ms INTEGER NOT NULL,
    finished_ms INTEGER
);

CREATE TABLE evidence_items (
    id INTEGER PRIMARY KEY,
    investigation INTEGER NOT NULL REFERENCES evidence_investigations(id) ON DELETE CASCADE,
    run INTEGER NOT NULL,
    kind TEXT NOT NULL,
    summary TEXT NOT NULL,
    bytes INTEGER NOT NULL,
    at_ms INTEGER NOT NULL
);

CREATE TABLE evidence_notes (
    id INTEGER PRIMARY KEY,
    investigation INTEGER NOT NULL REFERENCES evidence_investigations(id) ON DELETE CASCADE,
    text TEXT NOT NULL,
    by TEXT NOT NULL,
    at_ms INTEGER NOT NULL
);

CREATE TABLE evidence_findings (
    id INTEGER PRIMARY KEY,
    investigation INTEGER NOT NULL REFERENCES evidence_investigations(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    what TEXT NOT NULL,
    status TEXT NOT NULL,
    cites TEXT NOT NULL,
    by TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    changed_ms INTEGER NOT NULL
);

CREATE TABLE evidence_moves (
    id INTEGER PRIMARY KEY,
    finding INTEGER NOT NULL REFERENCES evidence_findings(id) ON DELETE CASCADE,
    from_status TEXT NOT NULL,
    to_status TEXT NOT NULL,
    reason TEXT,
    by TEXT NOT NULL,
    at_ms INTEGER NOT NULL
);

CREATE INDEX evidence_inv_project ON evidence_investigations(project, id);
CREATE INDEX evidence_runs_inv ON evidence_runs(investigation, id);
CREATE INDEX evidence_items_inv ON evidence_items(investigation, id);
CREATE INDEX evidence_notes_inv ON evidence_notes(investigation, id);
CREATE INDEX evidence_findings_inv ON evidence_findings(investigation, id);
CREATE INDEX evidence_moves_finding ON evidence_moves(finding, id);
