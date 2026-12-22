CREATE TABLE seo_deeps (
    id INTEGER PRIMARY KEY,
    site INTEGER NOT NULL REFERENCES seo_sites(id) ON DELETE CASCADE,
    state TEXT NOT NULL,
    by TEXT NOT NULL,
    engine TEXT NOT NULL,
    model TEXT,
    project INTEGER NOT NULL,
    pages INTEGER NOT NULL DEFAULT 0,
    tokens INTEGER,
    error TEXT,
    started_ms INTEGER NOT NULL,
    finished_ms INTEGER
);

CREATE TABLE seo_deep_parts (
    deep INTEGER NOT NULL REFERENCES seo_deeps(id) ON DELETE CASCADE,
    part TEXT NOT NULL,
    state TEXT NOT NULL,
    score INTEGER,
    reason TEXT,
    summary TEXT NOT NULL DEFAULT '',
    session INTEGER,
    pages_checked INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (deep, part)
);

CREATE TABLE seo_deep_findings (
    id INTEGER PRIMARY KEY,
    deep INTEGER NOT NULL REFERENCES seo_deeps(id) ON DELETE CASCADE,
    part TEXT NOT NULL,
    severity TEXT NOT NULL,
    title TEXT NOT NULL,
    detail TEXT NOT NULL,
    proof TEXT NOT NULL,
    urls TEXT NOT NULL,
    site_wide INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX seo_deeps_site ON seo_deeps(site, id);
CREATE INDEX seo_deep_findings_deep ON seo_deep_findings(deep, part);
