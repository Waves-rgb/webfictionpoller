# webfictionpoller — Data Model, Storage, HTTP API, Auth & Ops Breakdown

Scope: full read-only technical breakdown of `/home/qed/Projects/go/webfiction_poller` as of 2026-12-11 (working tree, master). This document is the specification input for a ground-up Rust rewrite and a lossless data migration off the existing schema. Everything below is verified by reading the code unless explicitly labeled **(inferred)**.

Key sources: `internal/database/db.go`, `internal/database/pgschema.sql`, `internal/db/db.go`, `internal/handlers/store*.go`, `internal/handlers/comic_store.go`, `internal/api/{auth,store}.go`, `internal/api/v1/{server,dto,openapi,store_iface}.go`, `internal/auth/auth.go`, `internal/crypto/vault.go`, `cmd/main.go`, `cmd/migrate/main.go`, `MIGRATION.md`, `POSTGRES_AUDIT.md`, `README.md`, `Dockerfile`, `docker-compose.yml`, `.github/workflows/build.yml`, and the SQLite snapshot `data/data.db`.

---

## 1. Complete schema

### 1.1 Entity overview

There are two parallel domains in one database: **text fiction** (`series`/`chapters`) and **comics** (`comic_series`/`comic_chapters`/`comic_pages`), plus users/auth, provider credentials, settings, sessions, multi-source failover, and a Postgres-only migration ledger.

### 1.2 SQLite schema (bootstrap + migrations)

Bootstrap: `internal/database/db.go:11-65` (`schema` const). Migrations: `db.go:72-193` (ordered list `migrations`), ledger table `_migrations (name TEXT PRIMARY KEY)` (`db.go:64`).

Bootstrap tables:

| Table | Columns (SQLite) | Notes |
|---|---|---|
| `users` | `id INTEGER PK AUTOINCREMENT`, `username TEXT NOT NULL UNIQUE`, `password_hash TEXT NOT NULL` | db.go:14-18 |
| `series` | `id`, `title TEXT NOT NULL`, `author TEXT DEFAULT ''`, `source_url TEXT NOT NULL UNIQUE`, `provider_name TEXT NOT NULL`, `rating REAL DEFAULT -1.0 CHECK(rating>=-1 AND rating<=10)`, `status TEXT DEFAULT 'active' CHECK(status IN ('active','dropped','hiatus','binge'))`, `created_at DATETIME DEFAULT CURRENT_TIMESTAMP` | db.go:20-29 |
| `chapters` | `id`, `series_id INTEGER NOT NULL FK→series ON DELETE CASCADE`, `title TEXT NOT NULL`, `url TEXT NOT NULL`, `published_at DATETIME` (nullable), `is_read BOOLEAN DEFAULT 0`, `created_at DATETIME DEFAULT CURRENT_TIMESTAMP`, `UNIQUE(series_id, url)` | db.go:31-41 |
| `provider_configs` | `id`, `provider_name TEXT NOT NULL UNIQUE`, `cookie_data TEXT DEFAULT ''`, `last_polled DATETIME` | db.go:43-48 |
| `sessions` | `token TEXT PRIMARY KEY`, `data BLOB NOT NULL`, `expiry TEXT NOT NULL` (scs session-store shape) | db.go:55-59 |

Migration list (db.go:72-193), in order — each recorded in `_migrations` after successful apply:

1. `add_preview_html` — `chapters.preview_html TEXT DEFAULT ''`
2. `unrated_rating` — data migration `UPDATE series SET rating = -1 WHERE rating = 5.0 OR rating = 0` (old 0..10 integer scheme → −1 = unrated)
3. `provider_credentials` — `provider_configs.username TEXT DEFAULT ''`
4. `provider_encrypted_password` — `provider_configs.encrypted_password TEXT DEFAULT ''`
5. `series_summary` — `series.summary TEXT DEFAULT ''`
6. `series_image_url` — `series.image_url TEXT DEFAULT ''`
7. `provider_login_tested` — `provider_configs.login_tested BOOLEAN DEFAULT 0`
8. `series_archive` — `series.archive BOOLEAN DEFAULT 0`
9. `chapter_content_html` — `chapters.content_html TEXT DEFAULT ''` (holds **gzipped** HTML when `content_compressed`=1)
10. `chapter_images` — table `(id, chapter_id FK→chapters CASCADE, url, data BLOB, content_type TEXT DEFAULT '', UNIQUE(chapter_id, url))`
11. `chapter_images_idx` — `idx_chapter_images_chapter(chapter_id)`
12. `settings_table` — `settings(key TEXT PRIMARY KEY, value TEXT NOT NULL)`
13. `content_compressed` — `chapters.content_compressed BOOLEAN DEFAULT 0`
14. `reading_progress` — `(series_id INTEGER PRIMARY KEY FK→series CASCADE, chapter_id FK→chapters CASCADE, scroll_position REAL DEFAULT 0, updated_at)` — **one row per series** (per-chapter scroll is stored as chapter_id + fractional scroll into it)
15. `comic_series` — `(id, source_id TEXT, title, author, artist, description, cover_url, source_url UNIQUE, provider_name DEFAULT 'mangadex', status DEFAULT 'active', genres, rating REAL DEFAULT -1, created_at)` (db.go:102-116)
16. `comic_series_idx` — `idx_comic_series_provider(provider_name)`
17. `comic_chapters` — `(id, series_id FK CASCADE, source_id TEXT UNIQUE, title, chapter_num TEXT, volume_num TEXT, source_url, pages INT, is_read BOOL, downloaded BOOL, published_at **TEXT** (not DATETIME), created_at)` (db.go:118-132)
18. `comic_chapters_idx` — `idx_comic_chapters_series(series_id)`
19. `comic_pages` — `(id, chapter_id FK CASCADE, page_index INT, image_url, data BLOB nullable, content_type, UNIQUE(chapter_id, page_index))`
20. `comic_pages_idx` — `idx_comic_pages_chapter(chapter_id)`
21. `comic_reading_progress` — `(series_id PK FK CASCADE, chapter_id FK, page_index INT DEFAULT 0, updated_at)`
22. `api_tokens` — `(id, user_id FK→users CASCADE, token_hash TEXT NOT NULL UNIQUE, label TEXT DEFAULT '', device_id TEXT DEFAULT '', created_at, last_used_at NULL, expires_at NULL, revoked_at NULL)` (db.go:153-164)
23. `api_tokens_idx` — `idx_api_tokens_user(user_id)`
24. `api_tokens_hash_idx` — `idx_api_tokens_hash(token_hash)`
25. `series_sources` — `(id, series_id FK→series CASCADE, provider_name, source_url, priority INT DEFAULT 100, is_primary INT DEFAULT 0, last_ok, last_fail, last_error TEXT DEFAULT '', consecutive_fails INT DEFAULT 0, disabled INT DEFAULT 0, created_at, UNIQUE(series_id, source_url))` (db.go:167-182)
26. `series_sources_idx` — `idx_series_sources_series(series_id)`
27. `series_sources_seed` — data migration: seed one primary source per legacy series from `series.provider_name`/`source_url` with `priority=0, is_primary=1` (db.go:184-186)
28. `chapter_word_count` — `chapters.word_count INTEGER NOT NULL DEFAULT 0`
29. `chapter_premium` — `chapters.premium BOOLEAN NOT NULL DEFAULT 0` (paywall flag)
30. `comic_page_width` / 31. `comic_page_height` — `comic_pages.width/height INTEGER NOT NULL DEFAULT 0`
32. `chapters_unread_idx` — **partial index** `idx_chapters_unread ON chapters(is_read) WHERE is_read = 0` (db.go:191)
33. `chapters_feed_idx` — `idx_chapters_feed ON chapters(published_at DESC, id DESC)` (db.go:192)

### 1.3 Postgres schema

Bootstrap: `internal/database/pgschema.sql` (embedded at db.go:215-216). Ledger: `schema_migrations (name TEXT PRIMARY KEY, applied_at TIMESTAMPTZ DEFAULT NOW())` (pgschema.sql:160-163).

Full table/column matrix (PG vs SQLite divergences bolded):

- `users`: `id BIGSERIAL PK` (**INTEGER AUTOINCREMENT**), rest identical.
- `series`: `id BIGSERIAL`; columns `NOT NULL DEFAULT ''` where SQLite uses bare `DEFAULT ''` (NOT NULL added); `rating DOUBLE PRECISION` (**REAL**); `archive BOOLEAN` (**BOOLEAN DEFAULT 0**); `created_at TIMESTAMPTZ DEFAULT NOW()` (**DATETIME CURRENT_TIMESTAMP**, second-precision text in SQLite); plus summary/image_url in bootstrap (SQLite gets them via migrations).
- `chapters`: `id BIGSERIAL`; `series_id BIGINT REFERENCES series(id) ON DELETE CASCADE`; `published_at TIMESTAMPTZ` nullable; `is_read BOOLEAN NOT NULL DEFAULT FALSE`; **`content_html BYTEA DEFAULT ''`** (SQLite: `TEXT` — gzip bytes stored as BLOB affinity anyway; POSTGRES_AUDIT.md:160-172 "P2d" documents this deliberate divergence); `preview_html TEXT NOT NULL DEFAULT ''`; `content_compressed/word_count/premium` in bootstrap.
- Indexes: `idx_chapters_series_id`, `idx_chapters_is_read`, `idx_chapters_published_at`, `idx_chapters_unread ... WHERE is_read = false` (PG predicate `false` vs SQLite `0` — db.go:209-211), `idx_chapters_feed`.
- `provider_configs`: all columns `NOT NULL DEFAULT`; `login_tested BOOLEAN`; `last_polled TIMESTAMPTZ` nullable.
- `settings`: identical shape.
- `chapter_images`: `data BYTEA NOT NULL`.
- `reading_progress`: `series_id BIGINT PRIMARY KEY REFERENCES series(id) ON DELETE CASCADE`; `scroll_position DOUBLE PRECISION`.
- `api_tokens`: identical + BIGSERIAL/TIMESTAMPTZ.
- `comic_series` / `comic_chapters` / `comic_pages` / `comic_reading_progress`: mirror SQLite; **`comic_chapters.published_at TEXT NOT NULL DEFAULT ''` on BOTH dialects** (string, not a timestamp — POSTGRES_AUDIT.md:168-172 "P2e"); `comic_pages.data BYTEA` nullable.
- `sessions`: `token TEXT PK, data BYTEA NOT NULL, expiry TIMESTAMPTZ NOT NULL` (pgschema.sql:152-158; comment: "scs session store expects this exact shape"). SQLite keeps `expiry TEXT`.
- `schema_migrations`: PG only (SQLite ledger is `_migrations`, no `applied_at`).
- `series_sources`: `is_primary/disabled BOOLEAN`; seed INSERT duplicated in pgschema.sql:185-190 (idempotent).

### 1.4 Migration runners

**SQLite** (`applySQLiteSchema`, db.go:247-270): exec bootstrap `schema` (all `IF NOT EXISTS`), then for each entry in `migrations`: check `SELECT COUNT(*) FROM _migrations WHERE name = ?`; if absent, exec its SQL then `INSERT INTO _migrations`. **Failures are warn-and-continue** — a failed migration is logged and skipped, and startup proceeds with partial schema (db.go:260-267).

**Postgres** (`EnsurePostgresSchema`, db.go:286-310): exec `pgschema.sql` (bootstrap union), then for each `migrations` name: check `schema_migrations`; if present in the `pgMigrations` map (db.go:204-213), run the PG-specific SQL first; then record the name (`ON CONFLICT DO NOTHING`). Names absent from `pgMigrations` are treated as "baseline-covered" and recorded without execution. The `pgMigrations` map currently holds only 4 entries: `comic_page_width`, `comic_page_height`, `chapters_unread_idx` (predicate `false`), `chapters_feed_idx`. A parity test (`db_test.go`) asserts ledgers agree.

Open/dialect detection: `db.Open(connStr)` (db.go:225-245) routes `postgres://`/`postgresql://`/libpq `host=` DSNs to pgx/stdlib, everything else to mattn/go-sqlite3; SQLite is capped at `SetMaxOpenConns(1)` (db.go:238), Postgres uncapped.

**cmd/migrate** (`cmd/migrate/main.go`): one-shot SQLite→Postgres copier. Flags `-from` (SQLite path), `-to` (PG URL), `-batch` (default 500). Applies `EnsurePostgresSchema`, then for 12 tables **TRUNCATE … RESTART IDENTITY CASCADE** then stream `SELECT cols` → multi-row `INSERT … ON CONFLICT DO NOTHING` batches. Table order/column lists at main.go:59-76. **`sessions` deliberately skipped** (main.go:73-75, "ephemeral"). Note the copied `chapters` column list omits `word_count` and `premium` (main.go:63) — those columns are DEFAULT-filled on the PG side, so a migration loses per-chapter word counts and premium flags for any content archived before the copy. `settings`, `series_sources` are also NOT in the copy list (main.go:59-76) — `series_sources` is rebuilt by the pgschema seed (from `series` denormalized columns), so **alternate (non-primary) sources and all health/failover state are lost by cmd/migrate**; `settings` (reader settings, archive_all, per-provider poll intervals) is lost entirely. Finally `syncSequences` (main.go:188-202) bumps every BIGSERIAL sequence past max(id)+1.

### 1.5 Why Postgres

- MIGRATION.md:69 — "Postgres switch is optional and not needed unless `data.db` > 5 GB. Skip it." (scale rationale)
- POSTGRES_AUDIT.md — the whole doc exists because the PG deployment hit `/series/add` 500s (`LastInsertId()` → `driver.ErrSkip` on pgx). It catalogs the dialect hazard classes (see §9).
- db.go:232 — "Postgres handles concurrent writes natively; no conn cap" vs SQLite's 1-connection cap.
- docker-compose.yml:32-47 — production compose runs `postgres:16-alpine`.

---

## 2. Route table

### 2.1 Global middleware chain (cmd/main.go:193-356)

Outermost first: `nosurf` (CSRF) → `httpx.Compress` (br/gzip) → `httpx.ServerTiming` → `chi Logger` → `Recoverer` → routes (main.go:194-195, 343). Web-UI group additionally: `sessionManager.LoadAndSave` → `securityHeaders` → `htmlCachePolicy` (main.go:208-214). `/api/v1` is mounted directly on `r` (main.go:197) — it gets Logger/Recoverer/Compress/ServerTiming but **not** session middleware, security headers, or the HTML cache policy. nosurf exempts `/api/v1/*`, GET/HEAD/OPTIONS (main.go:351-356).

### 2.2 `/api/v1/*` (internal/api/v1/server.go:64-132)

Auth: bearer token OR session fallback via `api.Authenticator.Middleware(true)`; sets `Vary: Authorization` (api/auth.go:47). `/api/v1/openapi.json`, `/api/v1/meta`, `/api/v1/auth/login` are public (login gated by `HasUsersGate` which re-checks `SELECT COUNT(*) FROM users` per request, api/auth.go:122-134).

| Method+Path | Auth | Handler | Store calls | Response notes |
|---|---|---|---|---|
| GET /api/v1/openapi.json | none | `openAPISpec` (server.go:1634) | — | inline JSON spec (openapi.go:6-102) |
| GET /api/v1/meta | none | `serverMeta` (server.go:213) | — | `Cache-Control: no-store`; build_version/commit/started_at/go_version |
| POST /api/v1/auth/login | none (HasUsersGate) | `authLogin` (server.go:152) | `auth.Authenticate`, `TokenStore.IssueToken` | returns plaintext token once |
| GET /api/v1/auth/me | bearer/session | `authMe` (server.go:186) | `users` lookup | |
| POST /api/v1/auth/logout | authed | `authLogout` (server.go:200) | — | no-op `{ok:true}` |
| GET/POST /api/v1/tokens | authed | `listTokens`/`issueToken` (server.go:228-268) | `ListTokensForUser`/`IssueToken` | 201, plaintext once |
| DELETE /api/v1/tokens/{id} | authed | `revokeToken` (server.go:270) | `RevokeToken` (scoped to own user) | 404 on missing/foreign |
| GET /api/v1/library?kind=text\|comic | authed | `libraryIndex` (server.go:292) | `ListSeries` / `ListComicSeries` | `WriteJSONCached` |
| GET /api/v1/library/{id} | authed | `libraryDetail` (server.go:322) | `GetSeriesByID`+`GetReaderChapters` (or comic equivalents) | `WriteJSONCached` |
| GET /api/v1/library/{id}/page?kind= | authed | `libraryPage` (server.go:379) | `GetTextSeriesPage` / `GetComicSeriesPage` (fat aggregates) | one round trip: series + counters + full chapter list + sources + `next_chapter_id` |
| GET /api/v1/library/{id}/sources | authed | `listSeriesSources` (server.go:491) | `ListSources` | |
| POST /api/v1/library/{id}/sources | authed | `addSeriesSource` (server.go:520) | `AddSource`; validates provider + `MatchURL` | 201 |
| PATCH /api/v1/library/{id}/sources/{sourceID} | authed | `updateSeriesSource` (server.go:560) | `UpdateSource` (priority −1 = unchanged) | |
| DELETE /api/v1/library/{id}/sources/{sourceID} | authed | `deleteSeriesSource` (server.go:581) | `DeleteSource` | 409 `last_source` if last remaining |
| POST /api/v1/library/{id}/sources/{sourceID}/promote | authed | `promoteSeriesSource` (server.go:605) | `PromoteSource` | |
| GET /api/v1/chapters | authed | `chapterList` (server.go:666) | `GetTimeViewCursor` (keyset) or `GetTimeView`+`GetChapterWordCounts` (legacy offset) | `next_cursor` = `<unix-nanos>__<id>`, `has_more`; limit clamp 1..100 default 50 |
| GET /api/v1/chapters/{id} | authed | `chapterGet` (server.go:763) | `GetChapterWithProvider` | |
| GET /api/v1/chapters/{id}/content | authed | `chapterContent` (server.go:786) | `GetChapterForReader` (via type assert), `GetChapterWithProvider` | premium→`premium:true`; cached→html; uncached→`url`+`provider` for phone direct-fetch |
| POST /api/v1/chapters/{id}/cache | authed | `cacheChapterContent` (server.go:882) | `SaveChapterContent`, `SetChapterWordCount` | phone pushes fetched HTML back ("push-cache") |
| POST /api/v1/chapters/{id}/read | authed | `chapterMarkRead` (server.go:861) | `MarkChapterRead` | |
| GET /api/v1/read/chapter/{id} | authed | `readChapter` (server.go:940) | `GetComicChapterByID`, `GetComicChapterPages`, `GetAdjacentComicChapterIDs` | comic reader manifest (page URLs point at `/comics/page/{ch}/{idx}`) |
| GET /api/v1/unread-count | authed | `unreadCount` (server.go:919) | `GetUnreadChapterCount` | |
| GET /api/v1/poll/status | authed | `pollStatus` (server.go:995) | pool.PollProgress | 503 if no pool |
| POST /api/v1/poll/now | authed | `pollNow` (server.go:1003) | `pool.SubmitAll(store)` | 202 |
| GET /api/v1/metrics/providers | authed | `providerMetrics` (server.go:1019) | pool.MetricsSnapshots | |
| POST /api/v1/downloads/comics/{chapterID} | authed | `downloadComicChapter` (server.go:1045) | comic store + provider PageList + `SaveComicPage*` | 202, in-memory tracker |
| GET /api/v1/downloads/comics/{chapterID}/status | authed | `downloadComicChapterStatus` (server.go:1102) | tracker / `GetComicChapterByID` | |
| GET /api/v1/downloads/comics/{chapterID}/cbz | authed | `downloadComicChapterCBZ` (server.go:1125) | pages + `GetComicPageReader` | streamed zip + ComicInfo.xml |
| GET /api/v1/downloads/chapters/{chapterID} | authed | `downloadTextChapter` (server.go:1192) | `GetChapterForReader`, provider `FetchChapter`, `SaveChapterContent` | 402 for premium |
| POST /api/v1/library/{id}/archive | authed | `archiveSeries` (server.go:1279) | `GetReaderChapters`, `GetChapterArchivedContent`, provider fetch, `SaveChapterContent` | 202 bulk-fetch job |
| GET /api/v1/library/{id}/archive/status | authed | `archiveSeriesStatus` (server.go:1351) | tracker | idle fallback state `running` |
| GET /api/v1/providers | authed | `providersList` (server.go:1426) | plugin registry | |
| GET /api/v1/discover/providers | authed | `discoverProviders` (server.go:1455) | plugin registry | |
| GET /api/v1/discover/search?provider&q&page | authed | `discoverSearch` (server.go:1478) | provider Search (live upstream) | |
| GET /api/v1/discover/browse?provider&category&page | authed | `discoverBrowse` (server.go:1541) | provider Browse | |
| GET /api/v1/discover/categories?provider | authed | `discoverCategories` (server.go:1609) | provider BrowseCategories | |

Privilege model on v1: **single-user**. Any valid bearer token or browser session grants full access to everything (no per-user scoping of series; `userID` is read but unused outside /auth/me and tokens).

### 2.3 Web UI (session-authenticated unless noted; cmd/main.go:216-335)

Session group (`LoadAndSave`): `/favicon.ico` (redirect → `/static/favicons/royalroad.ico`), `GET/POST /login` (public; POST has IP ban middleware), `GET/POST /setup` (public when no users exist; creates first admin), `GET /static/app.css|htmx.min.js|alpine.min.js` (public), `GET /sw.js`, `GET /manifest.webmanifest` (public, `Cache-Control: no-cache`), `GET /static/favicons/{provider}` (public), `POST /logout`.

Authed group (`authMiddleware`: redirect to `/setup` when no users, `/login` when no session — main.go:738-753):

| Route | Handler | Template | Store calls |
|---|---|---|---|
| GET / | `Dashboard` (series_handlers.go:17) | dashboard.html | `GetSeriesView`, `ListSeriesSorted`, `GetRatingDistribution`, `GetTimeView(0,50)`, `GetDashboardStats` |
| GET /series/add, POST /series/add | `AddSeriesPage`/`AddSeries` | add_series.html | metadata fetch + `AddSeries` + async `InsertChapters` |
| GET /series/import, POST /series/import | `ImportOPMLPage`/`ImportOPML` | import_opml.html | OPML parse, `GetSeriesBySourceURL`, `AddSeries`, pool submit |
| GET /series/export | `ExportOPML` | (file) | `ListSeries` |
| GET /series/backup | `ExportBackup` | (file) | `ExportBackup` (N+1) |
| POST /series/backup | `ImportBackup` | (redirect /) | `ImportBackup` |
| GET /admin/plugins, POST /admin/plugins/poll-interval | `PluginsPage`/`SavePluginPollInterval` | plugins.html | `GetSetting`/`SetSetting("poll_interval:<name>")` |
| GET/POST /admin/series/{id}/sources (+promote/toggle/delete) | `sources_handlers.go` | sources.html | `GetSeriesByID`, `ListSources`, `AddSource`, `PromoteSource`, `UpdateSource`, `DeleteSource` |
| GET/POST /admin/providers | `ProviderConfigPage`/`SaveProviderConfig` | provider_config.html | `GetProviderConfig`, `UpsertProviderConfig`, vault encrypt/decrypt, provider Login/SetCookies |
| GET /admin/logs, GET /api/logs | `LogsPage`/`LogsData` | logs.html | logging.ReadLogs |
| GET /admin/library | `LibraryPage` (series_handlers.go:362) | library.html | `GetSetting("archive_all")`, `GetArchiveStats` |
| GET /api/chapters/time | `TimePagePartial` (series_handlers.go:83) | time_page_partial.html (htmx) | `GetTimeView(page,50)` |
| GET /api/chapters/{id}/preview | `ChapterPreview` (series_handlers.go:114) | chapter_preview.html | `GetChapterWithProvider`, `GetChapterArchivedContent`, live fetch, `SavePreviewHTML` |
| POST /api/chapters/{id}/read | `MarkChapterRead` (reader_handlers.go:18) | — | `MarkChapterRead` |
| POST /api/series/{id}/status | `UpdateSeriesStatus` | — (`HX-Redirect: /`) | `UpdateSeriesStatus` |
| POST /api/series/{id}/rating | `UpdateSeriesRating` | — (200, htmx swap none) | `UpdateSeriesRating` |
| POST /api/series/{id}/read-all | `MarkAllRead` | — (`HX-Redirect: /`) | `MarkAllSeriesRead` |
| POST /api/read-all | `MarkAllChaptersRead` | — (`HX-Redirect: /`) | `MarkAllChaptersRead` (global) |
| GET /api/unread-count | `UnreadCountAPI` | — | `GetDashboardStats` |
| POST /api/series/{id}/delete | `DeleteSeries` | — (`HX-Redirect: /`) | `DeleteSeries` |
| POST /api/series/{id}/sync | `SyncSeriesNow` (sync_handlers.go:39) | — | `GetSeriesByID`, provider PollUpdates, `InsertChapters` |
| POST /api/poll, GET /api/poll/progress | `PollNow`/`PollProgress` | — | GetAllActiveSeries + pool submit |
| POST /api/providers/check-auth, GET /api/providers/password | `CheckAuthProvider`/`GetProviderPassword` | — | vault decrypt, `SetLoginTested` |
| POST /api/series/{id}/archive | `UpdateSeriesArchive` (archive_handlers.go:14) | — | `UpdateSeriesArchive` (the boolean flag) |
| POST /api/series/{id}/archive/delete | `DeleteSeriesArchive` | — | `DeleteSeriesArchive` |
| POST /api/series/{id}/archive/re-archive | `ReArchiveSeries` | — | `TriggerReArchive` |
| GET /api/archive/status | `ArchiverStatusAPI` | — | archiver status |
| GET/POST /api/archive/all | `ArchiveAllAPI` | — | `GetSetting`/`SetSetting("archive_all")` |
| POST /api/archive/run | `TriggerArchiveNow` | — | archiver RunOnce (goroutine) |
| GET /api/archive/storage | `StorageInfoAPI` | — | `GetStorageInfo` |
| DELETE /api/reader/chapter/{id}/archive | `DeleteChapterArchive` | — | `DeleteChapterArchive` |
| GET /api/search?q= | `SearchSeries` | — | `SearchSeries` |
| GET /api/version, POST /api/version/check, POST /api/version/update | update.go:114-155 | — | GitHub API + docker CLI |
| GET /admin/version | `VersionPage` | version.html | |
| GET/POST /admin/tokens, POST /admin/tokens/revoke | token_handlers.go:25-104 | tokens.html | TokenStore |
| GET /reader/{id} | `ReaderPage` (reader_handlers.go:71) | reader.html | `GetSeriesByID`, `GetReaderSettings` |
| GET /api/reader/{id}/chapters | `ReaderChaptersAPI` | — | `GetReaderChapters`, `GetReadingProgress` |
| GET /api/reader/chapter/{id} | `ReaderChapterContentAPI` | — | `GetChapterForReader`, `GetAdjacentChapterIDs`, async fetch+`SaveChapterContent` |
| GET /api/reader/chapter/{id}/comments | `ReaderChapterCommentsAPI` | — | provider comments (live) |
| POST /api/reader/progress | `ReaderSaveProgressAPI` (reader_handlers.go:269) | — | `SaveReadingProgress` (**form values**: series_id, chapter_id, scroll_position) |
| GET/PUT /api/reader/settings | `ReaderSettingsAPI` | — | `GetReaderSettings`/`SaveReaderSettings` (settings key `reader_settings`, JSON blob) |
| GET /comics, GET /comics/read/{id} | `ComicBrowsePage`/`ComicReaderPage` | comic_browse/comic_reader | — |
| GET /discover | `DiscoverPage` (discover_handlers.go:14) | discover.html | plugin registry |
| GET /api/discover/search | `DiscoverSearchAPI` | — | provider Search |
| GET /api/comics/search | `ComicSearchAPI` | — | provider SearchManga |
| POST /api/comics/series | `ComicAddSeriesAPI` | — | `GetComicSeriesBySourceURL`, `MangaDetails`, `AddComicSeries`, `UpsertComicChapters` |
| GET /api/comics/library | `ComicLibraryAPI` | — | `ListComicSeries`, `GetComicChapterCountsBatch` |
| GET /api/comics/series/{id} | `ComicSeriesDetailAPI` | — | series + chapters + `GetComicReadingProgress` |
| DELETE /api/comics/series/{id} | `ComicDeleteSeriesAPI` | — | `DeleteComicSeries` (FK cascades) |
| POST /api/comics/series/{id}/refresh | `ComicRefreshChaptersAPI` | — | `RefreshComicChapters` |
| POST /api/comics/series/{id}/read-all | `ComicMarkAllReadAPI` | — | `MarkComicAllRead` |
| POST /api/comics/series/{id}/rating, /status | `ComicUpdateRatingAPI`/`StatusAPI` | — | comic rating/status UPDATE |
| GET /api/comics/chapter/{id}/pages | `ComicChapterPagesAPI` | — | chapter + pages, may `SaveComicPage` metadata rows |
| POST /api/comics/chapter/{id}/read | `ComicMarkReadAPI` | — | `MarkComicChapterRead` |
| POST /api/comics/chapter/{id}/download (+/status, /cancel) | comic download endpoints | — | tracker + `ComicPageBlobStored`/`SaveComicPageWithDims`/`MarkComicChapterDownloaded` |
| GET /api/comics/chapter/{id}/cbz | `ComicChapterCBZAPI` | — | pages + `GetComicPageReader` |
| GET /comics/page/{chapterId}/{pageIndex} | `ComicServePage` (comic_handlers.go:401) | image bytes | `GetComicPageData`, `GetComicPageMeta`, lazy `BackfillComicPageDims`, upstream fetch + `SaveComicPageWithDims` + `MarkComicChapterDownloaded` |
| POST /api/comics/progress | `ComicSaveProgressAPI` | — | `SaveComicReadingProgress` (JSON body) |

### 2.4 OPDS (cmd/main.go:199-206)

Auth: `opdsAuth` middleware (main.go:760-788) — passes when no users exist; else Bearer token via `TokenStore.LookupToken` OR HTTP Basic via `auth.Authenticate`; failure → 401 + `WWW-Authenticate: Basic realm="WebFiction Poller OPDS"`.

| Route | Handler |
|---|---|
| GET /opds | `Catalog.ServeRoot` — single Atom acquisition feed listing archived-or-all text series (EPUB links) + all comics (CBZ links); catalog shape switches on setting `archive_all` (opds/catalog.go:47-59) |
| GET /opds/cover/{id} | proxies `series.image_url` (safefetch), ETag=sha256(URL), `public, max-age=604800` (catalog.go:131-176) |
| GET /opds/epub/{id} | generates EPUB3 in memory from archived chapters (catalog.go:178-216, generateEPUB 273-388): mimetype stored-uncompressed, container.xml, toc.ncx, toc.xhtml nav, content.opf (dc:identifier `urn:uuid:wfp-series-{id}`), title page, per-chapter XHTML; cover fetched upstream (≤5 MB); `Content-Length` set (buffered, not streamed) |
| GET /opds/images/{chapterId}/{url} | serves `chapter_images` bytes, ETag=sha256(bytes) (catalog.go:218-252) |
| GET /opds/comic/{id}/cbz | whole-series CBZ: every chapter's cached pages, names `{chapterID:05}-{page:05}.jpg` (catalog.go:505-573) |

OPDS note: `ServeRoot` uses raw string-building with `html.EscapeString`; the feed `<updated>` on text entries is `series.created_at`, not chapter activity.

### 2.5 Static / PWA

- `/static/app.css|htmx.min.js|alpine.min.js` — embedded, pre-encoded brotli(5)+gzip, strong sha256 ETag, `public, max-age=31536000, immutable`, `Vary: Accept-Encoding` (main.go:471-498). Templates reference with `?v=<commit>` (`assetVer`, templates.go:74-77).
- `/sw.js` — build-version interpolated from `__BUILD_VERSION__`, `Cache-Control: no-cache`, `X-Content-Type-Options: nosniff` (main.go:231-236).
- `/manifest.webmanifest` — `no-cache` (main.go:237-241).
- `/static/favicons/{provider}` — lazy single-flight upstream fetch cached in memory, 64 KB cap, miss-set prevents retries; `Cache-Control: public, max-age=86400`, ETag `"<name>"`, served via `http.ServeContent` (favicon.go:61-141).

---

## 3. Store layer — every SQL statement, cost, hazards

`handlers.Store` wraps `*db.DB` (dialect-rebinding; `?`→`$N` naive scanner, no string-literal awareness — internal/db/db.go:98-122). `blob.Store` optional for comic pages.

### 3.1 Text series (store_series.go)

- `GetSeriesView` (store_series.go:16-79) — dashboard. **Query 1**: active/binge series with ≥1 chapter, `ORDER BY rating ASC, title ASC`, with `EXISTS` subselect per row. **Query 2**: `ROW_NUMBER() OVER (PARTITION BY series_id ORDER BY published_at DESC, id DESC)` over the **entire `chapters` table**, filter `rn <= 30`. This is a full chapters-table scan + sort on every dashboard render. With ~678 series/32k chapters it is the most expensive recurring UI query. (Comment at :11-15 notes it replaced an N+1.)
- `GetSeriesBySourceURL` (:87) — PK-free lookup by `source_url`. On current schema UNIQUE-backed; **on legacy DBs without the UNIQUE constraint this is a full scan** (see §Snapshot).
- `ListSeries`/`ListSeriesSorted` (:102-136) — full `series` scan, sort key spliced into SQL from a fixed whitelist (title/provider/rating/status/author) — no injection, but no LIMIT (all 678 rows).
- `GetRatingDistribution` (:138-160) — `ROUND(CAST(rating AS numeric),1)` group-by over rated series; full scan of series (no index on rating).
- `UpdateSeriesStatus`/`UpdateSeriesRating` (:162-170) — single-row UPDATEs.
- `GetAllActiveSeries` (:172-191) — scan filtered `status IN ('active','binge')` (uses `idx_series_status`); feeds the scheduler and poll-now.
- `GetSeriesByID` (:193) — PK lookup.
- `DeleteSeries` (:205-212) — `DELETE FROM chapters WHERE series_id=?` then series (redundant with FK cascade; harmless).
- `GetDashboardStats` (:214-229) — three scalar subselects: total series, active series, unread chapters. The unread count is designed to hit partial index `idx_chapters_unread` (index-only scan) — comment at :216-218.
- `GetUnreadChapterCount` (:233-237) — `SELECT COUNT(*) FROM chapters WHERE is_read = FALSE` — single partial-index COUNT.
- `SearchSeries` (:239-260) — `LOWER(title) LIKE '%q%' OR LOWER(author) LIKE '%q%' LIMIT 20` — **full scan, leading-wildcard LIKE, no FTS**.

### 3.2 Chapters / time view / feed (store_chapters.go)

- `timeViewOrder` (:18-27): `received`→`c.created_at DESC`, `oldest`→`published_at ASC`, default `published_at DESC`; id tiebreak makes order total.
- `GetTimeView(page,pageSize,…)` (:29-66) — offset pagination: `JOIN series`, `WHERE s.status IN ('active','binge') [AND c.is_read = FALSE] ORDER BY <col> <dir>, c.id <dir> LIMIT ? OFFSET ?`. OFFSET path degrades linearly with depth; the `unread` filter can use `idx_chapters_unread` but the join+order usually re-sorts.
- `GetTimeViewCursor(after,afterID,limit,…)` (:80-150) — keyset: `(col < ? OR (col = ? AND id < ?))` expanded OR-form (row-value comparison avoided for old SQLite), `LIMIT ?` only. For `received` sort on SQLite the cursor column is wrapped `datetime(c.created_at)` with bound `datetime(?)` because SQLite `CURRENT_TIMESTAMP` defaults are zone-less strings while bound Go times carry offsets (:91-99). **Postgres compares timestamptz natively.** Fallback retry without `word_count` for pre-migration DBs (:120-135).
- `getRecentChapters` (:152-174) — per-series recent N, `ORDER BY published_at DESC LIMIT ?` (uses `idx_chapters_series_id` + feed index).
- `GetChapterWithProvider` (:176-195) — chapter JOIN series PK lookups incl. `preview_html`.
- `SavePreviewHTML` (:197) — single UPDATE.
- `MarkChapterRead` (:202-209) — `UPDATE chapters SET is_read = TRUE WHERE id = ? RETURNING url` (RETURNING works on SQLite ≥3.35 and PG).
- `InsertChapters` (:211-233) — **per-row loop** of `INSERT … ON CONFLICT DO NOTHING` + `RowsAffected`. A full threadmarks sync of a 500-chapter series = 500 sequential round trips (serialized on SQLite's single connection). Contrast the batched comic upsert below.
- `AddSeries` (:235-277) — insert with `ON CONFLICT (source_url) DO NOTHING RETURNING id` on PG (duplicate ⇒ no row ⇒ id 0 = "already tracked"), `ON CONFLICT DO NOTHING` + `LastInsertId` on SQLite; then seeds `series_sources` primary row (ON CONFLICT DO NOTHING) when id>0.
- `MarkAllSeriesRead(seriesID)` (:279-282) — `UPDATE chapters SET is_read=TRUE WHERE series_id=?`.
- `MarkAllChaptersRead()` (:284-287) — **global**: `UPDATE chapters SET is_read = TRUE WHERE is_read = FALSE` (the "mark everything read" button; no confirmation in handler reader_handlers.go:62-69).

### 3.3 Reader + progress (store_reader.go)

- `GetReaderChapters` (:10-56) — full chapter list for a series with `has_content` computed as `CASE WHEN OCTET_LENGTH(content_html) > 0 …` (never selects the blob body; `OCTET_LENGTH` needs SQLite ≥3.43). Fallback ladder for pre-`word_count`/`pre-mium` DBs (query fails → retry with fewer columns → scan-fail → `getReaderChaptersLegacy`). When `has_content`, `ContentHTML` is set to the literal string `"archived"` (:45-48, :78-80).
- `GetReaderChapterContent` (:86-106) — blob + `content_compressed` flag + series_id; gunzip when flagged (`decompressGzip`, store.go:33-47).
- `GetChapterForReader` (:123-161) — single-row: `content_html, content_compressed, word_count, premium, title, series_id`; decompress; `HasContent` flag. This is the hot reader path.
- `GetReadingProgress` (:163-176) / `SaveReadingProgress` (:178-185) — `reading_progress` upsert `ON CONFLICT (series_id) DO UPDATE`.
- `GetAdjacentChapterIDs` (:190-206) — one query with two correlated LIMIT-1 subselects on `(series_id, published_at)`.
- `GetReaderSettings`/`SaveReaderSettings` (:208-220) — `settings` row key `reader_settings`, raw JSON string.

### 3.4 Archive/content (store_archive.go)

- `UpdateSeriesArchive` (:12-15) — `UPDATE series SET archive = ?`.
- `GetArchivedSeries` (:17-36) — `archive = TRUE AND status IN ('active','binge')` (no index on archive — full scan; small table so fine).
- `GetChaptersForArchive` (:38-65) — all chapters incl. blob bodies, decompressed in Go. EPUB/OPDS path; memory-heavy for long series.
- `GetChapterArchivedContent` (:67-86) — single blob.
- `SaveChapterContent` (:88-95) — gzip in Go, then `UPDATE chapters SET content_html=?, content_compressed=TRUE`.
- `MarkChapterPremium` / `SetChapterWordCount` / `GetChapterWordCount` / `UpdateChapterTitle` (:99-124) — single-row UPDATEs.
- `GetChaptersNeedingContent` (:126-146) — chapters with empty content and not premium (archiver work list); `OCTET_LENGTH(content_html)=0` predicate — cannot use an index, scans the series' chapters.
- `SaveChapterImage`/`GetChapterImage` (:148-170) — `chapter_images` upsert/get by (chapter_id,url).
- `GetArchiveStats(archiveAll)` (:172-204) — per-series **three correlated subselects** (chapter count, archived count, `SUM(OCTET_LENGTH(content_html))`) over all qualifying series — O(series × chapters) aggregate scans; library page calls this every render.
- `DeleteSeriesArchive` (:206-224) / `DeleteChapterArchive` (:226-244) — transactions: delete `chapter_images`, null out `content_html`, reset flags, clear `preview_html`.
- `GetStorageInfo` (:246-298) — two whole-table aggregates (SUM OCTET_LENGTH on chapters; SUM+COUNT on chapter_images) plus a **per-series query with 5 correlated subselects** (two of which re-aggregate `chapter_images` via `IN (SELECT id FROM chapters …)`) with a `HAVING` that recomputes the same subselects, ordered by a recomputed aggregate — by far the most expensive statement in the codebase on real data.
- `TriggerReArchive` (:300-311) — nulls content for the series, returns chapter count.

### 3.5 Sources (store_sources.go)

- `AddSource` (:18-57): COUNT existing → auto-primary if first (demote others if becoming primary) → INSERT `ON CONFLICT DO NOTHING` → on real insert of a primary, mirror provider/URL into `series` denormalized columns → fetch-back by `(series_id, source_url)` (deliberately avoids `LastInsertId`, :41-46).
- `ListSources` (:61-74) — by series, `ORDER BY priority ASC, is_primary DESC, id ASC`; `ActiveSourcesForPoll` (:78-91) filters `disabled = FALSE` (polling order: primary first).
- `GetSourceByID`/`GetSourceByURL` (:94-137) — PK / unique-pair lookups.
- `UpdateSource` (:140-148) — priority+disabled or disabled-only.
- `DeleteSource` (:153-185) — refuses last source (`ErrLastSource`); if deleting primary, promotes healthiest remaining (`priority ASC, id ASC`, non-disabled).
- `PromoteSource` (:190-212) — transaction: demote all for series → promote target (`is_primary=TRUE, priority=0`) → mirror into `series` columns.
- `RecordSourceOK` (:216-223) / `RecordSourceFail` (:227-234) — health updates (error truncated to 500 chars).
- `AutoPromoteIfFailing` (:242-280) — if primary's `consecutive_fails >= threshold`, promote `ORDER BY consecutive_fails ASC, priority ASC, id ASC` alternate. Called from the worker pool after each job (worker/pool.go:404-408) with `AUTO_PROMOTE_THRESHOLD` (default 10).

### 3.6 Admin / provider configs / settings (store_admin.go)

- `GetProviderConfig` (:11-24) — by unique provider_name; includes `encrypted_password` (AES-GCM hex).
- `UpsertProviderConfig` (:26-38) — upsert; `login_tested` reset to FALSE only when the encrypted password changed (`CASE WHEN provider_configs.encrypted_password <> excluded.encrypted_password …`).
- `SetLoginTested` (:40-43).
- `ExportBackup` (:45-111) — `ListSeries` then **one chapters query per series** (N+1; 601 queries on the snapshot data) + one provider_configs pass (cookie_data only; passwords not exported).
- `ImportBackup` (:113-179) — per series: `GetSeriesBySourceURL` (skip+update rating/status if exists) or `AddSeries` + per-chapter INSERT loop; then upsert provider cookie data (no passwords).
- `GetSetting`/`SetSetting` (:181-193) — `settings` upsert.

### 3.7 Comics (comic_store.go)

- `AddComicSeries` (:43-79) — PG `RETURNING id` + duplicate-lookup-by-source_url fallback; SQLite `LastInsertId`.
- `GetComicSeriesBySourceURL`/`ByID`/`ListComicSeries` (:81-127) — straightforward scans/PK lookups (list ordered by title, no pagination).
- `GetComicChapterCounts` (:129-135) and `GetComicChapterCountsBatch` (:149-191) — batched GROUP BY in 500-id chunks (SQLite 999-parameter guard).
- `UpsertComicChapters` (:199-247) — multi-VALUES INSERT in 100-row chunks, `ON CONFLICT (source_id) DO UPDATE SET title/chapter_num/volume_num/source_url/pages/published_at` — **never touches user state (is_read/downloaded)**; inserted-count derived by COUNT before/after.
- `GetComicChapters` (:249-269) — by series `ORDER BY chapter_num ASC, id ASC` — **string sort of chapter_num** ("10" < "2").
- `MarkComicChapterRead`/`MarkComicChapterDownloaded` (:286-294) — single UPDATEs.
- `SaveComicPage`/`SaveComicPageWithDims` (:300-337) — upsert `ON CONFLICT (chapter_id, page_index)`; dims preserved via `CASE WHEN EXCLUDED.width > 0 …`; bytes go to blob store when wired, else inline `comic_pages.data`.
- `BackfillComicPageDims` (:343-352) — guarded `WHERE … AND width = 0 AND height = 0`.
- `GetComicPageData`/`GetComicPageReader` (:354-413) — blob store first, fall back to DB BLOB on `fs.ErrNotExist`; content type from metadata row or sniff.
- `GetComicPageMeta`/`comicPageContentType` (:418-429) — metadata row per serve (extra query per page image).
- `ComicPageBlobStored` (:433-439) — blob `Size` check (download resume).
- `GetComicChapterPages` (:456-475) — pages ordered by index.
- `GetComicReadingProgress`/`SaveComicReadingProgress` (:477-499) — `comic_reading_progress` upsert (chapter + page index).
- `UpdateComicSeriesRating`/`Status`, `DeleteComicSeries`, `MarkComicAllRead` (:501-519) — simple UPDATE/DELETE (cascades handle chapters/pages/progress).
- `GetAdjacentComicChapterIDs` (:521-531) — **`CAST(chapter_num AS REAL)` with OR-conditions** — uncastable expression, per-request scan of the series' chapters, two separate queries, errors ignored.
- `RefreshComicChapters` (:533-548) — provider ChapterList + `UpsertComicChapters`.

### 3.8 v1 fat aggregate (store_aggregates.go)

- `GetTextSeriesPage` (:39-62): 3 batched queries — series row; `getTextSeriesChapterRows` (every chapter: id/title/published/is_read/`has_content` via OCTET_LENGTH/word_count/premium/url, ordered reader-ASC; fallback for missing columns); `ListSources`. Comment at :11-14: "never one query per chapter". No HTML blobs transferred.
- `GetComicSeriesPage` (:112-129): series + `GetComicChapterCounts` + `GetComicChapters`.
- `GetChapterWordCounts` (:135-167): batched `IN (...)` resolution for the legacy offset feed path.

### 3.9 Tokens (api/store.go)

- `IssueToken` (:87-126): 32 random bytes hex with `wfp_` prefix, bcrypt(DefaultCost=10) hash, `expires = now + 10 years` (`TokenLifetime`, :33); INSERT with PG `RETURNING id` / SQLite `LastInsertId`.
- `LookupToken` (:136-205): the **verification cost problem**. Rejects non-`wfp_` prefixes; checks a mutex-guarded in-memory cache keyed by `sha256(plaintext)` (TTL 5 min, `tokenCacheTTL` :63; entries hold the verified token + last `markUsed` time, throttled to 1/min `markUsedInterval` :67). On miss: **`SELECT … FROM api_tokens WHERE revoked_at IS NULL` — every non-revoked token row is materialized** (rows fully drained before bcrypt to avoid holding the single SQLite connection, :171-189), then `bcrypt.CompareHashAndPassword` against each candidate until one matches; on hit, populate cache + `UPDATE api_tokens SET last_used_at=?`. bcrypt at ~50-100 ms per compare ⇒ verification is O(N_tokens) bcrypt evaluations. `idx_api_tokens_hash` is unusable for lookup because the stored value is bcrypt (salted, non-deterministic) — the index is dead weight except for uniqueness.
- `ListTokensForUser` (:215-233), `RevokeToken` (:237-258, evicts cache entries for the revoked id immediately).

---

## 4. Auth and sessions

- **Setup / first run**: `GET /setup` renders only when `auth.HasUsers(db)` (`SELECT COUNT(*) FROM users`) is false; `POST /setup` creates user with bcrypt `DefaultCost` (internal/auth/auth.go:10-17), then logs in (main.go:810-853). `authMiddleware` redirects any protected page to `/setup` while no users exist (main.go:738-753). Single admin; there is no role model — every privilege check in the app is either "has a session" or "has a valid token".
- **Password hashing**: bcrypt, `golang.org/x/crypto/bcrypt` DefaultCost (10) — auth.go:11, verify at auth.go:26. Login errors are generic "invalid credentials" (auth.go:23-28).
- **Login rate limit**: in-memory per-IP counter — 5 fails ⇒ 15-minute ban, maps cleaned every 5 min (main.go:622-688). IP from `X-Forwarded-For` if present (main.go:649-654) — spoofable.
- **Sessions**: `alexedwards/scs/v2`. Store: `postgresstore.New(db.SQL())` or `sqlite3store.New(db.SQL())` — same database file as app data (main.go:82-87). Lifetime **30 days** (main.go:88). Cookie: scs default name `session` (not overridden — inferred from library default), `HttpOnly`, `SameSite=Lax`, `Secure` unless `COOKIE_SECURE=false` (main.go:89-91). Session payload keys: `userID` (int64), `username` (main.go:804-805, 848-849). Snapshot shows the legacy scs sqlite3store `expiry` format: remaining seconds as a float string ("2461172.48…", §Snapshot). Store-level expired-session cleanup is handled by the scs store packages (inferred; not visible in this repo).
- **CSRF**: `justinas/nosurf` wrapping the whole mux; base cookie `/`, MaxAge 1 year, HttpOnly, SameSite Lax, Secure per env (main.go:343-350). Token surfaced to templates as `CSRFToken` (templates.go:106-116). Exemptions: `/api/v1/*` (bearer), GET/HEAD/OPTIONS (main.go:351-356). Note: the legacy `/api/*` JSON POST endpoints are NOT exempt, so browser calls to them carry the CSRF token.
- **Bearer tokens**: `wfp_` + 32 hex-random bytes (api/store.go:266-272). bcrypt-hashed at rest (`token_hash`), plaintext returned exactly once. Lifetime 10 years by default; explicit revocation via `revoked_at` (permanent). Verification cache: sha256-keyed map, 5-min TTL, last_used write throttled to 1/min, eviction on revoke (api/store.go:54-77, 143-161, 249-256). Cost analysis in §3.9.
- **Session fallback on v1**: when no Authorization header, the authenticator calls `sm.Get(ctx,"userID")` wrapped in `recover()` because v1 is mounted outside `LoadAndSave` (api/auth.go:59-74, 183-196) — panic-driven control flow.
- **OPDS auth**: Basic or bearer (§2.4).
- **Provider credentials**: AES-256-GCM vault (internal/crypto/vault.go). 32-byte key loaded-or-generated at `SECRET_KEY_PATH` (0600, dir 0700); `Encrypt` = random 12-byte nonce ‖ seal, hex-encoded (vault.go:35-45); `Decrypt` splits nonce and opens. Empty plaintext encrypts to empty string. **Key loss = provider passwords unrecoverable** (MIGRATION.md:71 — "secret.key is the one file you must not lose").

---

## 5. The user-state model — what "saving" means today

The app is single-user; every state below is global (no per-user rows anywhere except `users`/`api_tokens`).

### 5.1 Tracked series (adding)
- `POST /series/add` (series_handlers.go:194-278): form `url` → registry `ByURL` match → `FetchSeriesMetadata` (synchronous upstream fetch, so the POST blocks on scraping) → rating forced `-1` (unrated), status `active` → `AddSeries` (INSERT series + seed primary source). Duplicate ⇒ HTTP 409 "already tracked".
- **Initial chapter discovery is asynchronous** (:241-271): a goroutine runs `FullSync` (threadmarks page; complete list) falling back to `PollUpdates` (RSS recent-only), then `InsertChapters`. The POST returns `{"success":true,"title":…,"chapters":0}` immediately — the user sees a series with zero chapters until the background sync lands; no job status endpoint exists for this flow.
- UI round trip: plain form POST returning JSON (`writeJSON`), page JS handles it; the dashboard itself is a full-page render.

### 5.2 Read / unread
- **Definition**: a chapter is read iff `chapters.is_read = TRUE`. There is no read timestamp, no per-user dimension, no read position other than `reading_progress` (below). Unread-count = `COUNT(*) FROM chapters WHERE is_read = FALSE` over ALL chapters of ALL non-deleted series, regardless of series status (store_series.go:233-237) — archived-flag series still count (only status filters, and only in the feed/dashboard views).
- Mutations: `POST /api/chapters/{id}/read` (single chapter; web + v1), `POST /api/series/{id}/read-all` (per series), `POST /api/read-all` (**globally marks everything read**), comic equivalents `POST /api/comics/chapter/{id}/read` and `/api/comics/series/{id}/read-all`. v1: `POST /api/v1/chapters/{id}/read`.
- UI round trip: htmx POSTs; status/read-all/delete respond `HX-Redirect: /` (full client-side navigation), read/rating return 200 with no body (swap: none).
- "Mark all read" in the UI has no confirm step (reader_handlers.go:62-69).

### 5.3 Scroll / reading progress
- Text: `reading_progress` — exactly **one row per series** (`series_id` PK): last chapter id + fractional `scroll_position` (REAL). `POST /api/reader/progress` (form-encoded series_id/chapter_id/scroll_position — reader_handlers.go:269-291) upserts it; `GET /api/reader/{id}/chapters` returns `progress_chapter_id` + `scroll_position` for resume (reader_handlers.go:97-143). No per-chapter history; moving backwards overwrites.
- Comics: `comic_reading_progress` — one row per series: chapter_id + `page_index`. `POST /api/comics/progress` (JSON).

### 5.4 Archive flag (series.archive boolean)
- Semantics: a **user bookmark** meaning "keep offline copy / show in library page". `POST /api/series/{id}/archive` with form `archive=true|false` (archive_handlers.go:14-28) sets it. It does **not** itself trigger fetching; it *scopes* the background archiver: when `settings.archive_all != 'true'`, the archiver processes only `archive = TRUE AND status IN ('active','binge')` series (worker/archiver.go:70-76, 118-125); when `archive_all` is true, it processes all active series and the OPDS catalog switches to include everything (opds/catalog.go:47-59).
- What gets stored: per chapter — gzip-sanitized `content_html` (+ `content_compressed`), `word_count`, possibly `premium=true` and richer `title`; inline images in `chapter_images` (up to 10 MB each). Archiver rate-limits itself to ~10 s + jitter per upstream request (archiver.go:92-107) and single-flights cycles (archiver.go:109-116).
- Deleting: `POST /api/series/{id}/archive/delete` (nulls blobs; transaction, store_archive.go:206-224), per-chapter `DELETE /api/reader/chapter/{id}/archive`, `POST /api/series/{id}/archive/re-archive` (nulls content to force re-fetch). Storage stats: `GET /api/archive/storage`.
- Separately, v1 `POST /api/v1/library/{id}/archive` starts an **on-demand bulk fetch job** (in-memory tracker) with `GET /api/v1/library/{id}/archive/status` — same word "archive", different mechanism.

### 5.5 Ratings
- `series.rating REAL` −1..10 (−1 = unrated; CHECK enforced). `POST /api/series/{id}/rating` (form `rating`, validated −1..10, series_handlers.go:306-328). Comics: `comic_series.rating` −1 default; `POST /api/comics/series/{id}/rating` JSON.
- Dashboard renders a rating histogram via `GetRatingDistribution` and hue-mapped badges (templates.go:33-51).
- Ratings are ordering-significant: dashboard series order is `rating ASC` (unrated −1 first).

### 5.6 Per-series sources
- Model: `series_sources` (§1.2); exactly one `is_primary`; alternates polled in priority order with failover (worker/pool.go:317-409); auto-promotion after `AUTO_PROMOTE_THRESHOLD` consecutive primary failures (default 10).
- Primary is **denormalized** into `series.provider_name`/`source_url` on add/promote (store_sources.go:51-54, 207-210) — OPDS and legacy queries still read the series columns.
- UI: `/admin/series/{id}/sources` page + htmx form POSTs (add/promote/toggle/delete; sources_handlers.go). API: v1 `/api/v1/library/{id}/sources*` (§2.2).
- Comic series have **no** multi-source support (single `provider_name`+`source_id`).

### 5.7 Provider config
- `provider_configs`: per-provider `cookie_data` (raw cookie header string, plaintext in DB), `username`, `encrypted_password` (vault), `login_tested`, `last_polled`. UI `/admin/providers`; save optionally performs a live login (admin_handlers.go:94-101). `GET /api/providers/password` **returns the decrypted password** to the browser (admin_handlers.go:158-188).
- Startup: credentials loaded and logins/cookies applied before serving (main.go:690-736); `LoginRefresher` providers get a callback that re-reads + decrypts on demand (main.go:700-717).

### 5.8 Settings/preferences
- `settings` KV: known keys — `archive_all` ("true"/"false"), `reader_settings` (arbitrary JSON from the reader UI), `poll_interval:<provider>` (duration string; empty = fall through). Precedence: setting → provider Meta default → global `POLL_INTERVAL` (main.go:920-938). No per-user settings exist.

---

## 6. Import / export / interchange

### 6.1 OPML
- Import (`POST /series/import`, import_export_handlers.go:20-91): ≤10 MB upload; parse OPML 2.0 outline tree (nested outlines become category labels — opml.go:49-71, though category is ignored downstream). Feed URL normalization `resolveThreadURL` (:102-117): strip `/threadmarks.rss` and `/unread.rss` suffixes; RoyalRoad `/syndication/<id>` → `https://www.royalroad.com/fiction/<id>`. Provider matched by URL pattern against registered providers. Existing `source_url` ⇒ skip. New series inserted with unrated/active then immediately submitted to the poll pool. Redirects 303 to `/`.
- Export (`GET /series/export`, opml.go:87-122): every series becomes an outline `text=title, type=rss, xmlUrl=<feed URL>, htmlUrl=source_url`. Feed URL synthesized: XenForo providers get `<source>/threadmarks.rss`; RoyalRoad gets `https://www.royalroad.com/syndication/<fictionID>`.
- OPML → columns: `text`→`series.title`, `xmlUrl`(normalized)→`series.source_url` (+ `series_sources.source_url`), matched provider→`provider_name`; **author, rating, status, chapters are not imported** (discovered by first poll).

### 6.2 Admin JSON backup
- `GET /series/backup` → `models.Backup` `{version:1, exported_at, series:[{title,author,source_url,provider_name,rating,status,summary,image_url,archive,chapters:[{title,url,published_at,is_read}]}], providers:{name:cookie_data}}` (models/models.go:89-114; store_admin.go:45-111). **Not included**: content_html/preview_html/images, reading_progress, word counts, premium flags, api_tokens, users, settings, comic domain entirely.
- `POST /series/backup` imports: existing series get rating+status updated; new series inserted with chapters (`is_read` preserved; `published_at` RFC3339-or-string); provider cookie data upserted (no passwords).
- Both legacy `/api/*` (session+CSRF); no v1 equivalents.

### 6.3 "Sync" and push-cache endpoints
- `POST /api/series/{id}/sync` (sync_handlers.go:39-78): synchronous single-series poll (`PollUpdates` + `InsertChapters`), returns `{success, inserted, total}`.
- `POST /api/poll` + `GET /api/poll/progress`: queue-all + poll-cycle progress (`{active,total,done}`); v1 mirror `POST /api/v1/poll/now`, `GET /api/v1/poll/status`.
- **Push-cache**: `POST /api/v1/chapters/{id}/cache` (server.go:882-917) — the mobile client fetches chapter HTML itself (residential IP, bypassing Cloudflare/FlareSolverr) and pushes `{html, word_count?}`; server gzips it into `chapters.content_html`. Paired with `GET /api/v1/chapters/{id}/content` returning `{url, provider}` for uncached chapters so the phone knows where to fetch. This is the bidirectional caching scheme (comment server.go:874-880). Called only by the iOS client.

### 6.4 OPDS
Covered in §2.4. Auth = Basic or bearer. Feed is a single-level acquisition feed (no navigation feed hierarchy). EPUBs are generated per request (buffered in memory; `Content-Length` set). Comic CBZs stream. `archive_all` setting decides whether the catalog lists all active series or only archive-flagged ones.

### 6.5 Update / Watchtower integration
- `update.go`: `UpdateChecker` polls `https://api.github.com/repos/linuxnoodle/webfictionpoller/commits/master` (10 s timeout, refreshed hourly on `/api/version` access). `POST /api/version/update` (`SelfUpdate`) runs `docker compose pull` then schedules a helper container (`docker run --rm -d --name wfp-updater … docker compose up -d --force-recreate`) using the mounted docker.sock + `COMPOSE_PROJECT_DIR` (update.go:164-246). External Watchtower does the unattended variant (README:232-237; MIGRATION.md:14 stops Watchtower during manual ops). README documents `WATCHTOWER_URL`/`WATCHTOWER_TOKEN` env vars but no Go code reads them (dead doc).

---

## 7. Ops

### 7.1 Environment variables (verified call sites)

| Var | Default | Used at |
|---|---|---|
| `DB_PATH` | `data.db` | main.go:50 |
| `DATABASE_URL` | — (overrides DB_PATH; `postgres://`/`postgresql://`/libpq DSN ⇒ PG) | main.go:65-67, db/db.go:81-96 |
| `ADDR` | `:8080` | main.go:51 |
| `POLL_INTERVAL` | `15m` | main.go:52 |
| `COMIC_POLL_INTERVAL` | `1h` | main.go:372 |
| `ARCHIVE_INTERVAL` | `1h` | main.go:381 |
| `ARCHIVE_ALL` | `false` (archiver default; runtime override in `settings`) | main.go:140 |
| `LOG_DIR` | `data/logs` | main.go:53 |
| `SECRET_KEY_PATH` | `data/secret.key` | main.go:76 |
| `COOKIE_SECURE` | `true` unless literal `false` | main.go:91,348 |
| `PROVIDERS_DIR` | `data/providers` (TOML providers) | main.go:96 |
| `AUTO_PROMOTE_THRESHOLD` | `10` (0 disables) | main.go:174 |
| `STORAGE_BACKEND` | `fs` (`minio`) | blob/config.go:67 |
| `STORAGE_FS_ROOT` | `data/blobs` | blob/config.go:68 |
| `MINIO_ENDPOINT/ACCESS_KEY/SECRET_KEY/BUCKET/USE_TLS/REGION` | — / `webfictionpoller` / false | blob/config.go:69-74 |
| `FLARESOLVERR_URL` | — (FanFiction.net, XenForo, noveldex) | providers/fanfictionnet.go:26, xenforo.go:819, provider/text/noveldex/fetch.go:124 |
| `COMPOSE_PROJECT_DIR` | — (self-update) | update.go:172 |
| `WFP_TEST_PG` | — (test harness only) | POSTGRES_AUDIT.md:180-202 |
| `WATCHTOWER_URL`, `WATCHTOWER_TOKEN` | documented in README only — **not read by any Go code** | README:96-97 |

### 7.2 Logging
`internal/logging`: multi-writer (stdout + `LOG_DIR/app.log`), `[INFO]`/`[ERROR]` prefixes, `log.Ldate|log.Ltime`, global `log` redirected too (logger.go:20-40). Rotation: `RotateIfNeeded` at 10 MB → rename with timestamp suffix (logger.go:88-121), invoked each scheduler wake (main.go:955). `/admin/logs` reads the whole file into memory, tails N lines (default 500), returns reversed (logger.go:66-86). Format is plain text — no structured logging, no levels beyond info/error, no request IDs. chi `middleware.Logger` adds per-request access lines (respects full chain incl. Server-Timing).

### 7.3 Metrics / health
- Metrics: per-provider in-memory atomics (worker/pool.go:38-53) surfaced at `GET /api/v1/metrics/providers` and the plugins page (last poll/error, counts). Poll progress `{active,total,done}`. Archiver status. `Server-Timing: app;dur` on every response (httpx/timing.go). No Prometheus/OpenMetrics, no `/healthz` endpoint anywhere — the compose health mechanism only covers postgres (`pg_isready`), not the app.
- Version/takeover: `/api/v1/meta` (`no-store`) + pages embedding `buildVersion` (templates.go:64-71) so clients reload on deploy.

### 7.4 Docker image
Dockerfile: 3 stages — node:alpine Tailwind build of `app.css` from templates; golang:alpine with gcc/musl (CGO required by go-sqlite3), **`go test ./...` runs inside the image build**; alpine:3.19 runtime + `ca-certificates tzdata docker-cli docker-cli-compose` (docker CLI present for the self-update flow). Ships both `/app/webfiction_poller` and `/app/wfp-migrate`. EXPOSE 8080. No non-root USER (runs as root), no HEALTHCHECK. Compose (docker-compose.yml): app + postgres:16-alpine (db wfp/wfp) + flaresolverr; volumes: `./data:/data`, blob root on a host mount, docker.sock mounted **into the app**, compose file mounted read-only at `COMPOSE_PROJECT_DIR`; `restart: unless-stopped`.

### 7.5 CI
`.github/workflows/build.yml`: on push to master — `go test ./...` on Go 1.22, then buildx build+push to `ghcr.io/<repo>` tagged `sha-<sha>` + `latest`, `VERSION_COMMIT=<sha>` baked via ldflags. No lint, no race detector, no SBOM, no PG integration job (that's opt-in local via `WFP_TEST_PG`).

### 7.6 Background workers (main.go:363-386)
- Text scheduler: wake ticker 1 min (`wakeIntervalFor` returns 60 s unconditionally, main.go:893-899 — the `global < floor` branch is dead), per-provider interval resolution (setting > Meta default > global), buckets series by provider, submits `worker.Job{Series, Sources}`; boot poll forced. Worker pool: 4 goroutines, queue 1000 (drop on full), per-provider token-bucket rate limit + concurrency semaphore from plugin Meta.Rate, 90 s per-poll timeout single-source / 5 min multi-source, per-source failover + health recording + auto-promote (pool.go).
- Comic scheduler: every `COMIC_POLL_INTERVAL`, `RefreshComicChapters` for every comic series (sequential, in-process).
- Archiver: every `ARCHIVE_INTERVAL`, single-flight cycle; ~10 s+jitter per upstream request; chooses series by `archive_all`/archive flag; fetches chapters needing content, downloads images, sanitizes+gzips HTML, marks premium, updates word counts/titles.
- Login-ban cleanup goroutine (5 min tick, main.go:633-647).

---

## 8. Cache policy (complete)

| Surface | Policy | Where |
|---|---|---|
| Static assets `/static/app.css` etc. | `public, max-age=31536000, immutable` + strong sha256[:16] ETag + 304 + pre-encoded br(5)/gzip + `Vary: Accept-Encoding`; URLs carry `?v=<commit>` | main.go:471-498; templates.go:74-77 |
| `/sw.js`, `/manifest.webmanifest` | `no-cache` | main.go:231-241 |
| Favicons | `public, max-age=86400`, ETag `"name"` | favicon.go:132-141 |
| Any `text/html` from the web group without explicit Cache-Control | `no-cache, must-revalidate` (stamped by response-wrapper only when missing; JSON/binary untouched) | main.go:573-620 |
| v1 JSON via `WriteJSONCached` | `private, no-cache` + **weak** ETag `W/"<sha256[:16]>"` + 304 on If-None-Match | httpx/httpx.go:37-57; used on nearly all v1 GETs |
| `/api/v1/meta` | `no-store` | server.go:214 |
| Comic page images `/comics/page/{ch}/{idx}` | `public, max-age=31536000, immutable`, strong ETag `"cp-{ch}-{idx}"`, 304 fast-path before blob/upstream work | comic_handlers.go:374-399, 401-449 |
| OPDS cover | `public, max-age=604800`, strong ETag sha256(**source URL**) (deliberate: avoids upstream fetch on revalidation) | opds/catalog.go:150-160 |
| OPDS chapter images | `public, max-age=604800`, strong ETag sha256(bytes) | opds/catalog.go:243-250 |
| Compression | br level 5 / gzip level 4, `Accept-Encoding` q-value negotiation, bodies < 1024 B pass through identity, only text/html, text/css, text/javascript, application/javascript, application/json, +json, +xml; 204/304/1xx/Range never compressed; `Vary: Accept-Encoding` always set on compressible types | httpx/compress.go |
| Server-Timing | `app;dur=<ms>` once per response | httpx/timing.go |
| Security headers (web group only) | CSP (`default-src 'self'` + inline/eval + cloudflare insights + mangadex connect), `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, `Referrer-Policy: strict-origin-when-cross-origin`, HSTS (1 year, inclSubDomains) when TLS/XFP detected | main.go:439-457 |

---

## 9. Defects and tech debt (ranked by impact)

1. **Token verification is O(N) bcrypt per cache-miss** (api/store.go:163-205). All non-revoked tokens are loaded and bcrypt-compared in order. With bcrypt cost 10 (~50-100 ms), N tokens ⇒ up to N×~75 ms per unique-client 5-minute window; also drains all rows to avoid deadlocking SQLite's single connection. The rewrite needs a deterministic lookup column (e.g. sha256 prefix) or similar; `idx_api_tokens_hash` cannot serve lookups (bcrypt is salted). This is exactly the "token-verification cost problem" the owner referenced.
2. **Dashboard cost**: `GetSeriesView`'s window-function full scan of `chapters` (store_series.go:50-59) runs on every `/` render, plus `GetTimeView` OFFSET 0..50, `GetRatingDistribution` (no rating index), `GetDashboardStats`, `ListSeriesSorted`. ~6 queries per page view with no caching at the app layer (only HTTP no-cache on HTML).
3. **Storage/archives aggregates are quadratic-ish**: `GetStorageInfo` per-series 5 correlated subselects + HAVING/ORDER BY recomputation (store_archive.go:271-283); `GetArchiveStats` 3 subselects/series (store_archive.go:177-185). Called on `/admin/library` render and every OPDS root request (setting check only, but library page renders full stats).
4. **`cmd/migrate` drops data**: `settings`, `series_sources` (alternates + health), `chapters.word_count`, `chapters.premium` not in copy list (main.go:59-76). A Postgres migration via this tool is *not* lossless today.
5. **Schema drift on legacy SQLite DBs**: `series.source_url` UNIQUE only exists for DBs created from the bootstrap string; there is no migration adding it (migrations are additive-only; verified absent in the §Snapshot DB). Same for any other constraint. `AddSeries`'s `ON CONFLICT DO NOTHING` dedup silently stops deduping on such DBs.
6. **`GET /api/providers/password` returns decrypted provider passwords** to any session (admin_handlers.go:158-188). Combined with plaintext `cookie_data` at rest, provider credentials have weak protection beyond the vault.
7. **Global "mark all read" with no scoping/confirmation** (`POST /api/read-all`, reader_handlers.go:62-69) — one click permanently flips every chapter; there is no read-timestamp to reconstruct state, so it is also un-recoverable.
8. **No read state per user / no unread-by-series counters**: unread is one global number; per-series unread must be derived client-side from `/library/{id}/page`. The Rust rewrite should treat this as a data-model gap (add `read_at`, per-user state if multi-user ever planned).
9. **`InsertChapters` per-row loop** (store_chapters.go:211-233) — slow full-syncs; contrast batched `UpsertComicChapters`.
10. **`GetAdjacentComicChapterIDs`** CAST + OR predicates — per-request scans and wrong ordering for numeric-string chapter numbers ("10" sorts before "2"); also adjacent-prev/next can disagree with the `chapter_num ASC, id ASC` listing order (comic_store.go:249-269 vs 521-531).
11. **Panic-driven session fallback** in v1 auth (api/auth.go:183-196).
12. **XFF-spoofable login ban** (main.go:649-654); in-memory bans reset on restart.
13. **`ComicServePage` uses bare `http.Get`** (default client: no timeout, no SSRF guard) for upstream image fetch (comic_handlers.go:507) while every other fetch path uses the tuned/safefetch clients.
14. **`GetComicChapterPagesAPI` writes placeholder rows** (`SaveComicPage` with nil data per page) on every uncached manifest request (comic_handlers.go:353-355) — DB write churn on reads.
15. **Failed migrations only warn** and startup continues (db.go:260-267) — partial-schema boots are possible.
16. **`GET /series/backup` N+1** (store_admin.go:57-82); export of a 700-series library = ~700 queries.
17. **SQLite `SetMaxOpenConns(1)`** (database/db.go:238) serializes every query including scs session reads/writes on the same handle; concurrent UI + scheduler work contends.
18. **Legacy-session expiry format**: scs sqlite3store `expiry` is a float-string of remaining seconds (snapshot evidence); PG store uses TIMESTAMPTZ — the sessions table is dialect-shape-divergent (documented pgschema.sql:152-158).
19. **Dead/misleading bits**: `wakeIntervalFor` floor branch (main.go:893-899); README's `WATCHTOWER_URL`/`WATCHTOWER_TOKEN` unused; `Backup.Providers` only carries cookie_data; `ArchiveStat.Complete` miscounts when premium chapters are excluded; v1 `archiveSeriesStatus` returns synthetic `running` state when idle (server.go:1357-1360).
20. **OPDS `<updated>` uses `series.created_at`** (catalog.go:72) — readers can't detect new chapters from the feed.
21. **`has_content` via `OCTET_LENGTH`** requires SQLite ≥3.43 (store_reader.go:15); old bundled SQLite would fail (falls into the retry ladder silently).

---

## 10. Migration invariants (lossless carry-over checklist)

A new system must carry, per table, from a production Postgres deployment (and from legacy SQLite where noted):

1. `users` — id, username, bcrypt `password_hash` (verify: bcrypt compare at log-in; cost 10).
2. `series` — all columns incl. `rating` (−1 sentinel preserved), `status` enum, `summary`, `image_url`, `archive`, `created_at`. Preserve ids (OPDS uuids `urn:uuid:series-{id}` and blob paths derive from them). **Legacy-DB caveat**: `source_url` may lack UNIQUE; de-dupe before imposing it.
3. `chapters` — all columns incl. `content_html` (opaque bytes: gzip when `content_compressed`; SQLite stores bytes in a TEXT column, PG in BYTEA — treat as bytes, not text), `preview_html` (sanitized HTML), `word_count`, `premium`, `is_read`, exact `published_at` instants, `created_at` (SQLite text "YYYY-MM-DD HH:MM:SS" UTC — tz-less; convert deterministically). `UNIQUE(series_id,url)` preserved.
4. `series_sources` — **all** rows incl. alternates, `priority`, `is_primary` (exactly one per series), `last_ok/last_fail/last_error/consecutive_fails/disabled`; re-verifiable via `RecordSourceOK/Fail` on next poll. (cmd/migrate loses these; a lossless migration must copy them.)
5. `provider_configs` — `cookie_data` (verbatim string), `username`, `encrypted_password` (AES-256-GCM hex; re-verification possible only with the original `secret.key` — decrypt/re-encrypt or keep the format; key file is 32 random bytes, nonce prefixed hex). `login_tested`, `last_polled`.
6. `settings` — every key (archive_all, reader_settings JSON, poll_interval:* overrides).
7. `reading_progress` — series_id→chapter_id + scroll_position floats.
8. `api_tokens` — token_hash (bcrypt; **cannot be re-derived, must be copied verbatim**), label, device_id, created/last_used/expires/revoked. Re-verification after migration = bcrypt compare against copied hashes (plaintexts are unknowable).
9. `chapter_images` — (chapter_id, url) keyed blobs + content_type (these are inline-image cache, reconstructible by re-fetching but lossy/expensive).
10. Comic domain: `comic_series`, `comic_chapters` (incl. is_read, downloaded, source_id uniqueness), `comic_pages` (page_index, image_url, dims; bytes may live in `comic_pages.data` OR the blob store under `comic-page/{chapterID}/page-%06d`), `comic_reading_progress`.
11. Blob store layout: `{root}/{kind}/{id}/{name}` with kinds `chapter-image`, `comic-page`, `bundle` (blob/store.go:25-32); MinIO bucket objects share the key layout. A lossless migration must move these bytes with the same ids.
12. `secret.key` — without it, `encrypted_password` is unrecoverable; migration must either ship the key file or decrypt+re-encrypt during the move.
13. Excluded by design: `sessions` (ephemeral; users re-login), `_migrations`/`schema_migrations` ledgers (target has its own).
14. Id continuity: preserve all ids; if assigning new ones, update blob paths, OPDS urns, and `reading_progress.chapter_id` accordingly. `cmd/migrate`'s `syncSequences` pattern (setval past max id) applies to any new store.

## Snapshot statistics (data/data.db — read-only copy inspected in /tmp)

The snapshot is a **very old deployment** (schema predates `add_preview_html`'s successors: no summary/image_url/archive/content_html/settings/reading_progress/api_tokens/comic tables/series_sources; `provider_configs` lacks username/encrypted_password/login_tested). DDL captured above in §Snapshot section of the inspection: `series.rating INTEGER DEFAULT 0 CHECK(rating>=0 AND rating<=10)` (old 0..10 scheme), and **no UNIQUE on `series.source_url`** (no sqlite_autoindex on series at all) — confirming defect #5.

- Row counts: users 1; series 601; chapters 5,830; provider_configs 0; sessions 1.
- Provider distribution: spacebattles 552 (91.8%), sufficientvelocity 32, royalroad 17.
- All series: status='active', rating=0 (would become −1 "unrated" via the `unrated_rating` migration).
- Read state: 13 of 5,830 chapters `is_read=1` (a contiguous block of one series — reverse-ordered reading).
- Chapters/series: min 1, max 218, mean ~9.7.
- published_at: no NULLs; range 2014-09-26 → 2026-05-10 (all with `+00:00` offsets stored as text).
- created_at: everything created 2026-05-10 16:30–23:36 UTC — a single bulk import day (OPML-style import followed by polling).
- **Anomaly**: `sqlite_sequence.chapters = 80,315` vs 5,830 live rows — ~74k chapters were once inserted and later deleted (id churn); any migration must not assume id density.
- `preview_html`: present (post-first-migration) but essentially empty (5,437 bytes total).
- Session row: token 43 chars; `data` blob 160 B; `expiry` = `'2461172.4816895719'` — the legacy scs sqlite3store float-seconds format (~28.5 days remaining, consistent with the 30-day lifetime).
- Chapter URL hosts match series provider (royalroad 368, spacebattles 5,158, sufficientvelocity 304).
- File sizes: main db 2.55 MB, WAL 4.12 MB (uncheckpointed), shm 32 KB. The stated production shape (~678 series / ~32k chapters) is much larger than this snapshot; all cost analysis above should be scaled accordingly.
