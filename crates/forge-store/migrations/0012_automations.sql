CREATE TABLE workflows (
    id INTEGER PRIMARY KEY,
    project INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    slug TEXT NOT NULL,
    name TEXT NOT NULL,
    hash TEXT NOT NULL,
    class TEXT NOT NULL,
    touches TEXT NOT NULL,
    triggers TEXT NOT NULL,
    valid INTEGER NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 0,
    approved_hash TEXT,
    approved_ms INTEGER,
    hook_token_sha TEXT,
    by TEXT NOT NULL,
    saved_ms INTEGER NOT NULL,
    UNIQUE(project, slug)
);

CREATE TABLE workflow_runs (
    id INTEGER PRIMARY KEY,
    workflow INTEGER NOT NULL REFERENCES workflows(id) ON DELETE CASCADE,
    n INTEGER NOT NULL,
    trigger TEXT NOT NULL,
    note TEXT NOT NULL,
    by TEXT NOT NULL,
    state TEXT NOT NULL,
    hash TEXT NOT NULL,
    inputs TEXT NOT NULL,
    session INTEGER,
    failed_step TEXT,
    error TEXT,
    started_ms INTEGER NOT NULL,
    finished_ms INTEGER,
    UNIQUE(workflow, n)
);

CREATE TABLE workflow_steps (
    id INTEGER PRIMARY KEY,
    run INTEGER NOT NULL REFERENCES workflow_runs(id) ON DELETE CASCADE,
    idx INTEGER NOT NULL,
    phase TEXT NOT NULL,
    step TEXT NOT NULL,
    kind TEXT NOT NULL,
    state TEXT NOT NULL,
    note TEXT NOT NULL DEFAULT '',
    log TEXT NOT NULL DEFAULT '',
    decided_by TEXT,
    started_ms INTEGER,
    finished_ms INTEGER
);

CREATE INDEX workflow_runs_recent ON workflow_runs(workflow, n DESC);
CREATE INDEX workflow_steps_run ON workflow_steps(run, phase, idx);
