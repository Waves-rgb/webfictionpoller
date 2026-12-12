-- A "very old" legacy layout: the bootstrap schema plus the first migration
-- only (add_preview_html), as described in docs/breakdown/02 section
-- "Snapshot statistics" (no summary/image_url/archive, old 0..10 rating
-- scheme, no UNIQUE missing on source_url, no content/settings/comics/
-- tokens/sources tables). Derived from internal/database/db.go because the
-- committed binary-created fixture is the *current* schema.
CREATE TABLE users (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    username TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL
);
CREATE TABLE series (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    title TEXT NOT NULL,
    author TEXT DEFAULT '',
    source_url TEXT NOT NULL,
    provider_name TEXT NOT NULL,
    rating INTEGER DEFAULT 0 CHECK(rating >= 0 AND rating <= 10),
    status TEXT DEFAULT 'active' CHECK(status IN ('active', 'dropped', 'hiatus', 'binge')),
    created_at DATETIME DEFAULT CURRENT_TIMESTAMP
);
CREATE TABLE chapters (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    series_id INTEGER NOT NULL,
    title TEXT NOT NULL,
    url TEXT NOT NULL,
    published_at DATETIME,
    is_read BOOLEAN DEFAULT 0,
    created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
    preview_html TEXT DEFAULT '',
    FOREIGN KEY (series_id) REFERENCES series(id) ON DELETE CASCADE,
    UNIQUE(series_id, url)
);
CREATE TABLE provider_configs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    provider_name TEXT NOT NULL UNIQUE,
    cookie_data TEXT DEFAULT '',
    last_polled DATETIME
);
CREATE INDEX idx_chapters_series_id ON chapters(series_id);
CREATE INDEX idx_chapters_is_read ON chapters(is_read);
CREATE INDEX idx_series_provider ON series(provider_name);
CREATE INDEX idx_series_status ON series(status);
CREATE TABLE sessions (
    token TEXT PRIMARY KEY,
    data BLOB NOT NULL,
    expiry TEXT NOT NULL
);
CREATE TABLE _migrations (name TEXT PRIMARY KEY);
INSERT INTO _migrations (name) VALUES ('add_preview_html');
