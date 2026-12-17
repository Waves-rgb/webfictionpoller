# webfictionpoller — Rust rewrite design

**Status:** living document, started 2026-12-12. This is the binding reference for everyone
working on the rewrite. When code and this document disagree, fix whichever is wrong and update
the other in the same change.

**Evidence base:** `docs/breakdown/01–08` (verified live 2026-12-11/12). Read the relevant report
before working on an area; every claim there is tagged verified-live vs inferred.

## 1. Why a rewrite

The owner's complaints, and the verified causes behind them:

| Complaint | Root causes found |
|---|---|
| Fetching is slow and unreliable | No engine ever sends `If-None-Match`/`If-Modified-Since`; last-poll time is memory-only so each restart force-polls ~600 series at once (log: 5 m 15 s, SpaceBattles 429 `Retry-After: 2m`); a 429 sleeps a worker while holding one of 4 slots; NovelDex, Dreamy and TOML providers are never polled; FanFiction.net pays a 30–60 s FlareSolverr solve per request and discards the result; chapter identity breaks on source switch |
| Saving and the viewer are terrible | Add-series always reports "0 chapters" with no progress; archive button never changes; most actions reload the page; "mark read" posts to `/api/chapters/undefined/read` on feed pages ≥ 2; comic progress is saved but never restored; the v1 API stores unsanitised HTML; the archiver crawls at ~6 chapters/min |
| The site looks terrible | Three coexisting surface schemes, inline JS in templates forcing `unsafe-inline` + `unsafe-eval`, no feedback system, no visual identity |

Goals, in priority order:

1. **Fetch**: minimum requests, minimum bytes, minimum latency, and reliability that survives
   restarts, rate limits and anti-bot challenges.
2. **Serve**: the hot read paths answer in microseconds; the UI updates live.
3. **One model** for prose and comics so the library and the metasearch span every source.
4. **Lossless migration** off the existing Postgres/SQLite data.
5. **A UI people enjoy using**, with first-class text and comic readers.

Non-goals: deployment automation, multi-user support (the product is single-user, as before),
AI/training crawling of any site.

## 2. Layout

Cargo workspace at the repository root (branch `rework/rust`). The Go code stays on `master`
until the owner cuts over.

| Crate | Responsibility | Depends on |
|---|---|---|
| `wf-core` | Domain types, IDs, time, errors, events, the outbound-fetch **port** | — |
| `wf-engine` | `Engine` trait, `Ctx`, typed request helper, registry, fixture test kit | `wf-core` |
| `wf-http` | The fetch pipeline (implements the port) | `wf-core` |
| `wf-engines` | One module per site | `wf-core`, `wf-engine` |
| `wf-store` | SQLite + Postgres behind one portable SQL core; migrations; repositories | `wf-core` |
| `wf-content` | Sanitising, blob store, image dimensions, EPUB/CBZ | `wf-core`, `wf-engine` |
| `wf-sync` | Job queue, scheduler, ingestion, offline policies | core, engine, engines, store, content |
| `wf-search` | Metasearch fan-out, merging, linking | core, engine, store |
| `wf-import` | Lossless import of a legacy database (SQLite or Postgres) into the new store | core, content, engine, engines, store |
| `wf-atsu` | atsu.moe account sync: official OAuth API, opt-in session path, linking | core, engine, store |
| `wf-web` | HTTP API, auth, SSE, OPDS, OPML | everything below it |
| `wf-ui` | Server-rendered templates and embedded island assets | core, web types |
| `wf-app` | The `webfictionpoller` binary | everything |

Dependency direction is strictly downward. `wf-core` must stay free of I/O, database and web
frameworks. Engines never touch the network or the database directly.

## 3. Stack (pinned in the workspace `Cargo.toml`; all versions verified 2026-12-11/12)

rustc **1.98.1** (`rust-toolchain.toml`; the machine default 1.92 cannot build sqlx 0.9 or
wreq 0.16) · edition 2024 · tokio 1.54 · axum 0.8 · reqwest 0.13 (rustls + ring provider; the
distro aws-lc-sys bindings lack ML-KEM symbols) · wreq 0.16 (browser-profile client, feature
`impersonate`; `rquest` is dead) · http-cache-semantics 3.0 · redb 5 (HTTP-cache index; a second
SQLite link would conflict with sqlx) · governor 0.10 · backon 1.7 · moka 0.12 · sqlx 0.9
(SQLite + Postgres) · scraper 0.29 · ammonia 4.2 · quick-xml 0.42 · feed-rs 3.1 · zstd ·
imagesize · maud 0.27 · Preact 11 + signals · esbuild · Tailwind v4 CLI.

## 4. Fetch pipeline (`wf-http`)

Every outbound request is a `wf_core::fetch::FetchRequest` through a `wf_core::fetch::Fetcher`.
The pipeline, in order:

1. **Safety.** https only (http only for explicitly allow-listed hosts, e.g. a FlareSolverr
   sidecar). SSRF guard on the initial URL *and every redirect hop* (redirects are followed
   manually, at most 5): resolve with a cached Hickory resolver, reject loopback / private /
   link-local / multicast / unspecified addresses unless the host is allow-listed. Response
   bodies are capped (`max_bytes`), content types are checked by the engine.
2. **Cache.** Memory LRU for small hot bodies, then a disk cache: a redb index plus
   content-addressed zstd body files, LRU-evicted to a size cap. Freshness follows RFC 9111/5861
   via `http-cache-semantics`. **Stale-if-error**: when the origin fails, the last good copy is
   served with `origin = Stale` — for reading. A listing, or any request that insists on a body,
   refuses it: the engine client turns a stale copy into a network error, so an outage is
   recorded as one and never as "checked, nothing new".
3. **Cache modes.** `Default` honours origin freshness. `Revalidate` *always* sends the
   validators and uses the cached body only to satisfy a 304 — list polls use this so an
   origin's `max-age` can never hide a change. `NoStore`, `ForceNetwork`, `OnlyCached` do what
   they say.
4. **Conditional GET.** `If-None-Match` / `If-Modified-Since` come from the request's validators
   and/or the cache entry. A 304 returns the cached body with `origin = Revalidated`. A 304 with
   no cached body is retried as a forced network request.
5. **Coalescing.** Identical in-flight requests (same cache key) share one network call.
6. **Host governance.** Per host: a GCRA token bucket, a concurrency cap, a circuit breaker, and
   a `not_before` instant set from `Retry-After` on 429/503. A request that would violate any of
   them is **not attempted**: it fails immediately with `Error::Deferred { reason, retry_after }`
   — **no worker ever sleeps**. Nothing was learned about the site, so nothing is recorded
   against the source, and the job returns when the wait has passed. (A 429 from the site itself
   is `Error::RateLimited`, and is the site's doing.)
   Rates adapt (AIMD) between the engine's rate and a ceiling, backing off when the host pushes
   back.
7. **Escalation ladder**, sticky per `(host, route class)` and persisted: `Plain` (reqwest) →
   `BrowserProfile` (wreq) → `BrowserSession` (stored cookies + User-Agent) → `Solver`
   (FlareSolverr, optional). A challenge is detected from the `cf-mitigated` response header,
   with a cheap body sniff as fallback. A solver's result (`userAgent` + `cf_clearance` cookies)
   is stored as the host's browser session and **reused**, never re-solved per request. Tiers
   step back down after a streak of successes. **One solve is in flight at a time, across every
   host and job**, and the sidecar is told to give up when the request's own time is over: a
   queue of solves is a queue of browsers, and a small host has room for one. A request that
   finds the solver busy is not attempted.
8. **Retry.** Jittered exponential backoff (backon) for transport errors, timeouts and 5xx,
   bounded by the request timeout and the context deadline.
9. **Deadline and cancellation.** `req.timeout` and `req.token` are honoured; shutdown
   interrupts in-flight requests.
10. **Politeness profiles.** Per-engine rate, concurrency, minimum spacing and address-family
    preference (AO3: IPv4 only, one in flight, ≥ 5 s spacing, minutes-long backoff on 429).
11. **Metrics** per engine and host: requests, bytes, 304 rate, latency percentiles, error
    classes, circuit state.
12. **Fetching off.** `WFP_HTTP__FETCHING=false` refuses every outbound request with
    `Error::Deferred` and logs what it would have asked for (address, route class, engine, tier):
    a rehearsal of a deployment against real data, or a restore that must not reach any site.
    The line printed at startup says `fetching off`.

Known site facts the pipeline must respect (see `docs/breakdown/05` and `08`):

- Threadmarks feeds on SpaceBattles/Sufficient Velocity are `cf-cache-status: DYNAMIC` and
  honour `If-None-Match` (304, 0 B, ~150 ms), 60/60 sampled tracked threads readable by guests.
- SpaceBattles **thread HTML** is a managed challenge that TLS impersonation does **not** pass;
  it needs a stored browser session or FlareSolverr. Sufficient Velocity and QQ do not.
- FanFiction.net passes with a desktop Chrome User-Agent and answers `If-Modified-Since` with
  304 in ~25–70 ms. No FlareSolverr.
- Royal Road serves no validators on its RSS; change detection there is a body-hash diff.
- atsu.moe's dynamic API never returns 304; its CDN images do (immutable).

## 5. Engines (`wf-engine` + `wf-engines`)

The contract is `wf_engine::Engine` (see `crates/wf-engine/src/engine.rs`). The worked example
`crates/wf-engine/tests/example_engine.rs` is the template for a new engine and pins the
guarantees engines rely on.

Rules for every engine:

- `ChapterList::chapters` is ordered **oldest first**.
- A chapter's `key` is a stable, deterministic string derived only from public data. The legacy
  importer derives the same key from stored URLs through `Engine::chapter_key`, so an import and
  a later poll agree on identity.
- Listing requests use `.listing().list_state(prev)`: feed route, `Revalidate`, validators and
  body hash sent. On 304 or an identical hash the helper returns `Fetched::NotModified` and
  nothing is parsed.
- `ListMode::Full` must return a body-backed list (never `NotModified`).
- Raw HTML is never sanitised in an engine; sanitising happens once, in `wf-content`.
- Engines classify site-specific failures: an application-level 403 that means "login required"
  is `Error::Restricted`, not a generic status error.
- Engines hold no mutable global state. Per-call state lives in `Ctx`.

Protocols (steady state; details and selectors in `docs/breakdown/05`, `06`, `04`):

| Engine | Poll | Unchanged cost | Full list | Content | Search |
|---|---|---|---|---|---|
| `xenforo` (spacebattles, sufficientvelocity, questionablequesting, + any forum) | `{thread}/threadmarks.rss` + `If-None-Match` | 304, 0 B | threadmarks page HTML (browser session on SB) | `/posts/{id}/` → `article[data-content="post-{id}"] div.bbWrapper` | `/search/search?keywords=&type=thread` |
| `royalroad` | `/syndication/{id}` (10 newest, each item carries the chapter HTML) | ~8 KB | fiction page chapter table | `/fiction/chapter/{id}` → `.chapter-content`, or the RSS item | `/fictions/search?search=` |
| `fanfictionnet` | `/s/{id}/1/` + `If-Modified-Since`, browser UA | 304, 0 B | same page, `#chap_select option` | `/s/{id}/{n}/` → `#storytext` | — |
| `ao3` | `/works/{id}?view_adult=true` | 0.3–1 MB, 5–8 s | same page | `/works/{id}/chapters/{cid}` → `div.userstuff` | `/works/search?work_search[query]=` (429-prone) |
| `mangadex` | `/manga/{id}/feed?limit=5&order[readableAt]=desc&translatedLanguage[]=en&includeExternalUrl=0&includeFutureUpdates=0&contentRating[]=…` (languages and ratings from user options; default `en`, safe/suggestive/erotica) | ~0.5 KB | full feed, paginated | `/at-home/server/{chapterId}` (40/min; base URL valid 15 min) resolved at read time | `/manga?title=` |
| `atsu` | `/api/manga/chapters?id={id}&page=1` | ~1.2 KB | `/api/manga/allChapters?mangaId=` | `/api/read/chapter?mangaId=&chapterId=` → CDN images | `/collections/manga/documents/search?q=&query_by=title` |
| `noveldex` | `/api/ai/series/{slug}?chapters=none` | ~1.1 KB | `/api/ai/series/{slug}/chapters?limit=100` | v1 API with a key (`/api/v1/series/{slug}/chapters/{n}`), else `Unavailable` | `/api/ai/search?q=` |
| `dreamy` | story page anchors | ~25 KB | same | `article.chapter-content` | — |
| `declarative` | RSS template / CSS selectors from TOML | per definition | selector | selector | optional |

MangaDex notes: persist the chapter id, hash and filenames — never `{baseUrl}`-qualified page
URLs, which 403 after ~15 minutes. Keep licensed (`externalUrl`) chapters as "link-out" chapters
rather than dropping them. Cover thumbnails are
`uploads.mangadex.org/covers/{mangaId}/{full-filename}.512.jpg` (suffix appended to the full
filename), fetched with a non-browser User-Agent.

Chapter keys: xenforo → post id; royalroad → chapter id; fanfictionnet → chapter number; ao3 →
chapter id; mangadex → chapter UUID; atsu → chapter id; noveldex → chapter number; dreamy →
chapter index.

## 6. Data model (`wf-store`)

One model for prose and comics. Conventions for portable SQL: timestamps are `BIGINT`
epoch-**microseconds** UTC; JSON is `TEXT`; booleans are `INTEGER` 0/1 (SQLite) / `BOOLEAN`
(Postgres); IDs are `BIGINT` autoincrement. One SQL source instantiated per backend.

```text
users(id PK, username UNIQUE NOT NULL, password_hash NOT NULL, created_at, last_login_at)

works(id PK, kind NOT NULL DEFAULT 'text', title NOT NULL, title_sort NOT NULL DEFAULT '',
      author NOT NULL DEFAULT '', description NOT NULL DEFAULT '', cover_key NULL,
      publish_status NOT NULL DEFAULT 'unknown', started_at NULL,
      aliases NOT NULL DEFAULT '[]', tags NOT NULL DEFAULT '[]', ext_ids NOT NULL DEFAULT '{}',
      legacy_kind NULL, legacy_id NULL,            -- legacy series/comic_series id for /api/v1
      created_at NOT NULL, updated_at NOT NULL)

sources(id PK, work_id → works ON DELETE CASCADE, provider NOT NULL, ext_id NOT NULL, url NOT NULL,
        title, author, description, cover_url (TEXT, defaults ''),
        kind NOT NULL DEFAULT 'text', publish_status NOT NULL DEFAULT 'unknown',
        is_primary INTEGER NOT NULL DEFAULT 1, priority INTEGER NOT NULL DEFAULT 100,
        enabled INTEGER NOT NULL DEFAULT 1,
        list_state NOT NULL DEFAULT '{}',          -- JSON: wf_engine::ListState
        health NOT NULL DEFAULT 'ok', last_error NOT NULL DEFAULT '',
        last_polled_at NULL, last_ok_at NULL, last_change_at NULL,
        consecutive_failures INTEGER NOT NULL DEFAULT 0, consecutive_empty INTEGER NOT NULL DEFAULT 0,
        poll_interval_ms INTEGER NOT NULL DEFAULT 0, next_poll_at INTEGER NOT NULL DEFAULT 0,
        created_at NOT NULL, updated_at NOT NULL,
        UNIQUE(provider, ext_id))

chapters(id PK, source_id → sources ON DELETE CASCADE, ch_key NOT NULL, url, title,
         ch_number REAL NULL, volume NULL, published_at NULL, word_count NULL, page_count NULL,
         ord INTEGER NOT NULL DEFAULT 0,                        -- position within the source, 0-based
         progress REAL NOT NULL DEFAULT 0,                      -- 0..1
         progress_anchor NULL,                                  -- first words of the passage in view
         progress_at NULL, read_at NULL, progress_origin NULL,  -- 'local' | 'atsu' | 'legacy'
         content_key NULL, content_hash NULL, content_at NULL, content_error NULL,
         extras NOT NULL DEFAULT '{}',
         first_seen_at NOT NULL,                                -- when the tracker discovered it
         is_backlog INTEGER NOT NULL DEFAULT 0,                 -- existed when the work was added
         UNIQUE(source_id, ch_key))
  indexes: (source_id, ord), (source_id, published_at), (is_backlog, first_seen_at, id)  -- inbox

pages(chapter_id → chapters ON DELETE CASCADE, page_index, url DEFAULT '', src NOT NULL DEFAULT '{}',
      blob_key NULL, width NULL, height NULL, content_type DEFAULT '',
      state NOT NULL DEFAULT 'pending', fetched_at NULL, PRIMARY KEY(chapter_id, page_index))

library(work_id PK → works ON DELETE CASCADE, status NOT NULL DEFAULT 'reading', rating REAL NOT NULL DEFAULT -1,
        notes DEFAULT '', archive_policy NOT NULL DEFAULT 'none', pinned INTEGER NOT NULL DEFAULT 0,
        added_at NOT NULL, last_read_at NULL,
        current_chapter_id NULL, current_progress REAL NOT NULL DEFAULT 0,
        chapter_count, unread_count, new_unread_count, read_count  (INTEGER NOT NULL DEFAULT 0, maintained on write),
        last_update_at NULL, dropped_at NULL, updated_at NOT NULL)
  index (dropped_at)

covers(key PK, work_id NULL, url NOT NULL, blob_key NOT NULL, content_type, width, height, fetched_at)

jobs(id PK, kind NOT NULL, dedupe_key NULL, payload NOT NULL DEFAULT '{}',
     state NOT NULL DEFAULT 'queued',            -- queued | running | done | dead
     run_at NOT NULL, priority INTEGER NOT NULL DEFAULT 100 (lower = sooner),
     attempts INTEGER NOT NULL DEFAULT 0, max_attempts INTEGER NOT NULL DEFAULT 5,
     locked_by NULL, locked_at NULL, last_error NULL, created_at, updated_at)
  index (state, run_at, priority, id)
  UNIQUE (kind, dedupe_key) WHERE dedupe_key IS NOT NULL AND state IN ('queued','running')

events(id PK autoincrement, at NOT NULL, kind NOT NULL, work_id NULL, source_id NULL, chapter_id NULL,
       data NOT NULL DEFAULT '{}')                -- id doubles as the SSE event id

sync_accounts(id PK, provider NOT NULL, mode NOT NULL, label DEFAULT '', secret NOT NULL DEFAULT '' (encrypted JSON),
              status NOT NULL DEFAULT 'disconnected', last_sync_at NULL, last_error DEFAULT '',
              options NOT NULL DEFAULT '{}', created_at, updated_at)
sync_links(id PK, account_id → sync_accounts ON DELETE CASCADE, work_id → works ON DELETE CASCADE,
           ext_id NOT NULL, remote_status NULL, remote_updated_at NULL, last_seen_at NULL,
           dirty INTEGER NOT NULL DEFAULT 0, UNIQUE(account_id, work_id), UNIQUE(account_id, ext_id))

sessions(token_hash PK, user_id → users ON DELETE CASCADE, csrf_token NOT NULL, data NOT NULL DEFAULT '{}',
         created_at NOT NULL, expires_at NOT NULL, last_seen_at NOT NULL)
api_tokens(id PK, user_id → users ON DELETE CASCADE, token_hash UNIQUE NOT NULL (SHA-256 hex), prefix DEFAULT '',
           label DEFAULT '', device_id DEFAULT '', legacy_bcrypt NULL, created_at, last_used_at NULL,
           expires_at NULL, revoked_at NULL)
provider_configs(provider PK, cookies NOT NULL DEFAULT '' (encrypted), username DEFAULT '',
                 secret NOT NULL DEFAULT '' (encrypted JSON), options NOT NULL DEFAULT '{}', updated_at)
settings(key PK, value NOT NULL)

blobs(key PK, kind NOT NULL, size NOT NULL, content_type DEFAULT '', created_at, last_access_at)  -- blob catalogue
```

Semantics:

- **Read state.** A chapter is unread iff `read_at IS NULL`. `progress` is the position inside
  the chapter (text: scroll fraction; comics: `(page + frac) / pages`). Marking read sets
  `read_at` and `progress = 1`; marking unread clears both. A save at `progress = 1` marks read.
- **Reading place.** `progress_anchor` holds the first words of the passage in view, beside the
  fraction: the words still name the place when a change of type size has moved every line. The
  reader writes both in one save (`POST /api/v2/chapters/{id}/progress`, `{ "progress", "anchor" }`,
  the anchor at most 512 characters) and restores them on any browser or device. Any other writer
  of progress lets the anchors go, because a fraction written elsewhere names another place. The
  reader's own scroll saves stop at 0.99: a chapter is marked read by its reader's button, which
  the end of the chapter promotes — never by scrolling to the end, and never by opening it.
- **Inbox.** The inbox lists chapters discovered *after* the work was added (`is_backlog = 0`),
  newest first, keyset on `(first_seen_at, id)`. Chapters that existed at add time are backlog:
  they count toward `unread_count` but not toward `new_unread_count`, so adding a 300-chapter
  story does not flood the inbox. The UI shows "N new" from `new_unread_count` and "Not started"
  when nothing has been read. **Carried over from the legacy app**, the rule reads the owner's
  intent: in a serial they have started, the newest five unread chapters become arrivals — what
  the legacy app showed as unread is what waits in the first issue — while older unread chapters,
  and everything of a serial never opened, stay backlog. The choice is of the newest unread
  chapters regardless of the flag, so carrying a database over twice changes nothing the second
  time.
- **Counters** in `library` are maintained in the same transaction as the chapter/read change.
  Never compute them with `COUNT(*)` for a list.
- **Dropped.** A work is dropped iff `library.dropped_at IS NOT NULL`, separate from the
  reading-status label `dropped` (carried over from legacy or synced accounts). Dropping keeps
  the reading status, progress, read flags, notes, rating, pin, archive policy and every
  downloaded copy untouched, withdraws queued jobs for the work, omits it from the Inbox, shelf
  totals and every listing that does not ask for `dropped=true`, and skips it in the scheduler
  and job handlers (on-demand reading of an uncached chapter still works when the owner opens it).
  Restoring (`POST /api/v2/works/{id}/restore`, or tracking the same URL again) clears
  `dropped_at`, returns the work to the shelves as it was, and polls its enabled sources at once.
  On the Library page, the status filter's "Dropped" entry is the dropped view.
- **Sources.** A work has exactly one `is_primary` source; alternates are polled too and serve
  as failover. `next_poll_at` is persisted so restarts never cause a poll storm.
- **Health** mirrors `wf_core::kinds::SourceHealth`.

Backend-specific (never in the portable core): FTS (SQLite FTS5 virtual table
`library_fts(work_id, title, author, aliases)`; Postgres generated `tsvector` + GIN), upsert
dialects if any, and pragmas (SQLite: `journal_mode=WAL`, `synchronous=NORMAL`,
`foreign_keys=ON`, `busy_timeout`).

Migrations: `migrations/sqlite/*.sql` and `migrations/postgres/*.sql`, applied with sqlx-migrate;
a parity test asserts both backends expose the same tables and columns.

## 7. Polling and ingestion (`wf-sync`)

- **Durable job queue** in `jobs` (claim with `FOR UPDATE SKIP LOCKED` on Postgres, a single
  `UPDATE … WHERE id = (SELECT …)` on SQLite). Kinds (`wf_sync::job_kinds`): `poll_source`,
  `poll_sweep`, `track_source`, `import_opml`, `fetch_content`, `fetch_pages`, `refresh_cover`,
  `apply_archive_policy`, `link_work`, `gc`; the app additionally registers `sync_account`
  (`wf-atsu`) when an atsu.moe client id is configured.
- **No boot storm.** `next_poll_at` is persisted; the first import spreads sources evenly across
  one interval. A source carried over by the importer starts as *already listed*
  (`wf_store::LIST_STATE_LISTED`), so its first poll here is the steady-state one — a feed. A
  source with no listing state gets a full listing on its first poll, as a newly tracked work
  must; on the first switch of a real install every carried source did, and six hundred
  SpaceBattles threadmarks pages were asked for inside a minute.
- **Cadence.** `interval = clamp(target × dormant × status × failure, engine.min, engine.max)`
  with ±15 % jitter. `target` is the user's per-engine setting (default 15 min, overridden per
  engine: AO3 6 h, MangaDex/atsu/Dreamy 1 h, NovelDex 30 min). `dormant` doubles every 30 days
  without a change (cap 16×). `status`: reading/caught_up 1×, plan 2×, on_hold/dropped 16×,
  completed 32×. `failure`: 2^min(failures, 6). After a change is detected the source is
  re-checked after 2 minutes up to 3 times (authors post in bursts). "Check now" is always
  available.
- **Ingestion**: `engine.list` → if `NotModified`, one small state update; else in-memory diff
  against the source's known keys → one batched upsert in a transaction → counters updated →
  `ChaptersAdded` event. If a tail window contains no previously known key, a `Full` listing is
  scheduled to backfill the gap.
- **History is not news.** A full listing of a source that has chapters files everything up to
  the last chapter on hand as backlog — as a first listing is filed — and only what comes after
  it can arrive in the Inbox. (The legacy app kept a Royal Road story's ten newest chapters;
  a full listing filed the other fifty as unread arrivals.) Filing history is not a change: no
  burst of re-checks. A tail listing's new chapters continue after the highest position on hand.
- **Not attempted is not failed.** A request this instance's own pacing refused
  (`Error::Deferred`) leaves the source's health, failure count and schedule as they were; the
  job is brought back when the request can go.
- **Events** go to the `events` table and an in-process broadcast bus; `wf-web` streams them as
  SSE with `Last-Event-ID` replay — read from that header, or from `?last_event_id=` where the
  client cannot send one (the pages' client reconnects with a fresh `EventSource`, which
  carries its position only as a parameter). The routes that change reading progress say so too
  (`progress_changed`, through the `EventSink` port). Pages follow the stream by reading again
  rather than by patching: the Inbox after a chapter, library or progress change, at most every
  fifteen seconds while a sweep runs, and when the page comes back after a minute away; while
  one of the owner's own changes is in flight it is left alone.
- **The owner's hand**, on the same queue and store: a job the queue gave up on is tried again
  from the start (`POST /api/v2/admin/jobs/{id}/retry`), one still waiting is withdrawn
  (`…/cancel`) — a running job offers neither; a source switched off is listed as such on the
  Admin page, where it can be switched back on (`GET /api/v2/sources` lists both kinds, the
  scheduler's own listings only the enabled); a password is changed with the current one
  (`POST /api/v2/auth/password`, which ends the account's other sessions); a token revoked by
  mistake is restored by its owner (`POST /api/v2/tokens/{id}/restore`), offered as *Undo*
  where it was revoked. Signed out, a page sends the browser to the gate with a 15-minute
  cookie naming where it was going, and signing in returns it there: a path on this origin
  only, visible ASCII, never the API's or the gate's own. A search of the shelf is the shelf
  narrowed by its words — same filters, same sort, same cursor — so it pages as the shelf does;
  Discover's "In your library" answers are the same search, and follow what is typed.
- **Offline policies** per work (`none` / `new` / `all`) enqueue `fetch_content` jobs that run
  through the same queue at the engine's allowed rate — no fixed sleeps.
- **Content on demand.** When a reader opens an uncached chapter the request awaits a
  single-flight fetch (bounded by a deadline) and emits `ChapterContentReady` when done.

## 8. atsu.moe sync

- **Engine `atsu`** (anonymous): track chapters, search, read in the comic reader.
- **Account sync — official path.** OAuth2 + PKCE against the documented developer API
  (`https://atsu.moe/api/v1`): `GET /me/library` (bookmarks with status and `addedAt`),
  `GET /me/history` (last-read chapter per series). Access tokens live 1 h and rotate on
  refresh; everything is stored encrypted. At most 30 req/min; `Retry-After` is honoured.
- **Account sync — rich path** (opt-in). The user pastes a browser session cookie; the internal
  RPC then provides per-chapter progress (`allChapters` rows) and ratings, and optionally
  accepts progress write-back (`POST /api/read/syncProgress`), labelled unofficial.
- **Conflicts**: last write wins by timestamp (configurable per direction).
- **Linking** to local works via AniList/MAL IDs (from the manga page's `anilistId`/`malId`),
  then title + author.
- **Churn watch**: poll `GET /api` (`buildVersion`) periodically; when it changes, re-run a
  cheap RPC smoke check and surface "atsu integration needs attention" instead of failing
  silently. The internal RPC is unversioned.
- **The developer app** (client id, and the client secret of a confidential one) and the rich
  path's session cookie come from one of two places. The deployment's configuration (`atsu.client_id`,
  `WFP_ATSU_CLIENT_SECRET`, `WFP_ATSU_SESSION_COOKIE`, or a `_FILE` form) provides them at startup,
  and the Sync page shows them as fixed. Otherwise the Sync page keeps them as settings — the
  secret and the cookie sealed by the vault (`atsu.client_id`, `atsu.client_secret`,
  `atsu.session_cookie`) — and a change takes effect at once, with nothing restarted. Changing the
  developer app forgets the accounts connected with the previous one: their tokens were issued
  to it. The round trip needs `server.public_url` (or `atsu.redirect_uri`) for its way back, and
  is bound to the session that started it for ten minutes.

## 9. Metasearch and linking (`wf-search`)

- One query fans out to all enabled engines in parallel (per-engine timeout 4–8 s; AO3 only on
  explicit request) and streams hits as they arrive, then merges duplicates into one card with
  source badges.
- **The stream** (`GET /api/v2/search?q=…`, SSE) says what is true: one `hits` event per engine
  with its hits and `error` (null when it answered, the reason when it failed or ran out of
  time), then one `cards` event, then `done`. A card carries what the engines know — a summary,
  a chapter count, a last update — and, when the story is already tracked, the work it is.
  `?ao3=true` takes AO3 into the fan-out. The search port lists the engines a search can reach
  (`Search::engines`), with those switched off in the configuration.
- Merge keys, in order: shared external IDs (`anilist` → `mal` → `manga_updates`), normalised
  title (NFKC, lowercase, punctuation and leading articles stripped), then fuzzy title
  (nucleo-matcher) gated by author-surname match.
- "Track" lets the user pick sources; alternates are suggested on the work page ("Also on…").
- NovelDex (with a v1 key) maps novels to their other hosting sources via
  `/api/v1/search?source_url=`.

## 10. HTTP layer (`wf-web`)

- **`/api/v2`** JSON: library, work aggregate, inbox, content, progress, search (SSE), sync,
  admin. Keyset pagination; one round-trip aggregates; ETags from per-scope version counters
  (`settings`-backed `data_version` bumped on every mutation) so a 304 never re-renders a body.
- **`/api/v1`** compatibility shim on the new model (legacy IDs mapped through
  `works.legacy_kind/legacy_id`).
- **Auth.** argon2id passwords (legacy bcrypt hashes verified, then upgraded on login);
  DB-backed sessions (HttpOnly, SameSite=Lax, Secure on https, 30-day sliding); CSRF
  double-submit for cookie-authenticated mutations; bearer tokens stored as SHA-256 with
  constant-time lookup (imported bcrypt tokens upgraded on first use); login throttling.
- **Interchange.** OPDS 1.2 (navigation by status and kind; acquisition feeds with real
  `updated` timestamps; EPUB and CBZ; Basic or bearer auth), OPML, versioned JSON backup.
- **Ops.** `/healthz`, `/readyz`, `/metrics`. TCP_NODELAY on the listener (without it axum's
  keep-alive connections stall ~41 ms on multi-write responses).

## 11. UI (`wf-ui` + `ui/`)

Server-rendered HTML in Rust (maud) with small TypeScript islands (Preact + signals, built by
esbuild) and Tailwind v4. No inline scripts, strict CSP.

**Pages**: Inbox · Library · Work · Text reader · Comic reader · Discover (metasearch) · Sync ·
Admin (engines and sources, jobs, storage and activity, settings, accounts and API tokens,
provider credentials, import and export) · the gate (sign-in, and first run). Left rail on
desktop, bottom bar on phone. Two renditions of equal fidelity — night (warm charcoal) and day
(aged newsprint); legacy `sepia`/`light`/`dark` preferences fold into them; self-hosted fonts on
a six-step type scale (13 / 15 / 17 / 22 / 30 / 40 px). `DESIGN.md` at the root is the design's
record. A service worker precaches the shell and shows an offline page when the network is gone;
it never intercepts `/api/`. Offline copies are the server's (a work's archive policy), not the
browser's: nothing is queued in a browser that is offline, and a reading place is not saved
from one.

**One page bundle**: `demo.js` carries every page's island; the gate and the Admin page have a
small bundle each. The binary embeds the committed `crates/wf-ui/assets`, so after any change
under `ui/src` rebuild them (`cd ui && pnpm typecheck && node esbuild.config.mjs`) and commit
the result; CI fails when they are not what the sources build.

**One preview**: `cargo run -p wf-ui --example preview --locked` serves every surface with
demonstration data on `127.0.0.1:4300` (`WFP_PREVIEW_ADDR` moves it) — `/`, `/library`,
`/works/42`, `/read/demo`, `/comic/demo`, `/discover`, `/sync`, `/admin`, `/gate/login` and
`/styleguide`. Each page's demonstration is a module under `crates/wf-ui/examples/demo/`; the
`preview_library`, `preview_readers`, `preview_discover` and `preview_admin` examples serve one
page's surfaces alone on ports 4410 to 4440.

**Saving rules** (the direct fix for "saving is terrible"):

1. Every action is optimistic with pending / confirmed / failed states and a toast.
2. Destructive actions offer undo; bulk actions confirm first.
3. State changes never reload the page (fetch + SSE).
4. Adding a work shows live stages (resolving → fetching chapters n/N → done with the real
   count) and a visible error with retry.

**Text reader**: type size, line height, measure, paragraph spacing and its own rendition,
kept per browser; a reading place that is a fraction and a text anchor kept together on the
server (above); keyboard shortcuts; the next chapter fetched before it is opened; chapter
images kept in the blob store and served from there, their dimensions read from the file
header; marking read is the reader's own button, never a side effect of scrolling or of opening.

**Comic reader**: vertical and paged (LTR and RTL) modes, aspect-ratio placeholders, the
neighbouring pages preloaded, zoom, progress that restores; a page that is not downloaded yet is
fetched on request and takes its place in the strip as it arrives; "Continue reading" everywhere.

## 12. Security and operations

- One sanitisation policy (`wf-content`) for every path chapter HTML takes.
- A provider's password *and cookies* are sealed by the vault before they are stored, and are
  write-only from the browser; a row that still holds its cookies as written (carried over by the
  importer, or written by an older build) is sealed in place the first time it is read.
- No Docker socket: self-update is not built into this image.
- **Image**: a Rust-only multi-stage Dockerfile — the committed `crates/wf-ui/assets` is embedded,
  so no Node stage; CI fails when the committed assets are not what the sources build. Runtime is
  a slim Debian with the server as its own user (uid 10001), everything an instance owns under
  `/data` (a volume; the key file above all), a health check on `/healthz`, and `WFP_BUILD_COMMIT`
  baked in for `/api/v1/meta`. It stays within what a Docker without BuildKit can build.
- **Compose** keeps the variable names the legacy stack set; SQLite in a volume by default,
  Postgres and FlareSolverr behind profiles. A legacy variable set to nothing means it was not set.
- **Import** carries a legacy database into a *new, empty* one; pointed at the legacy database
  itself it stops before opening anything.
- **Logs**: the console output, in the configured format, and — with `LOG_DIR` — a daily file
  beside it of which the newest 14 are kept. Compose caps the container's log at three files of
  20 MB.
- **A small host.** FlareSolverr runs a browser. The pipeline never gives it more than one
  request at a time; on a host of a few GB give the app a memory limit of its own, keep the
  worker pool small, and rehearse with `WFP_HTTP__FETCHING=false` before the first start.

## 13. Contributor conventions (binding)

- **Toolchain**: `rust-toolchain.toml` pins 1.98.1. Always build with `--locked`.
- **Never edit** the workspace `Cargo.toml`, `Cargo.lock`, another crate's files, or a contract
  crate (`wf-core`, `wf-engine`) without the integrator's agreement. If you need a dependency or
  a contract change, stop and report it.
- **Gates** (must be clean before you finish):
  `cargo fmt --all`, `cargo clippy -p <crate> --all-targets --locked -- -D warnings`,
  `cargo test -p <crate> --locked`.
- **Lints**: clippy `all` + `pedantic` are errors. No `unwrap`, `expect`, `panic` or `todo` in
  non-test code — return `wf_core::Error`. Tests and `#[cfg(test)]` modules may.
- **Errors**: use the `wf_core::Error` variant that lets the caller act (`RateLimited`,
  `Blocked`, `Restricted`, `NotFound`, `Gone`, `Timeout`, `Cancelled`, …). Never string-match.
- **Logging**: `tracing` with structured fields; no `println!` in libraries.
- **Tests never touch the network.** Engines are tested against recorded fixtures
  (`crates/wf-engines/fixtures/<engine>/`, see `wf_engine::testing`). Live smoke tests are
  opt-in behind `WFP_LIVE=1` and make at most a handful of requests.
- **Being a good citizen online**: anonymous GET only; ≤ 8 requests per host per session, ≥ 2 s
  apart; stop on 403/429; never log in; never solve a challenge.
- **Time** is `wf_core::time::Timestamp` (epoch micros). **IDs** are the newtypes in
  `wf_core::ids`. **Engine ids** equal the legacy Go `provider_name`s.

## 14. Verification

- Every wave gate: fmt, clippy and tests green across the workspace.
- Store tests run on SQLite and Postgres 16 (set `WFP_TEST_PG`).
- Fetch-pipeline contract tests with a mock transport: 304 revalidation, stale-if-error,
  coalescing, host pause on 429, escalation, deadline cancellation.
- End-to-end: temp SQLite → setup → add → poll → read → progress → OPDS → OPML → backup.
- Benchmarks against the Go numbers (library p50 41.9 ms, inbox 72–113 ms, token check
  50–100 ms per cache miss): targets < 2 ms, < 2 ms, < 0.1 ms on SQLite.
  `cargo run -p wf-app --example bench --release --locked` seeds the owner's scale (700 works,
  32,000 chapters, nearly all read). Measured 2026-12-12: library page 0.96 ms (target met),
  unread count 0.13 ms (met), bearer-token check 0.029 ms (met), Inbox page end to end 3.8 ms
  (target not met; it was 7 ms for the view-model alone before the library rows were read in one
  query and the issue's parts at once). What remains is eight queries on SQLite's one connection
  and the render.
- **The real thing, on real data.** The image carried the copy of production into a fresh Postgres
  database (34,079 rows read, verification clean), served it, and the carried-over account signed
  in through the real form: the first issue held the fourteen chapters the legacy app showed as
  unread, at 2.8 ms a page (median of twenty, Postgres). The run is local only — every imported
  source is switched off before the server starts — and its scripts are kept out of the tree.
- Import dry run: the Go binary builds a legacy database; the importer must reconcile every
  entity count, every (series, chapter URL) and every read flag.
- **Carry-over on the production host** (2026-12-12): from its image, the legacy database — 678
  series, 32,618 chapters, 37 unread — was carried into an empty database beside it in 38 s of
  wall clock and verified clean (34,105 read rows: 32,800 written, 1,305 merged, none unmapped).
  About 70% of the time is the per-row data-version bookkeeping on chapters, which the ETag and
  live-update paths depend on; `synchronous_commit = off` saved about three seconds of it, so it
  stays on.
- **The pages, in a browser.** Every page was captured at 1440 × 900 and 390 × 844 in both
  renditions and checked for horizontal overflow, broken images, unnamed buttons, script errors
  and dead links (88 captures after the last merge, none); the pages were also driven with real
  input. Each surface then went through the design finish pass (`DESIGN.md`): the Inbox closed
  with `ship`; the eight pages built after it were handed to a fresh reviewer with sixteen
  captures from one build, which came back `fix` with eight material fixes and then `ship` on a
  verdict pass (all eight resolved, and the two regressions its own batch introduced with them).
