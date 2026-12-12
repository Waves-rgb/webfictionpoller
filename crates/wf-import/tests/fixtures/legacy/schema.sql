-- Legacy webfictionpoller SQLite schema, captured 2026-12-11 from a fresh
-- database created by the Go program (internal/database/db.go: bootstrap
-- schema + all 33 migrations applied, recorded in `_migrations`).
-- Provenance: built by running the Go binary in a sandbox (bwrap
-- --unshare-net) with no stories to poll, then dumping
-- `SELECT sql FROM sqlite_master ORDER BY rowid`. The ignored test
-- `legacy_schema_matches_go_binary` re-checks this file against a fresh
-- database when WFP_IMPORT_GO_BIN names that binary.
CREATE TABLE users (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    username TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL
);
CREATE TABLE series (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    title TEXT NOT NULL,
    author TEXT DEFAULT '',
    source_url TEXT NOT NULL UNIQUE,
    provider_name TEXT NOT NULL,
    rating REAL DEFAULT -1.0 CHECK(rating >= -1 AND rating <= 10),
    status TEXT DEFAULT 'active' CHECK(status IN ('active', 'dropped', 'hiatus', 'binge')),
    created_at DATETIME DEFAULT CURRENT_TIMESTAMP
, summary TEXT DEFAULT '', image_url TEXT DEFAULT '', archive BOOLEAN DEFAULT 0);
CREATE TABLE chapters (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    series_id INTEGER NOT NULL,
    title TEXT NOT NULL,
    url TEXT NOT NULL,
    published_at DATETIME,
    is_read BOOLEAN DEFAULT 0,
    created_at DATETIME DEFAULT CURRENT_TIMESTAMP, preview_html TEXT DEFAULT '', content_html TEXT DEFAULT '', content_compressed BOOLEAN DEFAULT 0, word_count INTEGER NOT NULL DEFAULT 0, premium BOOLEAN NOT NULL DEFAULT 0,
    FOREIGN KEY (series_id) REFERENCES series(id) ON DELETE CASCADE,
    UNIQUE(series_id, url)
);
CREATE TABLE provider_configs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    provider_name TEXT NOT NULL UNIQUE,
    cookie_data TEXT DEFAULT '',
    last_polled DATETIME
, username TEXT DEFAULT '', encrypted_password TEXT DEFAULT '', login_tested BOOLEAN DEFAULT 0);
CREATE INDEX idx_chapters_series_id ON chapters(series_id);
CREATE INDEX idx_chapters_is_read ON chapters(is_read);
CREATE INDEX idx_series_provider ON series(provider_name);
CREATE INDEX idx_series_status ON series(status);
CREATE TABLE sessions (
    token TEXT PRIMARY KEY,
    data BLOB NOT NULL,
    expiry TEXT NOT NULL
);
CREATE INDEX idx_sessions_token ON sessions(token);
CREATE INDEX idx_chapters_published_at ON chapters(published_at);
CREATE TABLE _migrations (name TEXT PRIMARY KEY);
CREATE TABLE chapter_images (
		id INTEGER PRIMARY KEY AUTOINCREMENT,
		chapter_id INTEGER NOT NULL,
		url TEXT NOT NULL,
		data BLOB NOT NULL,
		content_type TEXT DEFAULT '',
		FOREIGN KEY (chapter_id) REFERENCES chapters(id) ON DELETE CASCADE,
		UNIQUE(chapter_id, url)
	);
CREATE INDEX idx_chapter_images_chapter ON chapter_images(chapter_id);
CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE reading_progress (
		series_id INTEGER PRIMARY KEY,
		chapter_id INTEGER NOT NULL,
		scroll_position REAL DEFAULT 0,
		updated_at DATETIME DEFAULT CURRENT_TIMESTAMP,
		FOREIGN KEY (series_id) REFERENCES series(id) ON DELETE CASCADE,
		FOREIGN KEY (chapter_id) REFERENCES chapters(id) ON DELETE CASCADE
	);
CREATE TABLE comic_series (
		id INTEGER PRIMARY KEY AUTOINCREMENT,
		source_id TEXT NOT NULL,
		title TEXT NOT NULL,
		author TEXT DEFAULT '',
		artist TEXT DEFAULT '',
		description TEXT DEFAULT '',
		cover_url TEXT DEFAULT '',
		source_url TEXT NOT NULL UNIQUE,
		provider_name TEXT NOT NULL DEFAULT 'mangadex',
		status TEXT DEFAULT 'active',
		genres TEXT DEFAULT '',
		rating REAL DEFAULT -1,
		created_at DATETIME DEFAULT CURRENT_TIMESTAMP
	);
CREATE INDEX idx_comic_series_provider ON comic_series(provider_name);
CREATE TABLE comic_chapters (
		id INTEGER PRIMARY KEY AUTOINCREMENT,
		series_id INTEGER NOT NULL,
		source_id TEXT NOT NULL UNIQUE,
		title TEXT NOT NULL,
		chapter_num TEXT DEFAULT '',
		volume_num TEXT DEFAULT '',
		source_url TEXT DEFAULT '',
		pages INTEGER DEFAULT 0,
		is_read BOOLEAN DEFAULT 0,
		downloaded BOOLEAN DEFAULT 0,
		published_at TEXT DEFAULT '',
		created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
		FOREIGN KEY (series_id) REFERENCES comic_series(id) ON DELETE CASCADE
	);
CREATE INDEX idx_comic_chapters_series ON comic_chapters(series_id);
CREATE TABLE comic_pages (
		id INTEGER PRIMARY KEY AUTOINCREMENT,
		chapter_id INTEGER NOT NULL,
		page_index INTEGER NOT NULL,
		image_url TEXT NOT NULL,
		data BLOB,
		content_type TEXT DEFAULT '', width INTEGER NOT NULL DEFAULT 0, height INTEGER NOT NULL DEFAULT 0,
		FOREIGN KEY (chapter_id) REFERENCES comic_chapters(id) ON DELETE CASCADE,
		UNIQUE(chapter_id, page_index)
	);
CREATE INDEX idx_comic_pages_chapter ON comic_pages(chapter_id);
CREATE TABLE comic_reading_progress (
		series_id INTEGER PRIMARY KEY,
		chapter_id INTEGER NOT NULL,
		page_index INTEGER DEFAULT 0,
		updated_at DATETIME DEFAULT CURRENT_TIMESTAMP,
		FOREIGN KEY (series_id) REFERENCES comic_series(id) ON DELETE CASCADE,
		FOREIGN KEY (chapter_id) REFERENCES comic_chapters(id) ON DELETE CASCADE
	);
CREATE TABLE api_tokens (
		id INTEGER PRIMARY KEY AUTOINCREMENT,
		user_id INTEGER NOT NULL,
		token_hash TEXT NOT NULL UNIQUE,
		label TEXT NOT NULL DEFAULT '',
		device_id TEXT DEFAULT '',
		created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
		last_used_at DATETIME,
		expires_at DATETIME,
		revoked_at DATETIME,
		FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
	);
CREATE INDEX idx_api_tokens_user ON api_tokens(user_id);
CREATE INDEX idx_api_tokens_hash ON api_tokens(token_hash);
CREATE TABLE series_sources (
		id INTEGER PRIMARY KEY AUTOINCREMENT,
		series_id INTEGER NOT NULL,
		provider_name TEXT NOT NULL,
		source_url TEXT NOT NULL,
		priority INTEGER NOT NULL DEFAULT 100,
		is_primary INTEGER NOT NULL DEFAULT 0,
		last_ok DATETIME,
		last_fail DATETIME,
		last_error TEXT DEFAULT '',
		consecutive_fails INTEGER NOT NULL DEFAULT 0,
		disabled INTEGER NOT NULL DEFAULT 0,
		created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
		FOREIGN KEY (series_id) REFERENCES series(id) ON DELETE CASCADE,
		UNIQUE(series_id, source_url)
	);
CREATE INDEX idx_series_sources_series ON series_sources(series_id);
CREATE INDEX idx_chapters_unread ON chapters(is_read) WHERE is_read = 0;
CREATE INDEX idx_chapters_feed ON chapters(published_at DESC, id DESC);
