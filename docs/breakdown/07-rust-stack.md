# 07 — Rust technology stack for the webfiction/manga tracker rewrite

**Verification date: 2026-12-11.** Every version, MSRV, licence and yank status below was read live from the
crates.io API (`/api/v1/crates/<name>` and `/api/v1/crates/<name>/<version>`), and feature flags were read from the
actual `Cargo.toml` shipped inside the crates.io tarballs on static.crates.io — not from memory or docs copies.
Environment facts were verified on this host with `rustup toolchain list`, `rustup target list --installed`,
`ls ~/.cargo/registry/cache`, `npm view`, and `curl` reachability checks.

## 0. Verified environment

| Fact | Value | Consequence |
|---|---|---|
| Default toolchain | `stable-x86_64-unknown-linux-gnu` → **rustc 1.92.0 (2025-12-08)** | Too old for several chosen crates (see below) |
| Extra toolchains | 1.98.1, 1.100.1 installed | 1.98.1 satisfies our MSRV floor |
| Installed targets | gnu/win/android targets; **no `wasm32-unknown-unknown`** | Leptos/Yew/Dioxus would need a new target + tooling; server-rendered stack needs none |
| Cargo cache | 2,054 cached crates, incl. tokio 1.54.1, reqwest 0.13.4, hyper 1.13.0, hickory 0.26.1, rusqlite 0.43, toml 1.2.x | Most of the chosen stack is already warm in `~/.cargo/registry`; wreq/btls and sqlx 0.9 are not |
| Network | crates.io API + static.crates.io reachable (200) | Offline vendoring possible via `cargo vendor` if desired |
| Other | jq 1.8.2, node 22.23, pnpm, docker 29.10.1; docker bridge broken → `--network host` | Tailwind/esbuild via pnpm; testcontainers needs host-network config or a host PG |
| `rfc7234`, `fast_html5` | crates do not exist on crates.io | Dropped from evaluation |

## 1. Recommended stack at a glance

| Area | Crate | Exact version (MSRV) | Licence | Why |
|---|---|---|---|---|
| Runtime | tokio | **1.54.1** (1.85) | MIT | De-facto standard; axum/sqlx/reqwest/wreq all align on it |
| HTTP server | axum | **0.8.9** (1.80) | MIT | Hyper 1.x + tower; extractors, `Sse`, multipart, ws; hugest ecosystem fit |
| Server middleware | tower-http | **0.7.1** (1.65) | MIT | compression-br/gzip/zstd, fs, trace, timeout, limit, set-header, request-id, cors, csrf |
| Client (scraping) | wreq | **0.16.5** (1.98) | Apache-2.0 | Maintained TLS-impersonation client (BoringSSL), 100+ browser profiles via wreq-util 0.2.1 |
| Client (general) | reqwest | **0.13.5** (1.85) | MIT/Apache-2.0 | rustls default in 0.13, http3 feature, hickory 0.26, HTTP/2, cookies |
| Emulation profiles | wreq-util | **0.2.1** (—) | Apache-2.0 | `Emulation::Chrome…`/`Safari26` etc., 100+ profiles |
| Cookie persistence | cookie_store / reqwest_cookie_store | **0.22.1** / **0.10.0** | MIT/Apache | Serializable jar; survives restarts |
| DNS | hickory-resolver | **0.26.4** (1.88) | MIT/Apache | Both clients expose `hickory-dns` features; caches, avoids getaddrinfo stalls |
| Cache policy | http-cache-semantics | **3.0.0** (1.85) | BSD-2 | RFC 9111 freshness/lifetime engine, maintained (2026-02) |
| Hot cache | moka | **0.12.16** (1.71) | MIT/Apache | TTL + capacity-evicting in-memory cache |
| Rate limit | governor | **0.10.4** (—) | MIT | GCRA per-origin limiters |
| Retry | backon | **1.7.0** (1.85) | Apache-2.0 | Jittered exponential backoff; `backoff` 0.4.0 dead since 2021 |
| Coordination | tokio-util | **0.7.20** (1.85) | MIT | CancellationToken, TaskTracker, Semaphore |
| DB | sqlx | **0.9.1** (1.94) | MIT/Apache | One crate for SQLite+Postgres, migrate, macros, json, rustls TLS |
| HTML | scraper | **0.29.0** (—) | ISC | html5ever 0.40 DOM + CSS selectors |
| Streaming HTML | lol_html | 3.0.3 (1.85) | BSD-3 | Only if stream-rewriting ever needed; optional |
| Sanitizer | ammonia | **4.2.6** (1.85) | MIT/Apache | Allow-list policy for reader-mode HTML |
| XML | quick-xml | **0.42.0** (1.86) | MIT | Pull parser for OPDS/OPML |
| Feeds | feed-rs | **3.1.0** (—) | MIT | Normalized RSS/Atom/JSON-Feed model |
| JSON | serde_json | **1.0.157** (1.71) | MIT/Apache | simd-json only justified by a proven hot path |
| TOML | toml | **1.2.3** (1.85) | MIT/Apache | Now 1.x; pin exact incl. `+spec-1.1.0` build metadata |
| Compression | zstd / flate2 | **0.14.5** / **1.1.11** | BSD-3 / MIT | zstd for body cache; 0.13.6 is the parallel LTS line |
| Image dims | imagesize | **0.15.0** (—) | MIT | Header-only dimension probe, no decode |
| EPUB | epub-builder + zip | **0.8.3** (MPL-2.0) + **9.9.0** | MPL/MIT | `zip-library` feature; pure-Rust pipeline |
| Search | SQLite FTS5 (via sqlx bundled) / PG FTS | — | — | No third engine; tantivy 0.27.0 only if ranking outgrows FTS |
| Fuzzy match | nucleo-matcher | **0.3.1** (—) | MPL-2.0 | Helix editor's matcher; fast prefilter+score |
| Unicode | unicode-normalization / unicode-segmentation | **0.1.26** / **1.14.0** | MIT/Unicode-3.0 | NFC/NKD before comparisons; grapheme segmentation |
| Templates | maud | **0.27.0** (—) | MIT/Apache | Compile-time HTML macro, `axum` feature; churn-free since 2023 |
| Alt templates | minijinja | 3.1.0 (1.70) | Apache-2.0 | If standard-Jinja templates preferred for LLM authoring |
| Islands | preact 11.3.0 + @preact/signals 2.12.0, esbuild 0.28.2, typescript 7.0.2, @tailwindcss/cli 4.3.5 | npm | MIT | 4–6 kB island runtime; Tailwind v4 CLI is a native binary |
| Logging | tracing / tracing-subscriber / tracing-appender | **0.1.44 / 0.3.23 / 0.2.5** | MIT | env-filter, rolling daily files |
| Config | figment + clap | **0.10.19** / **4.6.10** | MIT/Apache | TOML+env layering; derive CLI |
| Errors | anyhow / thiserror | **1.0.105** / **2.0.21** | MIT/Apache | App-level vs typed error enums |
| Time | jiff | **1.1.1** (1.85) | MIT/Unlicense | Store epoch-µs BIGINT; sqlx 0.9 has **no jiff feature** (verified) |
| IDs | uuid (v7) | **1.29.3** (1.89) | MIT/Apache | Time-ordered, index-friendly |
| Hashing | blake3 / xxhash-rust / sha2 | **1.8.9 / 0.8.21 / 0.11.3** | CC0/Apache etc. | Content addressing / fast non-crypto / digests |
| Secrets | secrecy / zeroize / argon2 / aes-gcm / subtle | **0.10.3 / 1.9.2 / 0.6.0 / 0.11.1 / 2.6.1** | MIT/Apache/BSD | Redaction, wiping, password hashing, at-rest AEAD, constant-time eq |
| Sessions | tower-sessions + tower-sessions-sqlx-store | **0.15.0** + **0.16.0** | MIT | Store targets sqlx 0.9 with `sqlite`/`postgres` features (verified) |
| OpenAPI | utoipa (+utoipa-axum 0.3.0) | **6.0.0** | MIT/Apache | utoipa-axum 0.3.0 released 2026-09 for axum 0.8 |
| Metrics | metrics + metrics-exporter-prometheus | **0.25.1 / 0.19.0** | MIT | Export via own axum route |
| Scheduling | hand-rolled DB queue (+ tokio-cron-scheduler 0.15.1 optional) | — | — | `next_run_at` + SKIP LOCKED; apalis 1.x storage backends still RC |
| Testing | wiremock / insta / criterion / proptest / nextest / llvm-cov / deny / audit | **0.6.5 / 1.49.0 / 0.8.2 / 1.12.0 / 0.9.152 / 0.9.4 / 0.22.3 / 0.23.0** | MIT/Apache | Host-network caveat for testcontainers 0.28.0 |

## 2. Async runtime + HTTP server

**Candidates verified:** tokio 1.54.1 (MSRV 1.85, MIT, updated 2026-10-21); axum 0.8.9 (MSRV 1.80, MIT, 2026-04-14);
actix-web 4.22.0 (MSRV 1.89, MIT/Apache, very active 2026-12-08); salvo 1.3.0 (MSRV **1.95**, Apache, with a 2.0.0-rc.0
in flight); poem 3.1.12 (MIT/Apache, last updated 2025-07-28); hyper 1.13.1, hyper-util 0.1.22, tower 0.5.3,
tower-http 0.7.1; quinn 0.11.12, h3 0.0.9 / h3-quinn 0.0.12, axum-h3 0.0.6 (84k downloads total).

**Recommendation: tokio 1.54.1 + axum 0.8.9 + tower-http 0.7.1.** Axum sits directly on hyper 1.x/tower, which is
exactly the same substrate reqwest uses outbound, so the whole IO surface shares one runtime and one
`http`/`http-body` version line. The tower-http 0.7.1 feature list (read from its Cargo.toml) contains everything on
the checklist: `compression-br|gzip|zstd|deflate|full`, `decompression-*`, `fs`, `trace`, `timeout`, `limit`,
`set-header`, `request-id` (uuid-gated), `cors`, `follow-redirect`, `normalize-path`, `sensitive-headers`,
`metrics`, and even a `csrf` feature — no extra crates needed. actix-web is equally fast and more actively bumped,
but its actor-flavored API, its own runtime plumbing, and weaker fit with reqwest/tower middleware make it a
second choice. salvo's MSRV already tracks 1.95 and it has a 2.0 RC — too much churn. poem has slowed (2025-07).
**HTTP/3 server: skip.** h3 is still 0.0.9, axum/hyper have no native h3 support, and axum-h3 is a 0.0.x experiment;
for a self-hosted LAN service h3 buys nothing. quinn+h3 stay listed as optional future work.

## 3. Outbound HTTP client

**Candidates verified:** reqwest 0.13.5 (MSRV 1.85, MIT/Apache, 2026-09-08); wreq 0.16.5 (MSRV **1.98**, Apache-2.0,
0x676e67/wreq, 2026-11-25, 2.8M downloads); rquest — **dead**: newest version is a `0.0.0` placeholder and every
historical version (≤5.2.0, 2025-07-11) is yanked; the author moved to wreq (same repo owner on crates.io).
hyper-util 0.1.22 direct; ureq 3.6.0 (blocking, MSRV 1.85).

**Recommendation: reqwest 0.13.5 as the default client, wreq 0.16.5 as the per-origin impersonation client.**
reqwest 0.13's breaking changes (read from the upstream CHANGELOG): **rustls is now the default TLS backend**
(aws-lc provider; `rustls-no-provider` exists), `rustls-tls` renamed to `rustls`, root stores come from
`rustls-platform-verifier` by default, `query`/`form` became opt-in features, and hickory was bumped to 0.26.
Its feature list includes `http3 = ["rustls", "dep:h3", "dep:h3-quinn", "dep:quinn"]` for client-side H3 if an
origin ever needs it. wreq is the maintained TLS-impersonation successor: a hard fork of reqwest on **BoringSSL**
(via its own `btls` 0.5.6 bindings), Rust-2024 edition, with "100+ browser device emulation profiles" in
**wreq-util 0.2.1** (e.g. `Emulation::Safari26`), cookie store, rotating proxies, and its own HTTP/2 stack.
Verified wreq 0.16.5 features: `cookies`, `cookies-psl`, `gzip`, `brotli`, `zstd`, `deflate`, `charset`,
`hickory-dns`, `socks`, `system-proxy`, `stream`, `json`, `query`, `form`, `multipart`, `ws`, `tracing`,
`tokio-rt`/`compio-rt`, `webpki-roots`; **no `http3` feature is exposed** in this release. Caveats that must go in
the build docs: wreq needs cmake/perl/libclang (BoringSSL build), and its README warns about symbol collisions
with openssl-sys, solvable on Linux with the `prefix-symbols` feature. Its MSRV is 1.98, which drives the whole
project's toolchain pin (§15). Keep wreq behind a small `HttpClient` trait and an optional cargo feature so a
boring build (reqwest-only) stays possible if BoringSSL tooling is unavailable.

**Checklist mapping (both clients):** keep-alive tuning via `pool_idle_timeout`/`pool_max_idle_per_host`; HTTP/2
multiplexing on by default (`http2` feature; `http2_keep_alive_interval/timeout` for dead-connection detection);
TLS session resumption is automatic in rustls (tickets) and BoringSSL; DNS caching via `hickory-dns` features
(hickory-resolver 0.26.4 in both — verified same major); automatic brotli/zstd/gzip via features in both;
cookies via the `cookies` feature plus `cookie_store 0.22.1`/`reqwest_cookie_store 0.10.0` when the jar must be
persisted across restarts; redirect policy per origin (`Policy::limited(n)` / `none`); per-origin concurrency
with governor + `Arc<Semaphore>` per origin rather than a hand-rolled pool — reqwest/wreq already are
connection-pooled hyper-util clients, and bypassing them buys bugs, not speed. ureq 3.6.0 stays useful only for
tiny CLI utilities; it conflicts with the async service model. hyper-util direct is rejected: it is what reqwest
wraps, minus cookies, decompression, and DNS wiring we'd have to rebuild.

## 4. HTTP caching

**Candidates verified:** http-cache 0.21.0 (stable) with **1.0.0-alpha.10** in flight; http-cache-reqwest 0.16.0
pins **reqwest 0.12.12** (verified from its Cargo.toml), while the 1.0.0-alpha.11 adapter pins reqwest 0.13.1 and
http-cache-semantics 3.0.0; http-cache-semantics 3.0.0 (BSD-2, 2026-02-04); cacache 13.1.0 (content-addressed disk
store, quiet since 2024-11); `rfc7234` does not exist; moka 0.12.16.

**Recommendation: purpose-built disk cache — http-cache-semantics 3.0.0 as the policy engine + SQLite index +
content-addressed body files.** Architecture: on response, run http-cache-semantics to decide freshness; store
`url → (status-ish metadata, etag, last_modified, cache_control, vary, blake3 body hash, fetched_at, expires_at)`
in a `http_cache` table in the main SQLite/PG database, and bodies as zstd-compressed files named by content hash
(two-level fan-out `ab/cd/<hash>.zst`). Revalidation issues conditional GETs (`If-None-Match`/`If-Modified-Since`),
reuses bodies on 304, and never writes duplicates thanks to the content address. This gives exactly what the
tracker needs — opaque, cacheable, *resumable*, size-bounded storage shared with the app's own DB backups —
while the `http-cache` stack is mid-1.0 migration (its stable adapter still targets reqwest 0.12, verified)
and cacache would add a second metadata store we cannot query with SQL. Keep moka 0.12.16 as a small in-memory
hot layer (rendered pages, search results) in front.

## 5. Resilience

**Verified:** governor 0.10.4 (MIT, 2025-12); backoff 0.4.0 — **unmaintained, last release 2021-12-14**; backon
1.7.0 (Apache, 2026-12-02, 136M downloads) with `tokio-sleep` feature; tokio-retry 0.3.2; tokio-util 0.7.20;
`singleflight` 0.3.0 (11k downloads, untouched since 2024-03); tower 0.5.3 retry/timeout/limit/filter middleware.

**Recommendation:** governor 0.10.4 for per-origin GCRA rate limits; backon 1.7.0 for jittered exponential
retries (its `TokioRetryable`/`Retry` API composes with any future); tower's `timeout`/`limit`/`retry` at the
server edge; tokio-util 0.7.20 `CancellationToken` for graceful shutdown, `TaskTracker` for poller supervision,
`Semaphore` for per-origin concurrency caps. Circuit breaker: no small maintained crate earned trust here —
implement a ~100-line CLOSED/OPEN/HALF_OPEN state machine per origin (failure counter + cooldown + probe),
since failure signals are app-specific (Cloudflare challenges, 429s, RSS schema drift) and a generic crate would
fight the adaptive-polling logic. Request coalescing: skip the niche `singleflight` crate; use `moka`
`get_with`/`try_get_with` which already deduplicates concurrent loads per key — the same guarantee with a
battle-tested crate.

## 6. Databases

**Verified:** sqlx 0.9.1 (MSRV **1.94**, MIT/Apache, 2026-11-18); features read from its Cargo.toml: `any` driver
still exists (`all-databases=[mysql,sqlite,postgres,any]`, and `default=[any,macros,migrate,json]`), `sqlite`
expands to `sqlite-bundled + deserialize + load-extension + unlock-notify`, TLS via `tls-rustls-ring[-webpki|
-native-roots|-aws-lc-rs]`, runtimes via `runtime-tokio`, type features `json/chrono/time/uuid/...` — **no jiff
integration**; rusqlite 0.44.0 (MSRV 1.89, MIT); tokio-postgres 0.7.19 + deadpool 0.13.1 / deadpool-postgres 0.15.0;
libsql 0.10.0; sea-orm 2.0.4 (MSRV 1.94 — a fresh 2.x major); diesel 2.4.1 (MSRV 1.88); refinery 0.10.0 (MSRV 1.92).

**Recommendation: sqlx 0.9.1 with `runtime-tokio`, `tls-rustls-ring`, `sqlite`, `postgres`, `migrate`, `json`,
`uuid`, `chrono` (chrono only because sqlx has no jiff feature — store epoch-µs BIGINTs and convert at the edge
with jiff).** Compile-time checked `query!` macros pin you to ONE `DATABASE_URL`, so for a dual-backend portable
core use runtime `sqlx::query_as::<_, T>()` with `FromRow` derives for shared SQL, and keep compile-time checks in
backend-specific modules (e.g. FTS5 and `tsvector` queries). The `Any` driver works in 0.9 but forfeits macro
checking and some type fidelity; prefer an app-level `trait Store` with a sqlite/pg implementation that shares
portable SQL. rusqlite+deadpool-postgres is the "raw speed" alternative (rusqlite is the fastest SQLite binding
and bundled feature parity is good) but it doubles the data-access layer — rejected at this project's scale.
libsql rejected (replication/server features unused). sea-orm rejected: a brand-new 2.0 major with high
LLM-training-data skew (0.12 vs 1.x vs 2.x APIs) — exactly the churn the project wants to avoid. diesel rejected:
sync-centric, DSL learning curve. Migrations: sqlx `migrate!` with **per-backend migration folders**
(`migrations/sqlite`, `migrations/postgres`) since DDL diverges; optionally validate shape parity with a test.

**Portable SQL core — safe constructs:** `INSERT … ON CONFLICT (col) DO UPDATE/DO NOTHING` (both); `RETURNING`
(both; note SQLite emits no row for `DO NOTHING` while PG emits for insert-or-update paths); CTEs; `CASE`,
`COALESCE`, `LOWER`, `SUBSTR`, `CAST`, `||`; joins and window functions. **Conventions:** ids `INTEGER PRIMARY KEY`
(SQLite rowid alias) / `BIGINT GENERATED ALWAYS AS IDENTITY` (PG) behind per-backend DDL; timestamps as
`BIGINT` **epoch microseconds, UTC** (immune to TZ/text-format divergence); booleans `INTEGER` 0/1 in SQLite and
`BOOLEAN` in PG (same Rust `bool`); JSON as **TEXT** in both (no JSONB — keep one representation); enums as
TEXT + CHECK; blobs OK (BLOB/BYTEA). **Avoid:** `INSERT OR IGNORE/REPLACE` (SQLite-only → use ON CONFLICT);
`PRAGMA` outside SQLite setup (set `journal_mode=WAL`, `busy_timeout`, `foreign_keys=ON`, `synchronous=NORMAL`
per connection); `ILIKE` (PG-only — SQLite `LIKE` is already ASCII-case-insensitive, PG's is sensitive, so always
`LOWER(col) LIKE LOWER(?)`; remember SQLite `LOWER` is ASCII-only for non-Latin titles); `GLOB`, `datetime()`,
`strftime`, `SERIAL`, PG arrays/UUID native types, and divergent FTS syntaxes (FTS5 `MATCH` vs
`websearch_to_tsquery`) — those live in backend-specific modules, never in the shared core.

## 7. Parsing

**Verified:** scraper 0.29.0 (ISC, 2026-10-21; html5ever 0.40.1 underneath); html5ever 0.40.1 direct; lol_html 3.0.3
(BSD-3, active 2026-10); html5gum 0.9.2 (tokenizer, no DOM); ammonia 4.2.6 (2026-12-05); quick-xml 0.42.0 (MSRV
1.86); feed-rs 3.1.0 (2026-11-26); rss 2.1.2 (RSS-only); serde_json 1.0.157; simd-json 0.19.0 (MSRV 1.88); toml
1.2.3+spec-1.1.0 (the crate crossed 1.0); `fast_html5` does not exist.

**Recommendation:** scraper 0.29.0 for all DOM work (site scraping, OPDS navigation HTML) — html5ever gives
browser-grade parsing and the selector API is stable enough that it's the default in every tutorial; html5ever
direct only pays off if you need a custom tree sink (we don't); lol_html is for streaming rewrites and stays
optional; html5gum rejected as primary (you build the tree yourself) but noted as the fastest tokenizer if
profiling demands. ammonia 4.2.6 for the reader pipeline: strict allow-list (a/p/h1-h6/img/figure/blockquote…),
`url_schemes` limited to http/https, attribute filters — its policy model (Builder with tag/attribute/URL
callbacks) is exactly right for cleaning chapter HTML. quick-xml 0.42.0 for OPDS/OPML (pull parser, namespace
aware, `serialize` feature for emitting OPDS feeds); feed-rs 3.1.0 as the RSS/Atom normalizer for site feeds
(it maps everything to one model, which is what cross-source merging wants); rss 2.1.2 rejected (Atom support
secondary, feed-rs supersedes). JSON: serde_json 1.0.157 everywhere; simd-json rejected initially — its
`Value` type differs and unsafe init complicates code for a workload that is IO-bound, not parse-bound. TOML:
toml 1.2.3 for config files (pin the full version string including the `+spec-1.1.0` build metadata).

## 8. Content

**Verified:** zstd 0.14.5 (MSRV 1.64, BSD-3; note upstream maintains a parallel 0.13.6 LTS line released the same
day — pin 0.14.x and update deliberately); flate2 1.1.11 (miniz_oxide backend); brotli 9.1.5 (pure Rust);
image 0.25.10 (MSRV 1.88); imagesize 0.15.0 (header-only probing); zip 9.9.0 (MSRV 1.89); epub-builder 0.8.3
(MPL-2.0, features `zip-library` vs `zip-command`); miniz_oxide 0.9.1; text crates unicode-segmentation 1.14.0,
unicode-normalization 0.1.26 (Unicode-3.0 licence).

**Recommendation:** zstd 0.14.5 for the body cache and exports (level 3 default, 19 for archival; consider a
trained dictionary for small pages/bodies); flate2 1.1.11 (rust/miniz backend) for gzip fallbacks and zip
integration; brotli crate not needed directly (decompression arrives via tower-http/reqwest/wreq features;
recompression adds nothing). Image probing: imagesize 0.15.0 — reads only headers (JPEG SOFn, PNG IHDR, WebP
VP8/VP8L/VP8X, AVIF/HEIC ftyp boxes, GIF) with zero decode cost, perfect for comic reader layout prefetch;
the full `image` crate 0.25.10 (with `ImageReader::into_dimensions()`) only if we later generate thumbnails —
keep it optional. EPUB: epub-builder 0.8.3 with `default-features = false, features = ["zip-library"]` so the
pure-Rust `zip` 9.9.0 crate does the writing (no `zip` CLI dependency in Docker); miniz_oxide 0.9.1 underlies
flate2/zip so the whole chain is pure Rust. Text utilities: unicode-segmentation for grapheme/word boundaries in
the reader's pagination math, unicode-normalization NFC for comparisons, dehyphenation handled in-house.

## 9. Search

**Verified:** tantivy 0.27.0 (MSRV 1.88, MIT, 2026-10-17; default features = `mmap, stopwords, lz4-compression,
columnar-zstd-compression, stemmer`); SQLite FTS5 ships inside sqlx's bundled SQLite; PG 16 FTS; nucleo-matcher
0.3.1 (MPL-2.0, Helix's matcher — quiet release cadence but embedded everywhere via helix); strsim 0.11.1;
rapidfuzz 0.5.0 (last release 2023-12); unicode-normalization 0.1.26.

**Recommendation: use the database you already run — FTS5 (SQLite) or PG FTS — and reject tantivy for v1.**
Rationale: the library search corpus (titles, authors, chapter text) is modest, both engines do BM25, snippet
generation and prefix queries, and keeping search inside the primary DB removes an entire operational surface
(index rebuilds, mmap pressure, an extra writer) from a single-binary deployment. FTS5 external-content tables
(`content=`) avoid duplicating chapter text; PG uses `tsvector` + GIN with `websearch_to_tsquery`. tantivy 0.27.0
is the designated escape hatch if ranking quality outgrows FTS5 (it's healthy and MSRV-fine) — keep it behind
the same `trait SearchIndex` boundary so the swap is local. Cross-source title merging: normalize with
unicode-normalization (NKC/NFD consistently), then nucleo-matcher 0.3.1 for fuzzy scoring (it's the fastest
Rust matcher with a two-stage prefilter) plus strsim 0.11.1 `jaro_winkler` as a cheap secondary signal;
rapidfuzz 0.5.0 (2023-12) is superseded by nucleo in practice — rejected.

## 10. Web UI

**Verified versions:** maud 0.27.0 (features `axum`, `actix-web`; unchanged since 2025-02 = low churn); askama
0.16.1 (MSRV 1.88); minijinja 3.1.0 (MSRV 1.70); leptos 0.8.23 with **0.9.0-rc2** in flight (MSRV 1.88), leptos_axum
0.8.10, cargo-leptos 0.3.13, wasm-bindgen 0.2.130, trunk 0.22.2 (MSRV 1.96.1); dioxus 0.7.10 with 0.8.0-alpha.4
in flight; yew 0.23.0; npm: tailwindcss **4.3.5** with @tailwindcss/cli **4.3.5** (v4 CLI is a native binary — no
Node runtime needed at run time, only at build), esbuild 0.28.2, preact 11.3.0, @preact/signals 2.12.0,
typescript 7.0.2. **wasm32-unknown-unknown is NOT installed on this host.**

**Ranking:**

1. **Server-rendered Rust (maud) + TypeScript islands — recommended.** Maud templates are Rust macros: they
   type-check against real structs, refactor with the code, and LLM-written maud fails at compile time instead
   of at runtime — the lowest "API churn surprise" risk of any templating option (0.27.0 has been stable since
   early 2024). First paint is full HTML (no hydration gate), SSE-streamed metasearch results arrive as HTML
   fragments the browser appends — the reader UI needs no framework at all. The two genuinely interactive
   surfaces (text reader pagination/font UI, comic reader virtualized image strip) are a small Preact+signals
   island (4–6 kB gzip preact + 1 kB signals) bundled by esbuild; Tailwind v4's CLI (verified 4.3.5 on npm) is a
   self-contained native binary so the Rust build needs nothing beyond pnpm at build time. Build complexity:
   one `pnpm build` step; no wasm toolchain.
2. **minijinja or askama** as the template engine if non-Rust-authors will own templates: minijinja is standard
   Jinja2 syntax (maximal LLM familiarity, hot-reload at runtime; but templates are stringly-typed and errors
   are runtime), askama is compile-time like maud but with Jinja-ish syntax (MSRV 1.88). Both fine; maud wins on
   type safety.
3. **Leptos 0.8.23** — genuinely good islands/SSR and axum integration (leptos_axum 0.8.10), but: requires
   installing wasm32-unknown-unknown + cargo-leptos, dual host/wasm builds, and a **0.9.0-rc2 is already in
   flight** — a major rewrite-grade API bump mid-project is a real risk for LLM-written code whose training
   data spans 0.5/0.6/0.7/0.8 idioms. First paint and bundle size would be fine; build complexity and churn are
   the problem.
4. **Dioxus 0.7.10** — similar wasm story, 0.8.0-alpha.4 in flight, same churn verdict.
5. **Yew 0.23.0** — weakest SSR story of the wasm frameworks, slow cadence; rejected.
6. **Pure TS SPA** — largest bundle, worst first paint, duplicates routing/state, and forces a complete JSON API
   (with OpenAPI maintenance) where streamed HTML does the job; rejected.

## 11. Cross-cutting

All versions verified: tracing 0.1.44 + tracing-subscriber 0.3.23 (`env-filter`, `fmt`, `json`) +
tracing-appender 0.2.5 (daily rolling files); figment 0.10.19 (`toml`, `env` — quiet but rock-solid; config
0.15.27 is the busier alternative) + clap 4.6.10 (`derive`, `env`); serde 1.0.230; anyhow 1.0.105 for app errors,
thiserror 2.0.21 for typed error enums at module boundaries (scrape/db/render); jiff 1.1.1 (tz-aware, modern;
caveat: sqlx 0.9 has no jiff feature — BIGINT µs at the storage layer, jiff at the edges); uuid 1.29.3 with v7
(time-ordered public ids; ulid 3.0.0 works too, pick one — uuid is the least surprising; nanoid not needed);
blake3 1.8.9 for content addressing, xxhash-rust 0.8.21 (BSL-1.0, `xxh3` feature) for non-crypto hashes/etags,
sha2 0.11.3 where SHA-2 is externally required (**0.11 is a breaking major** — keep every digest crate on one
line, no mixing with 0.10); secrecy 0.10.3 + zeroize 1.9.2 (`derive`) for in-memory secret hygiene; argon2 0.6.0
(password hashing — v0.6 API, `password-hash` enabled by default) for local login; aes-gcm 0.11.1 (AES-NI is a
safe assumption on x86_64) or chacha20poly1305 0.11.0 for encrypting stored site credentials at rest (key from
env/master password via argon2 KDF); subtle 2.6.1 for constant-time comparisons of tokens; tower-sessions 0.15.0
+ tower-sessions-sqlx-store 0.16.0 (features `sqlite`/`postgres`, verified to target sqlx 0.9.0) for sessions,
axum-extra 0.12.6 (`cookie`, `cookie-signed`, `cookie-private`, `form`, `query`, `typed-header`, `file-stream`)
for cookie plumbing — CSRF via double-submit cookie + `Origin`/`Sec-Fetch-Site` checks (tower-http 0.7 even ships
a `csrf` feature now); no webauthn. SSE: axum's built-in `Sse` + tokio-stream 0.1.19 (`sync`, `net` features) for
`BroadcastStream`/`WatchStream` adapters; eventsource-stream 0.2.3 is a client-side parser, stale since 2022 but
tiny — only if we ever consume remote SSE. OpenAPI: utoipa 6.0.0 + utoipa-axum 0.3.0 (released the same day as
utoipa 6, targeting axum 0.8) + utoipa-swagger-ui 10.0.2; aide 0.15.1 is solid but its 0.16 alpha lags — rejected
for now; OpenAPI itself is low priority for an SSR-first UI, keep it for the public OPDS-adjacent JSON endpoints.
Metrics: metrics 0.25.1 + metrics-exporter-prometheus 0.19.0 (`default-features = false`, expose on an axum
route). Job scheduling: **DB-backed queue** — `jobs(id, kind, payload JSON, next_run_at BIGINT, attempts,
locked_by, locked_at)`; PG claims with `FOR UPDATE SKIP LOCKED`, SQLite with an `IMMEDIATE` transaction claim;
adaptive polling = recompute `next_run_at` from observed change rate (304 ratio, content-hash deltas).
tokio-cron-scheduler 0.15.1 optional for wall-clock tasks. apalis rejected for v1: core jumped to 1.3.0 while
`apalis-sql`'s stable is 0.7.4 and the 1.x storage backend is still **1.0.0-rc.9** — version skew mid-ecosystem.

## 12. Testing and quality

Verified: wiremock 0.6.5 (preferred: tokio-native, per-test servers, matches reqwest/wreq outbound testing) over
httpmock 0.9.0 (MSRV 1.88, standalone server mode); testcontainers 0.28.0 + testcontainers-modules 0.15.0
(`postgres` feature) — **caveat: docker bridge networking is broken on this host**, so either configure the
container with host networking or run integration tests against a host PG via `DATABASE_URL`; insta 1.49.0
(`json`, `redactions`) for snapshot-testing scraped parses and rendered HTML; criterion 0.8.2 (`html_reports`)
for benches (HTML parse, zstd ratios, search queries); proptest 1.12.0 for parser fuzzing; cargo-nextest
0.9.152; cargo-llvm-cov 0.9.4; cargo-deny 0.22.3 (MSRV 1.95) + cargo-audit 0.23.0 in CI; clippy with
`[workspace.lints]` (deny `unwrap_used` in non-test code) and default rustfmt. Fuzzier surfaces (quick-xml,
scraper paths) can additionally run under `cargo-fuzz` later; not required for v1.

## 13. Toolchain pin and what must be installed

**Pin rustc 1.98.1** via `rust-toolchain.toml` (`channel = "1.98.1"`, already installed here) and declare
`rust-version = "1.98"` in Cargo.toml. The default 1.92.0 toolchain **cannot build this stack**: sqlx 0.9.1
needs 1.94, cargo-deny needs 1.95, wreq 0.16.5 needs **1.98** — wreq is the floor-setter. 1.100.1 also works and
can be a CI "latest" job. Also set `[toolchain] targets` empty — **no wasm target is needed** because Leptos was
rejected.

Must be installed for builds: cmake, perl, libclang (BoringSSL for wreq/btls); pnpm (build-time only: @tailwindcss/cli
4.3.5 native binary, esbuild 0.28.2, typescript 7.0.2, preact 11.3.0); cargo tools: cargo-nextest 0.9.152,
cargo-llvm-cov 0.9.4, cargo-deny 0.22.3, cargo-audit 0.23.0 (all installable on 1.98.1; cargo-deny ≥1.95).

## 14. Docker deployment

Multi-stage `Dockerfile`: build stage `rust:1.98.1` (+ cmake, perl, clang, pkg-config) → copy the single static
binary into `debian:bookworm-slim` (or `scratch` if fully static linking is arranged; BoringSSL on musl is
doable but fiddly — glibc + slim is the low-risk default). Run with `--network host` (bridge networking is
broken on this host). One container, no FlareSolverr: wreq handles the Cloudflare-protected origins directly;
keep the FlareSolverr URL as an optional per-origin fallback config for the rare hardened target.

## 15. Recommended Cargo manifest

```toml
[package]
name = "webfiction-tracker"
version = "0.1.0"
edition = "2024"
rust-version = "1.98"          # wreq 0.16.5 floor; build with pinned 1.98.1

[dependencies]
# --- runtime / server ---
tokio = { version = "=1.54.1", features = ["rt-multi-thread", "macros", "net", "signal", "fs", "time", "sync", "io-util"] }
axum = { version = "=0.8.9", features = ["http2", "multipart", "macros"] }   # default adds tokio, http1, json, query, form, tracing
axum-extra = { version = "=0.12.6", features = ["cookie", "cookie-signed", "cookie-private", "form", "query", "typed-header", "file-stream"] }
tower = "=0.5.3"
tower-http = { version = "=0.7.1", features = [
    "compression-full", "decompression-full", "fs", "trace", "timeout", "limit",
    "set-header", "request-id", "cors", "follow-redirect", "normalize-path", "sensitive-headers", "util",
] }
hyper = "=1.13.1"                      # transitive, pinned for clarity
hyper-util = { version = "=0.1.22", features = ["tokio", "client", "client-legacy", "http1", "http2"] }
http = "=1.6.0"
http-body-util = "=0.1.5"
bytes = "=1.12.2"
futures = "=0.3.34"
tokio-util = { version = "=0.7.20", features = ["rt"] }
tokio-stream = { version = "=0.1.19", features = ["sync", "net"] }

# --- outbound clients ---
reqwest = { version = "=0.13.5", default-features = false, features = [
    "rustls", "http2", "charset", "gzip", "brotli", "zstd", "cookies",
    "hickory-dns", "system-proxy", "query", "form", "json", "stream",
] }                                    # add "http3" only for origins that need it
wreq = { version = "=0.16.5", default-features = false, features = [
    "webpki-roots", "tokio-rt", "cookies", "cookies-psl", "charset",
    "gzip", "brotli", "zstd", "deflate", "hickory-dns", "system-proxy",
    "socks", "stream", "json", "query", "form", "tracing",
] }                                    # optional: gate behind a cargo feature if BoringSSL toolchain is unavailable
wreq-util = "=0.2.1"
cookie_store = "=0.22.1"
reqwest_cookie_store = "=0.10.0"
hickory-resolver = { version = "=0.26.4", features = ["tokio"] }

# --- caching / resilience ---
http-cache-semantics = "=3.0.0"
moka = { version = "=0.12.16", features = ["future", "sync"] }
governor = "=0.10.4"
backon = { version = "=1.7.0", features = ["tokio-sleep"] }

# --- database ---
sqlx = { version = "=0.9.1", default-features = false, features = [
    "runtime-tokio", "tls-rustls-ring", "sqlite", "postgres", "macros", "migrate", "json", "uuid",
] }

# --- parsing / content ---
scraper = "=0.29.0"
lol_html = "=3.0.3"                    # optional; drop if unused
ammonia = "=4.2.6"
quick-xml = { version = "=0.42.0", features = ["serialize"] }
feed-rs = "=3.1.0"
serde = { version = "=1.0.230", features = ["derive"] }
serde_json = "=1.0.157"
toml = "=1.2.3"                        # published as 1.2.3+spec-1.1.0
zstd = "=0.14.5"
flate2 = "=1.1.11"                     # miniz_oxide (rust) backend by default
imagesize = "=0.15.0"
zip = { version = "=9.9.0", default-features = false, features = ["deflate"] }
epub-builder = { version = "=0.8.3", default-features = false, features = ["zip-library"] }

# --- text / search support ---
unicode-normalization = "=0.1.26"
unicode-segmentation = "=1.14.0"
nucleo-matcher = "=0.3.1"
strsim = "=0.11.1"
# tantivy = { version = "=0.27.0", default-features = false, features = ["mmap", "stopwords"] }  # escape hatch

# --- UI ---
maud = { version = "=0.27.0", features = ["axum"] }

# --- cross-cutting ---
tracing = "=0.1.44"
tracing-subscriber = { version = "=0.3.23", features = ["env-filter", "fmt", "json", "local-time"] }
tracing-appender = "=0.2.5"
figment = { version = "=0.10.19", features = ["toml", "env"] }
clap = { version = "=4.6.10", features = ["derive", "env", "wrap_help"] }
anyhow = "=1.0.105"
thiserror = "=2.0.21"
jiff = { version = "=1.1.1", features = ["serde"] }
uuid = { version = "=1.29.3", features = ["v7", "serde"] }
blake3 = "=1.8.9"
xxhash-rust = { version = "=0.8.21", features = ["xxh3"] }
sha2 = "=0.11.3"
secrecy = { version = "=0.10.3", features = ["serde"] }
zeroize = { version = "=1.9.2", features = ["derive"] }
argon2 = "=0.6.0"
aes-gcm = { version = "=0.11.1", features = ["std"] }   # or chacha20poly1305 "=0.11.0"
subtle = "=2.6.1"
tower-sessions = "=0.15.0"
tower-sessions-sqlx-store = { version = "=0.16.0", features = ["sqlite", "postgres"] }
metrics = "=0.25.1"
metrics-exporter-prometheus = { version = "=0.19.0", default-features = false }
tokio-cron-scheduler = { version = "=0.15.1", features = ["tokio"] }   # optional
utoipa = { version = "=6.0.0", features = ["axum_extras", "uuid"] }    # for public JSON endpoints only
utoipa-swagger-ui = { version = "=10.0.2", features = ["axum"] }

[dev-dependencies]
wiremock = "=0.6.5"
insta = { version = "=1.49.0", features = ["json", "redactions"] }
criterion = { version = "=0.8.2", features = ["html_reports"] }
proptest = "=1.12.0"
testcontainers = "=0.28.0"             # host-network caveat on this machine
testcontainers-modules = { version = "=0.15.0", features = ["postgres"] }

[profile.release]
lto = "thin"
codegen-units = 1
strip = "symbols"
panic = "abort"
```

## 16. Risk register / churn hazards (all verified 2026-12-11)

1. **rquest is dead** — newest published version is a `0.0.0` placeholder, all real versions yanked; wreq is the
   successor. Never pin rquest.
2. **wreq MSRV 1.98 + BoringSSL toolchain** — sets the whole project's rustc floor and adds cmake/perl/libclang
   to the Docker build; impersonation targets are a fast-moving cat-and-mouse surface (frequent minor bumps).
   Mitigation: isolate behind a trait + optional feature.
3. **http-cache stack mid-migration** — stable http-cache-reqwest 0.16.0 still targets reqwest 0.12; the reqwest
   0.13-compatible adapter only exists as 1.0.0-alpha.11. Reinforces the purpose-built cache choice (§4).
4. **reqwest 0.13 breaking changes** — default TLS flipped to rustls/aws-lc; `query`/`form` now opt-in features;
   `rustls-tls` renamed. Update guides written against 0.12 will mislead.
5. **backoff 0.4.0 unmaintained since 2021** — use backon.
6. **apalis version skew** — apalis 1.3.0 core vs apalis-sql 0.7.4 stable (1.0 still RC). DB queue instead.
7. **Leptos 0.9-rc2 / Dioxus 0.8-alpha in flight** — wasm UI stacks are mid-major; another reason for SSR+islands.
8. **sha2 0.11 / argon2 0.6 / aes-gcm 0.11 / zstd 0.14 / zip 9 / toml 1.x / ulid 3.0** — several long-stable
   crates crossed majors recently; most LLM-generated snippets will cite the previous majors. Pin with `=` and
   keep migration notes handy.
9. **HTTP/3 server immature** (h3 0.0.9, no hyper/axum support); client h3 exists in reqwest (`http3` feature)
   but wreq 0.16.5 exposes none — do not promise h3 anywhere yet.
10. **Docker bridge broken on this host** — all containers `--network host`; testcontainers needs the same.

## 17. Rejected candidates (summary)

| Candidate | Reason |
|---|---|
| actix-web 4.22.0 | Fast but parallel middleware/runtime idiom; axum shares hyper/tower with reqwest |
| salvo 1.3.0 / poem 3.1.12 | MSRV 1.95 + 2.0-RC churn / slowed cadence |
| axum-h3, h3 server | 0.0.x experimental; no axum/hyper integration |
| hyper-util direct client | Reimplements cookies/DNS/decompression that reqwest/wreq already do |
| ureq 3.6.0 | Blocking model; only fit for small CLI helpers |
| rquest | Dead (all versions yanked, 0.0.0 placeholder) |
| http-cache(-reqwest) 0.21/0.16 stable | Pinned to reqwest 0.12; 1.0 still alpha |
| cacache 13.1.0 | Second metadata store; not SQL-queryable |
| backoff 0.4.0 | Unmaintained (2021) |
| singleflight 0.3.0 | 11k downloads, dormant; moka `try_get_with` covers coalescing |
| rusqlite+deadpool-postgres as primary | Two data-access layers for dual-backend goal |
| libsql 0.10.0 | Server/replication features unused |
| sea-orm 2.0.4 / diesel 2.4.1 | Fresh 2.x major churn / sync DSL overhead |
| simd-json 0.19.0 | Different `Value`, unsafe init; workload is IO-bound |
| rss 2.1.2 | feed-rs normalizes RSS+Atom+more in one model |
| rapidfuzz 0.5.0 | Stale (2023); nucleo-matcher faster and maintained |
| tantivy 0.27.0 (v1) | Third engine for a corpus FTS5/PG-FTS handles; kept as escape hatch |
| html5ever direct / html5gum | Custom-tree plumbing not worth it; scraper's html5ever 0.40 covers it |
| image 0.25.10 (v1) | Full decode unneeded; imagesize probes headers |
| askama / minijinja (primary) | Fine alternates; maud's compile-time typing wins for LLM-authored Rust |
| leptos / dioxus / yew | wasm toolchain + mid-major churn (0.9-rc2 / 0.8-alpha) vs stable SSR+islands |
| pure TS SPA | Worst first paint/bundle; forces full JSON API surface |
| config 0.15.27 | Works, but figment smaller/stabler for TOML+env layering |
| apalis 1.3.0 | Storage backend stable/RC version skew |
| aide 0.15.1 | 0.16 alpha lag; utoipa 6 aligns with axum 0.8 today |
| brotli crate (direct) | Decompression arrives via client/server features; no re-compression needed |
| eventsource-stream 0.2.3 | Stale since 2022; only needed for consuming remote SSE |
