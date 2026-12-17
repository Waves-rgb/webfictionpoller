-- Initial schema, SQLite dialect (ARCHITECTURE.md §6).
-- Conventions: timestamps are BIGINT epoch-microseconds UTC; JSON is TEXT;
-- booleans are INTEGER 0/1; ids are INTEGER PRIMARY KEY AUTOINCREMENT.
-- SQLite pragmas (WAL, synchronous, foreign_keys, busy_timeout) are set at
-- connect time by wf-store, not here.

CREATE TABLE users (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    username      TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    created_at    BIGINT NOT NULL,
    last_login_at BIGINT
);

CREATE TABLE works (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    kind           TEXT NOT NULL DEFAULT 'text',
    title          TEXT NOT NULL,
    title_sort     TEXT NOT NULL DEFAULT '',
    author         TEXT NOT NULL DEFAULT '',
    description    TEXT NOT NULL DEFAULT '',
    cover_key      TEXT,
    publish_status TEXT NOT NULL DEFAULT 'unknown',
    started_at     BIGINT,
    aliases        TEXT NOT NULL DEFAULT '[]',
    tags           TEXT NOT NULL DEFAULT '[]',
    ext_ids        TEXT NOT NULL DEFAULT '{}',
    legacy_kind    TEXT,
    legacy_id      BIGINT,
    created_at     BIGINT NOT NULL,
    updated_at     BIGINT NOT NULL
);

CREATE INDEX idx_works_title ON works(title);
CREATE INDEX idx_works_legacy ON works(legacy_kind, legacy_id);

CREATE TABLE sources (
    id                   INTEGER PRIMARY KEY AUTOINCREMENT,
    work_id              INTEGER NOT NULL REFERENCES works(id) ON DELETE CASCADE,
    provider             TEXT NOT NULL,
    ext_id               TEXT NOT NULL,
    url                  TEXT NOT NULL,
    title                TEXT,
    author               TEXT,
    description          TEXT,
    cover_url            TEXT NOT NULL DEFAULT '',
    kind                 TEXT NOT NULL DEFAULT 'text',
    publish_status       TEXT NOT NULL DEFAULT 'unknown',
    is_primary           INTEGER NOT NULL DEFAULT 1,
    priority             BIGINT NOT NULL DEFAULT 100,
    enabled              INTEGER NOT NULL DEFAULT 1,
    list_state           TEXT NOT NULL DEFAULT '{}',
    health               TEXT NOT NULL DEFAULT 'ok',
    last_error           TEXT NOT NULL DEFAULT '',
    last_polled_at       BIGINT,
    last_ok_at           BIGINT,
    last_change_at       BIGINT,
    consecutive_failures BIGINT NOT NULL DEFAULT 0,
    consecutive_empty    BIGINT NOT NULL DEFAULT 0,
    poll_interval_ms     BIGINT NOT NULL DEFAULT 0,
    next_poll_at         BIGINT NOT NULL DEFAULT 0,
    created_at           BIGINT NOT NULL,
    updated_at           BIGINT NOT NULL,
    UNIQUE (provider, ext_id)
);

CREATE INDEX idx_sources_work ON sources(work_id);
CREATE INDEX idx_sources_work_provider ON sources(work_id, provider);
CREATE INDEX idx_sources_due ON sources(enabled, next_poll_at);

CREATE TABLE chapters (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    source_id      INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
    ch_key         TEXT NOT NULL,
    url            TEXT,
    title          TEXT,
    ch_number      REAL,
    volume         TEXT,
    published_at   BIGINT,
    word_count     INTEGER,
    page_count     INTEGER,
    ord            BIGINT NOT NULL DEFAULT 0,
    progress       REAL NOT NULL DEFAULT 0,
    progress_at    BIGINT,
    read_at        BIGINT,
    progress_origin TEXT,
    content_key    TEXT,
    content_hash   TEXT,
    content_at     BIGINT,
    content_error  TEXT,
    extras         TEXT NOT NULL DEFAULT '{}',
    first_seen_at  BIGINT NOT NULL,
    is_backlog     INTEGER NOT NULL DEFAULT 0,
    UNIQUE (source_id, ch_key)
);

CREATE INDEX idx_chapters_source_ord ON chapters(source_id, ord);
CREATE INDEX idx_chapters_source_published ON chapters(source_id, published_at);
CREATE INDEX idx_chapters_inbox ON chapters(is_backlog, first_seen_at, id);
CREATE INDEX idx_chapters_content_key ON chapters(content_key);

CREATE TABLE pages (
    chapter_id   INTEGER NOT NULL REFERENCES chapters(id) ON DELETE CASCADE,
    page_index   BIGINT NOT NULL,
    url          TEXT NOT NULL DEFAULT '',
    src          TEXT NOT NULL DEFAULT '{}',
    blob_key     TEXT,
    width        BIGINT,
    height       BIGINT,
    content_type TEXT NOT NULL DEFAULT '',
    state        TEXT NOT NULL DEFAULT 'pending',
    fetched_at   BIGINT,
    PRIMARY KEY (chapter_id, page_index)
);

CREATE INDEX idx_pages_blob_key ON pages(blob_key);

CREATE TABLE library (
    work_id          INTEGER PRIMARY KEY REFERENCES works(id) ON DELETE CASCADE,
    status           TEXT NOT NULL DEFAULT 'reading',
    rating           REAL NOT NULL DEFAULT -1,
    notes            TEXT NOT NULL DEFAULT '',
    archive_policy   TEXT NOT NULL DEFAULT 'none',
    pinned           INTEGER NOT NULL DEFAULT 0,
    added_at         BIGINT NOT NULL,
    last_read_at     BIGINT,
    current_chapter_id INTEGER REFERENCES chapters(id) ON DELETE SET NULL,
    current_progress REAL NOT NULL DEFAULT 0,
    chapter_count    BIGINT NOT NULL DEFAULT 0,
    unread_count     BIGINT NOT NULL DEFAULT 0,
    new_unread_count BIGINT NOT NULL DEFAULT 0,
    read_count       BIGINT NOT NULL DEFAULT 0,
    last_update_at   BIGINT,
    updated_at       BIGINT NOT NULL
);

CREATE INDEX idx_library_status ON library(status);
CREATE INDEX idx_library_pinned ON library(pinned);

CREATE TABLE covers (
    key          TEXT PRIMARY KEY,
    work_id      INTEGER REFERENCES works(id) ON DELETE SET NULL,
    url          TEXT NOT NULL,
    blob_key     TEXT NOT NULL,
    content_type TEXT NOT NULL DEFAULT '',
    width        BIGINT,
    height       BIGINT,
    fetched_at   BIGINT
);

CREATE INDEX idx_covers_work ON covers(work_id);

CREATE TABLE jobs (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    kind         TEXT NOT NULL,
    dedupe_key   TEXT,
    payload      TEXT NOT NULL DEFAULT '{}',
    state        TEXT NOT NULL DEFAULT 'queued',
    run_at       BIGINT NOT NULL,
    priority     BIGINT NOT NULL DEFAULT 100,
    attempts     BIGINT NOT NULL DEFAULT 0,
    max_attempts BIGINT NOT NULL DEFAULT 5,
    locked_by    TEXT,
    locked_at    BIGINT,
    last_error   TEXT,
    created_at   BIGINT NOT NULL,
    updated_at   BIGINT NOT NULL
);

CREATE INDEX idx_jobs_queue ON jobs(state, run_at, priority, id);
CREATE UNIQUE INDEX idx_jobs_dedupe ON jobs(kind, dedupe_key)
    WHERE dedupe_key IS NOT NULL AND state IN ('queued', 'running');

CREATE TABLE events (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    at         BIGINT NOT NULL,
    kind       TEXT NOT NULL,
    work_id    INTEGER,
    source_id  INTEGER,
    chapter_id INTEGER,
    data       TEXT NOT NULL DEFAULT '{}'
);

CREATE INDEX idx_events_at ON events(at);
CREATE INDEX idx_events_work ON events(work_id);

CREATE TABLE sync_accounts (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    provider     TEXT NOT NULL,
    mode         TEXT NOT NULL,
    label        TEXT NOT NULL DEFAULT '',
    secret       TEXT NOT NULL DEFAULT '',
    status       TEXT NOT NULL DEFAULT 'disconnected',
    last_sync_at BIGINT,
    last_error   TEXT NOT NULL DEFAULT '',
    options      TEXT NOT NULL DEFAULT '{}',
    created_at   BIGINT NOT NULL,
    updated_at   BIGINT NOT NULL
);

CREATE TABLE sync_links (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id        INTEGER NOT NULL REFERENCES sync_accounts(id) ON DELETE CASCADE,
    work_id           INTEGER NOT NULL REFERENCES works(id) ON DELETE CASCADE,
    ext_id            TEXT NOT NULL,
    remote_status     TEXT,
    remote_updated_at BIGINT,
    last_seen_at      BIGINT,
    dirty             INTEGER NOT NULL DEFAULT 0,
    UNIQUE (account_id, work_id),
    UNIQUE (account_id, ext_id)
);

CREATE INDEX idx_sync_links_account ON sync_links(account_id);
CREATE INDEX idx_sync_links_work ON sync_links(work_id);

CREATE TABLE sessions (
    token_hash   TEXT PRIMARY KEY,
    user_id      INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    csrf_token   TEXT NOT NULL,
    data         TEXT NOT NULL DEFAULT '{}',
    created_at   BIGINT NOT NULL,
    expires_at   BIGINT NOT NULL,
    last_seen_at BIGINT NOT NULL
);

CREATE INDEX idx_sessions_expires ON sessions(expires_at);

CREATE TABLE api_tokens (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id       INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    token_hash    TEXT NOT NULL UNIQUE,
    prefix        TEXT NOT NULL DEFAULT '',
    label         TEXT NOT NULL DEFAULT '',
    device_id     TEXT NOT NULL DEFAULT '',
    legacy_bcrypt TEXT,
    created_at    BIGINT NOT NULL,
    last_used_at  BIGINT,
    expires_at    BIGINT,
    revoked_at    BIGINT
);

CREATE INDEX idx_api_tokens_user ON api_tokens(user_id);

CREATE TABLE provider_configs (
    provider   TEXT PRIMARY KEY,
    cookies    TEXT NOT NULL DEFAULT '',
    username   TEXT NOT NULL DEFAULT '',
    secret     TEXT NOT NULL DEFAULT '',
    options    TEXT NOT NULL DEFAULT '{}',
    updated_at BIGINT NOT NULL
);

CREATE TABLE settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE blobs (
    key            TEXT PRIMARY KEY,
    kind           TEXT NOT NULL,
    size           INTEGER NOT NULL,
    content_type   TEXT NOT NULL DEFAULT '',
    created_at     BIGINT NOT NULL,
    last_access_at BIGINT
);

CREATE INDEX idx_blobs_created ON blobs(created_at);

-- Library search (SQLite-specific): FTS5 over work title, author and aliases,
-- kept in sync with works by triggers so the store never maintains it by hand.
CREATE VIRTUAL TABLE library_fts USING fts5(
    work_id UNINDEXED,
    title,
    author,
    aliases
);

CREATE TRIGGER works_fts_insert AFTER INSERT ON works BEGIN
    INSERT INTO library_fts (work_id, title, author, aliases)
    VALUES (new.id, new.title, new.author, new.aliases);
END;

CREATE TRIGGER works_fts_delete AFTER DELETE ON works BEGIN
    DELETE FROM library_fts WHERE work_id = old.id;
END;

CREATE TRIGGER works_fts_update AFTER UPDATE ON works BEGIN
    DELETE FROM library_fts WHERE work_id = old.id;
    INSERT INTO library_fts (work_id, title, author, aliases)
    VALUES (new.id, new.title, new.author, new.aliases);
END;
