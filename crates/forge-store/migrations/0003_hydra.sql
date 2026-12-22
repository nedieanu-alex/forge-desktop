CREATE TABLE heads (
    id INTEGER PRIMARY KEY,
    lead_session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    session_id INTEGER NOT NULL UNIQUE REFERENCES sessions(id) ON DELETE CASCADE,
    slug TEXT NOT NULL,
    role TEXT NOT NULL,
    engine TEXT NOT NULL,
    model TEXT,
    effort TEXT,
    branch TEXT,
    base_oid TEXT,
    merged_tip TEXT,
    pending_message TEXT,
    created_ms INTEGER NOT NULL,
    closed_ms INTEGER,
    UNIQUE(lead_session_id, slug)
);
CREATE INDEX heads_lead ON heads(lead_session_id);

CREATE TABLE head_notices (
    id INTEGER PRIMARY KEY,
    lead_session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    head_id INTEGER NOT NULL REFERENCES heads(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    text TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    delivered_ms INTEGER
);
CREATE INDEX head_notices_lead_undelivered
    ON head_notices(lead_session_id, id)
    WHERE delivered_ms IS NULL;
