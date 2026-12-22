CREATE TABLE artifact_boards (
    project INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    canvas TEXT NOT NULL,
    board TEXT NOT NULL,
    rev INTEGER NOT NULL,
    sha256 TEXT NOT NULL,
    changed_ms INTEGER NOT NULL,
    PRIMARY KEY (project, canvas, board)
);

CREATE TABLE artifact_edits (
    id INTEGER PRIMARY KEY,
    project INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    canvas TEXT NOT NULL,
    board TEXT NOT NULL,
    rev INTEGER NOT NULL,
    by TEXT NOT NULL,
    what TEXT NOT NULL,
    tokens INTEGER NOT NULL,
    undo INTEGER NOT NULL DEFAULT 0,
    at_ms INTEGER NOT NULL
);

CREATE INDEX artifact_edits_board ON artifact_edits(project, canvas, board, id);
