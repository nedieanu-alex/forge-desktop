CREATE TABLE seo_sites (
    id INTEGER PRIMARY KEY,
    origin TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    project INTEGER REFERENCES projects(id) ON DELETE SET NULL,
    by TEXT NOT NULL,
    added_ms INTEGER NOT NULL
);

CREATE TABLE seo_audits (
    id INTEGER PRIMARY KEY,
    site INTEGER NOT NULL REFERENCES seo_sites(id) ON DELETE CASCADE,
    state TEXT NOT NULL,
    by TEXT NOT NULL,
    pages INTEGER NOT NULL DEFAULT 0,
    errors INTEGER NOT NULL DEFAULT 0,
    warnings INTEGER NOT NULL DEFAULT 0,
    notices INTEGER NOT NULL DEFAULT 0,
    robots TEXT NOT NULL DEFAULT '',
    sitemap TEXT NOT NULL DEFAULT '',
    error TEXT,
    started_ms INTEGER NOT NULL,
    finished_ms INTEGER
);

CREATE TABLE seo_pages (
    id INTEGER PRIMARY KEY,
    audit INTEGER NOT NULL REFERENCES seo_audits(id) ON DELETE CASCADE,
    url TEXT NOT NULL,
    status INTEGER NOT NULL,
    title TEXT,
    description_chars INTEGER,
    h1 INTEGER NOT NULL,
    canonical TEXT,
    noindex INTEGER NOT NULL,
    depth INTEGER NOT NULL,
    ms INTEGER NOT NULL,
    bytes INTEGER NOT NULL
);

CREATE TABLE seo_findings (
    id INTEGER PRIMARY KEY,
    audit INTEGER NOT NULL REFERENCES seo_audits(id) ON DELETE CASCADE,
    site INTEGER NOT NULL,
    rule TEXT NOT NULL,
    severity TEXT NOT NULL,
    url TEXT NOT NULL,
    detail TEXT NOT NULL
);

CREATE TABLE seo_keywords (
    id INTEGER PRIMARY KEY,
    site INTEGER NOT NULL REFERENCES seo_sites(id) ON DELETE CASCADE,
    keyword TEXT NOT NULL,
    page TEXT,
    by TEXT NOT NULL,
    added_ms INTEGER NOT NULL,
    UNIQUE (site, keyword COLLATE NOCASE)
);

CREATE TABLE seo_reports (
    id INTEGER PRIMARY KEY,
    site INTEGER NOT NULL REFERENCES seo_sites(id) ON DELETE CASCADE,
    audit INTEGER NOT NULL,
    text TEXT NOT NULL,
    by TEXT NOT NULL,
    built_ms INTEGER NOT NULL
);

CREATE INDEX seo_findings_site ON seo_findings(site, audit, severity);
CREATE INDEX seo_pages_audit ON seo_pages(audit, id);
CREATE INDEX seo_audits_site ON seo_audits(site, id);
CREATE INDEX seo_reports_site ON seo_reports(site, id);
