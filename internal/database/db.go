package database

import (
	_ "embed"
	"fmt"

	"github.com/linuxnoodle/webfictionpoller/internal/db"
	_ "github.com/mattn/go-sqlite3"
)

var schema = `
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS users (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    username TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS series (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    title TEXT NOT NULL,
    author TEXT DEFAULT '',
    source_url TEXT NOT NULL UNIQUE,
    provider_name TEXT NOT NULL,
    rating REAL DEFAULT -1.0 CHECK(rating >= -1 AND rating <= 10),
    status TEXT DEFAULT 'active' CHECK(status IN ('active', 'dropped', 'hiatus', 'binge')),
    created_at DATETIME DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE IF NOT EXISTS chapters (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    series_id INTEGER NOT NULL,
    title TEXT NOT NULL,
    url TEXT NOT NULL,
    published_at DATETIME,
    is_read BOOLEAN DEFAULT 0,
    created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
    FOREIGN KEY (series_id) REFERENCES series(id) ON DELETE CASCADE,
    UNIQUE(series_id, url)
);

CREATE TABLE IF NOT EXISTS provider_configs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    provider_name TEXT NOT NULL UNIQUE,
    cookie_data TEXT DEFAULT '',
    last_polled DATETIME
);

CREATE INDEX IF NOT EXISTS idx_chapters_series_id ON chapters(series_id);
CREATE INDEX IF NOT EXISTS idx_chapters_is_read ON chapters(is_read);
CREATE INDEX IF NOT EXISTS idx_series_provider ON series(provider_name);
CREATE INDEX IF NOT EXISTS idx_series_status ON series(status);

CREATE TABLE IF NOT EXISTS sessions (
    token TEXT PRIMARY KEY,
    data BLOB NOT NULL,
    expiry TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_sessions_token ON sessions(token);

CREATE INDEX IF NOT EXISTS idx_chapters_published_at ON chapters(published_at);

CREATE TABLE IF NOT EXISTS _migrations (name TEXT PRIMARY KEY);
`

type migration struct {
	name string
	sql  string
}

var migrations = []migration{
	{"add_preview_html", "ALTER TABLE chapters ADD COLUMN preview_html TEXT DEFAULT ''"},
	{"unrated_rating", "UPDATE series SET rating = -1 WHERE rating = 5.0 OR rating = 0"},
	{"provider_credentials", "ALTER TABLE provider_configs ADD COLUMN username TEXT DEFAULT ''"},
	{"provider_encrypted_password", "ALTER TABLE provider_configs ADD COLUMN encrypted_password TEXT DEFAULT ''"},
	{"series_summary", "ALTER TABLE series ADD COLUMN summary TEXT DEFAULT ''"},
	{"series_image_url", "ALTER TABLE series ADD COLUMN image_url TEXT DEFAULT ''"},
	{"provider_login_tested", "ALTER TABLE provider_configs ADD COLUMN login_tested BOOLEAN DEFAULT 0"},
	{"series_archive", "ALTER TABLE series ADD COLUMN archive BOOLEAN DEFAULT 0"},
	{"chapter_content_html", "ALTER TABLE chapters ADD COLUMN content_html TEXT DEFAULT ''"},
	{"chapter_images", `CREATE TABLE IF NOT EXISTS chapter_images (
		id INTEGER PRIMARY KEY AUTOINCREMENT,
		chapter_id INTEGER NOT NULL,
		url TEXT NOT NULL,
		data BLOB NOT NULL,
		content_type TEXT DEFAULT '',
		FOREIGN KEY (chapter_id) REFERENCES chapters(id) ON DELETE CASCADE,
		UNIQUE(chapter_id, url)
	)`},
	{"chapter_images_idx", "CREATE INDEX IF NOT EXISTS idx_chapter_images_chapter ON chapter_images(chapter_id)"},
	{"settings_table", `CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)`},
	{"content_compressed", "ALTER TABLE chapters ADD COLUMN content_compressed BOOLEAN DEFAULT 0"},
	{"reading_progress", `CREATE TABLE IF NOT EXISTS reading_progress (
		series_id INTEGER PRIMARY KEY,
		chapter_id INTEGER NOT NULL,
		scroll_position REAL DEFAULT 0,
		updated_at DATETIME DEFAULT CURRENT_TIMESTAMP,
		FOREIGN KEY (series_id) REFERENCES series(id) ON DELETE CASCADE,
		FOREIGN KEY (chapter_id) REFERENCES chapters(id) ON DELETE CASCADE
	)`},
	{"comic_series", `CREATE TABLE IF NOT EXISTS comic_series (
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
	)`},
	{"comic_series_idx", `CREATE INDEX IF NOT EXISTS idx_comic_series_provider ON comic_series(provider_name)`},
	{"comic_chapters", `CREATE TABLE IF NOT EXISTS comic_chapters (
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
	)`},
	{"comic_chapters_idx", `CREATE INDEX IF NOT EXISTS idx_comic_chapters_series ON comic_chapters(series_id)`},
	{"comic_pages", `CREATE TABLE IF NOT EXISTS comic_pages (
		id INTEGER PRIMARY KEY AUTOINCREMENT,
		chapter_id INTEGER NOT NULL,
		page_index INTEGER NOT NULL,
		image_url TEXT NOT NULL,
		data BLOB,
		content_type TEXT DEFAULT '',
		FOREIGN KEY (chapter_id) REFERENCES comic_chapters(id) ON DELETE CASCADE,
		UNIQUE(chapter_id, page_index)
	)`},
	{"comic_pages_idx", `CREATE INDEX IF NOT EXISTS idx_comic_pages_chapter ON comic_pages(chapter_id)`},
	{"comic_reading_progress", `CREATE TABLE IF NOT EXISTS comic_reading_progress (
		series_id INTEGER PRIMARY KEY,
		chapter_id INTEGER NOT NULL,
		page_index INTEGER DEFAULT 0,
		updated_at DATETIME DEFAULT CURRENT_TIMESTAMP,
		FOREIGN KEY (series_id) REFERENCES comic_series(id) ON DELETE CASCADE,
		FOREIGN KEY (chapter_id) REFERENCES comic_chapters(id) ON DELETE CASCADE
	)`},
	{"api_tokens", `CREATE TABLE IF NOT EXISTS api_tokens (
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
	)`},
	{"api_tokens_idx", `CREATE INDEX IF NOT EXISTS idx_api_tokens_user ON api_tokens(user_id)`},
	{"api_tokens_hash_idx", `CREATE INDEX IF NOT EXISTS idx_api_tokens_hash ON api_tokens(token_hash)`},
	{"series_sources", `CREATE TABLE IF NOT EXISTS series_sources (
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
	)`},
	{"series_sources_idx", `CREATE INDEX IF NOT EXISTS idx_series_sources_series ON series_sources(series_id)`},
	{"series_sources_seed", `INSERT INTO series_sources (series_id, provider_name, source_url, priority, is_primary)
		SELECT s.id, s.provider_name, s.source_url, 0, 1 FROM series s
		WHERE NOT EXISTS (SELECT 1 FROM series_sources ss WHERE ss.series_id = s.id)`},
	{"chapter_word_count", "ALTER TABLE chapters ADD COLUMN word_count INTEGER NOT NULL DEFAULT 0"},
	{"chapter_premium", "ALTER TABLE chapters ADD COLUMN premium BOOLEAN NOT NULL DEFAULT 0"},
	{"comic_page_width", "ALTER TABLE comic_pages ADD COLUMN width INTEGER NOT NULL DEFAULT 0"},
	{"comic_page_height", "ALTER TABLE comic_pages ADD COLUMN height INTEGER NOT NULL DEFAULT 0"},
	{"chapters_unread_idx", "CREATE INDEX IF NOT EXISTS idx_chapters_unread ON chapters(is_read) WHERE is_read = 0"},
	{"chapters_feed_idx", "CREATE INDEX IF NOT EXISTS idx_chapters_feed ON chapters(published_at DESC, id DESC)"},
}

// pgMigrations maps a migration `name` (from the shared `migrations` list)
// to its Postgres SQL. The Postgres runner (EnsurePostgresSchema) executes
// this SQL and records the name in schema_migrations. Names NOT present here
// are treated as baseline-covered by pgschema.sql and are recorded without
// execution. Every historical migration is baseline-covered (pgschema.sql is
// their union), so this map starts empty. When adding a NEW migration, add
// the SQLite SQL to `migrations` above AND a matching Postgres entry here —
// prefer idempotent statements (`ADD COLUMN IF NOT EXISTS`, `CREATE TABLE IF
// NOT EXISTS`). The parity test in db_test.go asserts both ledgers agree.
var pgMigrations = map[string]string{
	// Example for the next schema change:
	// "my_new_column": "ALTER TABLE chapters ADD COLUMN IF NOT EXISTS foo TEXT DEFAULT ''",
	"comic_page_width":  "ALTER TABLE comic_pages ADD COLUMN IF NOT EXISTS width INTEGER NOT NULL DEFAULT 0",
	"comic_page_height": "ALTER TABLE comic_pages ADD COLUMN IF NOT EXISTS height INTEGER NOT NULL DEFAULT 0",
	// chapters.is_read is a BOOLEAN on Postgres, so the partial-index
	// predicate uses `false` where SQLite uses `0`.
	"chapters_unread_idx": "CREATE INDEX IF NOT EXISTS idx_chapters_unread ON chapters(is_read) WHERE is_read = false",
	"chapters_feed_idx":   "CREATE INDEX IF NOT EXISTS idx_chapters_feed ON chapters(published_at DESC, id DESC)",
}

//go:embed pgschema.sql
var pgSchema string

// Open is the dialect-aware entry point used by cmd/main.go. It inspects
// connStr: if it looks like a Postgres URL/DSN, opens Postgres via pgx/stdlib
// and applies the Postgres schema; otherwise opens SQLite (preserving the
// legacy DB_PATH behavior) and applies the SQLite schema + migrations.
//
// Returns our *db.DB wrapper so callers benefit from dialect-aware rebinding
// when writing portable SQL with `?` placeholders.
func Open(connStr string) (*db.DB, error) {
	opened, err := db.Open(connStr)
	if err != nil {
		return nil, err
	}
	switch opened.Dialect() {
	case db.DialectPostgres:
		// Postgres handles concurrent writes natively; no conn cap.
		if err := applyPostgresSchema(opened); err != nil {
			opened.Close()
			return nil, err
		}
	case db.DialectSQLite:
		opened.SetMaxOpenConns(1)
		if err := applySQLiteSchema(opened); err != nil {
			opened.Close()
			return nil, err
		}
	}
	return opened, nil
}

func applySQLiteSchema(d *db.DB) error {
	if _, err := d.Exec(schema); err != nil {
		return fmt.Errorf("sqlite schema: %w", err)
	}
	// Apply pending migrations recorded in the _migrations ledger (created
	// by the schema above). Each migration is idempotent via IF NOT EXISTS.
	for _, m := range migrations {
		var count int
		if err := d.QueryRow("SELECT COUNT(*) FROM _migrations WHERE name = ?", m.name).Scan(&count); err != nil {
			fmt.Printf("[database] WARNING: migration ledger check failed for %q: %v\n", m.name, err)
			continue
		}
		if count == 0 {
			if _, err := d.Exec(m.sql); err != nil {
				fmt.Printf("[database] WARNING: migration %q failed: %v\n", m.name, err)
				continue // don't mark as applied if it errored
			}
			if _, err := d.Exec("INSERT INTO _migrations (name) VALUES (?)", m.name); err != nil {
				fmt.Printf("[database] WARNING: failed to record migration %q: %v\n", m.name, err)
			}
		}
	}
	return nil
}

func applyPostgresSchema(d *db.DB) error {
	return EnsurePostgresSchema(d)
}

// EnsurePostgresSchema applies pgschema.sql (the bootstrap union of all
// historical migrations) to a fresh or existing Postgres database, then runs
// the incremental migration ledger so that NEW schema changes reach EXISTING
// Postgres databases too. This mirrors applySQLiteSchema and keeps both
// dialects in lockstep.
//
// Every migration name in the shared `migrations` list is recorded in
// schema_migrations; if the name also appears in pgMigrations its SQL is
// executed first. Names absent from pgMigrations are baseline-covered by
// pgschema.sql and are recorded without execution. Safe to call repeatedly.
func EnsurePostgresSchema(d *db.DB) error {
	if _, err := d.Exec(pgSchema); err != nil {
		return fmt.Errorf("postgres schema: %w", err)
	}
	for _, m := range migrations {
		var count int
		if err := d.QueryRow("SELECT COUNT(*) FROM schema_migrations WHERE name = $1", m.name).Scan(&count); err != nil {
			fmt.Printf("[database] WARNING: pg migration ledger check failed for %q: %v\n", m.name, err)
			continue
		}
		if count > 0 {
			continue
		}
		if pgSQL, ok := pgMigrations[m.name]; ok && pgSQL != "" {
			if _, err := d.Exec(pgSQL); err != nil {
				fmt.Printf("[database] WARNING: pg migration %q failed: %v\n", m.name, err)
				continue // don't mark as applied if it errored
			}
		}
		if _, err := d.Exec("INSERT INTO schema_migrations (name) VALUES ($1) ON CONFLICT (name) DO NOTHING", m.name); err != nil {
			fmt.Printf("[database] WARNING: failed to record pg migration %q: %v\n", m.name, err)
		}
	}
	return nil
}
