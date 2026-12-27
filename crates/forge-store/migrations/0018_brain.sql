CREATE TABLE brain_lessons (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id INTEGER,
    given INTEGER NOT NULL DEFAULT 0,
    helped INTEGER NOT NULL DEFAULT 0,
    wrong INTEGER NOT NULL DEFAULT 0,
    used_ms INTEGER NOT NULL,
    doc_json TEXT NOT NULL
);
CREATE INDEX brain_lessons_scope ON brain_lessons(project_id);

CREATE TABLE brain_changes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    lesson_id INTEGER NOT NULL,
    project_id INTEGER,
    at_ms INTEGER NOT NULL,
    doc_json TEXT NOT NULL
);
CREATE INDEX brain_changes_scope ON brain_changes(project_id, id);

CREATE TABLE brain_given (
    lesson_id INTEGER NOT NULL,
    session_id INTEGER NOT NULL,
    turn INTEGER NOT NULL,
    at_ms INTEGER NOT NULL,
    PRIMARY KEY (session_id, turn, lesson_id)
);

CREATE TABLE brain_reports (
    lesson_id INTEGER NOT NULL,
    session_id INTEGER NOT NULL,
    turn INTEGER NOT NULL,
    helped INTEGER NOT NULL,
    at_ms INTEGER NOT NULL,
    PRIMARY KEY (lesson_id, session_id, turn)
);
