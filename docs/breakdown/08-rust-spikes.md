# 08 — Rust rewrite: compile-and-run spikes (2026-12-11)

Measured facts from five throwaway spikes, each in its own `/tmp` scratch dir, built with cargo
and run on the same machine (32 cores, Arch/CachyOS, rustc default 1.92.0, toolchains 1.98.1 and
1.100.1 also installed, docker 29.10.1). All crates pinned to exact latest stable versions as of
2026-12-11. Raw probe output was treated as untrusted data (grep/inspect only). No challenges
were solved, no retries beyond the prescribed pairs, no credentials sent. All scratch dirs and
the throwaway Postgres container were removed/are scheduled for removal at the end of the session.

Toolchains actually used:
- Spike 1: `cargo +1.98.1` — **wreq 0.16.5 / wreq-util 0.2.1 require `rust-version = 1.98` (edition 2024)**.
- Spike 2: `cargo +1.92.0` (default) — axum/tower-http/maud all compile on 1.92. **22.4 s wall** clean release build.
- Spike 3: `cargo +1.98.1` — **sqlx 0.9.1 requires `rust-version = 1.94`**.
- Spike 4: `cargo +1.92.0` — scraper/quick-xml/feed-rs/blake3/memchr all fine on 1.92. 9.8 s clean build.

**Verdict on rustc version:** a build that needs wreq or sqlx needs rustc ≥ 1.98 / ≥ 1.94;
everything else used in the spikes compiles on 1.92.0. Practical floor for the rewrite: **rustc 1.98**
(satisfies both wreq and sqlx); 1.98.1 and 1.100.1 both work, 1.100.1 not required by anything.

---

## Spike 1 — Cloudflare posture: plain reqwest vs browser-impersonating client

Project: `/tmp/wf-spike-http` (bins: `wf-spike-http`, `followup`, `reuse_probe`, `cond_probe`).
Resolved deps (`cargo tree --depth 1`): tokio 1.54.1, anyhow 1.0.105, reqwest 0.13.5
(features `rustls-no-provider`, gzip, brotli, zstd, http2, charset), rustls 0.23.49 (ring provider),
wreq 0.16.5, wreq-util 0.2.1.

### Client selection: wreq vs rquest

| crate | latest stable | status |
|---|---|---|
| **wreq** | **0.16.5** (2026-11-25) | Active. Successor. Chrome/Opera/Firefox/Safari profiles up to **Chrome 149 / Firefox 151 / Safari 26.4**; HTTP/2 settings + TLS (btls/BoringSSL fork) fingerprinting; `Emulation` API (`wreq::Client::builder().emulation(Emulation::builder().profile(Profile::Chrome149).platform(Platform::Windows).build())`). Header presets include sec-ch-ua/UA/accept/sec-fetch/accept-encoding but **not** `accept-language` (added manually). |
| **rquest** | none (max_stable None) | **Dead. Every version ≥ 3.0.6 yanked** (5.2.0 yanked, 2025-07-11). Not usable. wreq is the continuation. |

Chrome emulation used: `Profile::Chrome149`, `Platform::Windows`, cookies on, `accept-language: en-US,en;q=0.9`.
Plain client: reqwest 0.13.5 + rustls (ring), desktop Chrome 149 UA, sec-ch-ua/accept/accept-language headers.

### Posture results (1 request per client per URL, ≥ 1.1 s apart, 2026-12-11)

| URL | plain reqwest | wreq impersonate | verdict |
|---|---|---|---|
| `https://www.fanfiction.net/` | 200, HTTP/2, 130 ms, 22,120 B | 200, HTTP/2, 84 ms, 22,120 B | **Real page both** (title `FanFiction`; verified by body re-fetch: 0 cf-chl, 1 injected `challenge-platform` script) |
| `royalroad.com/fiction/21220/mother-of-learning` | 200, HTTP/2, 448 ms, 251,630 B | 200, HTTP/2, 365 ms, 251,630 B | **Real page both** (title `Mother of Learning`, 109 chapter rows; injected `challenge-platform/scripts/precursor/main.js` present on both) |
| `forums.spacebattles.com/` | 200, HTTP/2, 181 ms, 119,465 B | 200, HTTP/2, 234 ms, 119,552 B | **Real page both** (title `SpaceBattles`) |
| `forum.questionablequesting.com/` | 200, HTTP/1.1, 477 ms, 76,531 B | 200, HTTP/1.1, 347 ms, 76,531 B | Real page both; **no Cloudflare** (no server header, HTTP/1.1) |
| `royalroad.com/syndication/feed?rr_id=21220` | 404, 148 ms, 29 B | 404, 141 ms, 29 B | **URL form is wrong** (see below) |
| `atsu.moe/api` | 200, HTTP/2, 214 ms, 100 B JSON | 200, HTTP/2, 187 ms, 100 B JSON | Clean JSON both: `{"ok":true,"upSince":...,"deploymentSlot":"blue","buildVersion":"1796914546"}` |
| `noveldex.io/` | 200, HTTP/2, 979 ms, 2,316,754 B | 200, HTTP/2, 451 ms, 2,313,603 B | **Real page both.** Stack: Next.js/React (`__next`, react hits), served via Cloudflare; 2.3 MB homepage |

No host returned 403/429/503 or a challenge interstitial to either client. No `cf-chl`, no
"Just a moment", no `cf-mitigated` header anywhere. The single `challenge-platform` string on
every Cloudflare-fronted page is the **precursor script injected on passed-through pages**
(bot-management monitoring mode) — it is not a block. Body inspection was done only by
lowercase substring grep.

**Cloudflare verdict: on this network (residential-looking US IP), every host serves the real
page to a plain rustls reqwest client with a Chrome UA. The impersonating client behaves
identically (200s, real bodies). Nothing in this data justifies FlareSolverr for the tested
hosts; it can be dropped from the design, keeping wreq as a cheap insurance policy (it costs
nothing when unnecessary and may matter if a host flips to enforced managed challenges, or for
datacenter IPs).** Caveats: posture can change per IP/ASN/day; QQ has no Cloudflare at all.

Gotchas found:
- `royalroad.com/syndication/feed?rr_id=21220` is **404**. The real feed URL, discovered from
  the fiction page's `<link rel="syndication" href="/syndication/21220">`, is
  **`https://www.royalroad.com/syndication/21220`** → 200, valid RSS 2.0 (with UTF-8 BOM), 23,240 B.
- SB threadmarks RSS of a single thread
  (`forums.spacebattles.com/threads/worm-complete.291693/threadmarks/rss`) returned **403 with a
  6 KB body** even for the impersonating client (path-level rule or guest ACL), while the
  forum-level `forums.spacebattles.com/forums/-/index.rss` returns 200 valid RSS (44-48 KB).
  Per-thread RSS is not reliably fetchable; use the forum index RSS or threadmarks HTML.
- aws-lc-sys (via reqwest's default `rustls` feature) linked against **distro-provided prebuilt
  bindings** (`/usr/share/rust/aws_lc_bindings.rs`) that lack ML-KEM symbols → linker error
  `undefined symbol: EVP_PKEY_kem_new_raw_public_key`. Workaround used: feature
  `rustls-no-provider` + explicit `rustls::crypto::ring::default_provider().install_default()`.

### Connection reuse (fresh wreq client, `royalroad.com/syndication/21220` × 3, 1 s apart)

| req | TTFB | total | body | http |
|---|---|---|---|---|
| 1 (cold: DNS+TCP+TLS1.3+h2) | 207 ms | 207 ms | 23,240 B | HTTP/2 |
| 2 | 147 ms | 148 ms | 23,240 B | HTTP/2 |
| 3 | 146 ms | 147 ms | 23,240 B | HTTP/2 |

`ss -tn` sampling during the run showed exactly **one new ESTABLISHED connection** to the
Cloudflare edge (`[2606:4700:10::...]:443`) created at the first request and reused for requests
2 and 3. Keep-alive/h2 reuse works; the handshake costs ~60 ms here (≈ TTFB₁ − TTFB₂/₃).

### Conditional GET

| URL | validators in response | resend with | result |
|---|---|---|---|
| RR syndication feed `/syndication/21220` | **none** (no ETag, no Last-Modified) | — | **Cannot conditionalize RR feeds at all** |
| SB forum index RSS | `ETag: "1797025456"` + `Last-Modified` | If-None-Match + If-Modified-Since | **200 again** — correct, the feed content actually changed between the two requests (44,072 → 44,086 B) |
| `fanfiction.net/` | `Last-Modified` (stable within request) | If-Modified-Since | **304 Not Modified, 23 ms, 0 bytes** (vs 85 ms, 22,120 B baseline) |

FFN proves full 304 mechanics work end-to-end; RR feeds expose no validators, so the poller
must fall back to hash-of-body comparison there (see Spike 4 prefilter). A local axum endpoint
was also verified: `If-None-Match` → 304 with empty body (Spike 2).

---

## Spike 2 — minimal web stack (axum + tower-http + maud)

Project: `/tmp/wf-spike-web`. Resolved deps: axum 0.8.9, tower-http 0.7.1 (fs, compression-gzip/br/zstd/deflate),
maud 0.27.0 (feature `axum`), tokio 1.54.1, serde 1.0.230, serde_json 1.0.157, futures-util 0.3.34,
reqwest 0.13.5 + rustls 0.23.49 (load generator only). **Compiled with rustc 1.92.0 — no dependency
required a newer rustc.** Clean release build: **22.4 s wall (185 s CPU, 32 cores)**.

Endpoints: `/` maud HTML with 2,000 table rows, `/json`, `/sse` (5 events), `/etag` (If-None-Match helper),
`/static/{*path}` ServeDir with `precompressed_gzip()/precompressed_br()/precompressed_zstd()` + CompressionLayer.
Assets: `app.js` 272,667 B + CLI-precompressed `.br` (13,139), `.gz` (36,028), `.zst` (15,250).

Verified behavior:
- SSE: exactly 5 `event: tick` events streamed.
- ETag helper: miss → 200 + `etag: "wf-spike-v1-9f2c"`; match → **304** with empty body.
- ServeDir negotiation: `Accept-Encoding: br/gzip/zstd` served the **byte-identical** precompressed
  files (`cmp` verified); combined `gzip, deflate, br, zstd` → **zstd chosen** (tower-http preference
  order); identity → raw file. `Vary: accept-encoding` present.
- HTML route: 164,502 B raw → **23,349 B brotli** on the fly.

Latency (tokio reqwest load gen, 16 concurrent × 200 req/route = 3,200/route, loopback, HTTP/1.1):

| route | p50 | p95 | p99 | rps |
|---|---|---|---|---|
| `/json` | **0.16 ms** | 0.51 ms | 1.09 ms | ~68k |
| `/` (2000-row maud page) | **1.18 ms** | 1.86 ms | 2.38 ms | ~12.6k |
| `/static/app.js` (precompressed br) | **0.59 ms** | 0.92 ms | 1.20 ms | ~25.6k |

**Critical gotcha found: axum::serve() does not set TCP_NODELAY on accepted sockets.** Any
response written in multiple segments (ServeDir files) **stalls exactly ~41 ms** (Linux delayed
ACK) on *reused* keep-alive connections while working fine on the first request; single-write
responses (/json) are unaffected. Measured: static route p50 **41.19 ms** with plain
`axum::serve` vs **0.28 ms** after wrapping the listener so `accept()` sets `nodelay(true)`
(147× difference; `/json` unchanged at 0.16/0.17 ms). Fix for the rewrite: implement
`axum::serve::Listener` over `TcpListener` and call `set_nodelay(true)` in `accept()`
(verified working; ~15 lines). curl never showed the stall (one request per connection), so
only a pooled load client exposes it.

Smaller gotchas: with `route_service("/static/{*path}", ServeDir)` the **full URI path is passed
through**, so the ServeDir root must be the project dir (it was silently 404ing with a
`static/`-suffixed root). maud 0.27's `axum` feature targets axum-core 0.5 = compatible with axum 0.8.

---

## Spike 3 — storage: sqlx on SQLite (WAL) vs Postgres 16

Project: `/tmp/wf-spike-db`. Resolved deps: sqlx 0.9.1 (sqlite, postgres, runtime-tokio + defaults),
tokio 1.54.1, anyhow 1.0.105. **sqlx 0.9.1 requires rustc ≥ 1.94 → built with +1.98.1.**

Schema (identical SQL text on both): `series`, `chapters` (50,000 generated rows across 500 series,
`UNIQUE(series_id, number)`), `read_state` (50,000 rows, ~70% `is_read=1`). BIGINT epoch-micros
timestamps, INTEGER booleans, `INSERT … ON CONFLICT (…) DO UPDATE`, `RETURNING` used everywhere.
SQLite: WAL + `synchronous=NORMAL` + `foreign_keys=ON`, pool max=1. Postgres 16 in a throwaway
container on `--network host` bound to `127.0.0.1:55432` (note: with host networking `-p` is
ignored; pass `-c port=55432` instead), pool max=4. Placeholders written as `?` and mechanically
rewritten to `$N` for PG — SQL stayed single-source.

Seed: 50k+50k+500 rows — SQLite **119 ms**, Postgres **961 ms** (single tx, 250-500-row chunks).
DB size: sqlite 9.7 MB + 9.8 MB WAL; postgres 18.9 MB total relation.

p50/p95 latency (200 iters for reads, 5×20 pages for feed, 20 iters for the 1000-row upsert):

| benchmark | SQLite p50 | SQLite p95 | Postgres p50 | Postgres p95 |
|---|---|---|---|---|
| (i) unread `COUNT(*) WHERE is_read=0` (15,000) | **290 µs** | 366 µs | 1,136 µs | 1,308 µs |
| (ii) keyset feed `(published_at,id) < (?,?)` JOIN series LIMIT 50 | **63 µs** | 98 µs | 116 µs | 199 µs |
| (iii) library 50 rows + per-series unread (correlated subquery, covering idx) | 4,201 µs | 4,902 µs | 8,666 µs | 9,686 µs |
| (iv) batched 1000-row chapter upsert (500 conflict + 500 new) | **1,223 µs** | 1,290 µs | 11,364 µs | 24,729 µs |
| INSERT..ON CONFLICT..RETURNING via `fetch_one` | 0.08 ms | — | 3.24 ms | — |

Sanity checks passed on both: unread=15,000, feed walk fetched exactly 5,000 rows, library
sum-unread=1,500. Row-value keyset `(a, b) < (?, ?)` with `ORDER BY a DESC, b DESC` works on both
backends with no NULL handling needed (columns are NOT NULL).

Portability gotchas (all reproduced):
- **LIKE case sensitivity**: `WHERE title LIKE '%chapter 0%'` over titles `Chapter 0xx` matched
  **49,000 on SQLite (case-insensitive)** vs **0 on Postgres (case-sensitive)**. Use `lower()` or
  GLOB/ILIKE explicitly; never rely on LIKE semantics.
- **Placeholder syntax**: SQLite wants `?`, Postgres wants `$N`; sqlx does not translate (see below).
- **Duplicate upsert targets in one statement**: PG aborts with `ON CONFLICT DO UPDATE command
  cannot affect row a second time`; SQLite silently processed it. Upsert batches must have unique
  conflict keys.
- **sqlx 0.9 runtime API can't be generic over `DB: Database`** — `Encode<i64>` etc. are per-backend,
  and `AnyPool` does **not** rewrite `?`→`$N` for PG in 0.9 (and `AnyConnectOptions` is URL-only, so
  SQLite pragmas aren't reachable through it). Solution used: one `macro_rules!` body instantiated
  for `Sqlite` and `Postgres` — SQL and logic stay single-source.
- sqlx 0.9 breaking changes met: `query()` takes `impl SqlSafeStr` — dynamic strings (our `?`→`$N`
  rewrite, multi-row VALUES builders) must be wrapped in **`sqlx::AssertSqlSafe(...)`**;
  `PoolOptions` moved to `sqlx::pool::PoolOptions`; **`Transaction` no longer implements `Executor`
  — use `&mut *tx` instead of `&mut tx`**; reqwest-side `rustls-tls` feature renamed to `rustls` /
  `rustls-no-provider` (0.13).
- `RETURNING` + `fetch_one` works on both; SQLite ≥3.35 required (bundled libsqlite3 is fine).
- INTEGER booleans fine on both; Postgres never saw a real `BOOLEAN`.

**Compile-time query checking (`sqlx::query!`)**: verified working against a **live** `DATABASE_URL`
— the same source compiled clean with `sqlite:///…/spike.sqlite3` and with the live Postgres URL
(different compilations; `unread=15000` at runtime). A **negative test** (same query, DB without the
table) produced a compile-time error `no such table: read_state`. Caveats: one compilation checks
exactly one database; changing `DATABASE_URL` alone doesn't trigger re-expansion (needed
`touch`); dual-backend means per-backend macro invocations or per-backend `.sqlx` offline data
(`cargo sqlx prepare`, needs sqlx-cli — not exercised here). Practical call: runtime `query` with
the macro-instantiation trick gives full dual-backend support; `query!` offline checking is
workable but doubles the build plumbing for a two-backend app.

---

## Spike 4 — parsing throughput on real saved bodies

Project: `/tmp/wf-spike-parse`. Resolved deps: scraper 0.29.0, quick-xml 0.42.0, feed-rs 3.1.0,
blake3 1.8.9, memchr 2.8.4, anyhow 1.0.105. Built with rustc 1.92.0 (9.8 s clean).

Inputs (saved by Spike 1): Royal Road fiction page `Mother of Learning` **251,630 B** (109
`tr.chapter-row`, real chapter links present); SpaceBattles forum index RSS **47,982 B** (30 items).
p50 µs per operation (50-200 iters, warm):

| operation | p50 | p95 | throughput |
|---|---|---|---|
| scraper `Html::parse_document` (251 KB HTML) | **2,622 µs** | 2,920 µs | 94 MB/s |
| scraper parse + selectors (title, 109 rows, first chapter link) | 2,657 µs | 2,663 µs | 95 MB/s |
| selector-only walk over pre-parsed doc (109 rows) | **27 µs** | 29 µs | — |
| quick-xml streaming parse of 48 KB RSS (events, 30 items, titles unescaped) | **32 µs** | 34 µs | 1.5 GB/s |
| feed-rs full model parse of same RSS (30 entries) | 282 µs | 292 µs | 167 MB/s |
| blake3 hash, HTML body | **41 µs** | 41 µs | 6.1 GB/s |
| blake3 hash, RSS body | 9 µs | 9 µs | 5.4 GB/s |
| memchr hit (early position) | <1 µs | — | — |
| memchr miss (full 251 KB scan) | **5 µs** | 5 µs | ~50 GB/s |

Sanity: scraper counted 109 chapter rows; quick-xml and feed-rs both found 30 items with correct
first title (`Dungeon Crawler Dresden …`).

Verdict: **the cheap pre-filter wins by 2-3 orders of magnitude** — hash+substring (≤50 µs
combined) vs 2.6 ms full HTML parse. Poll loop should be: blake3 of body vs stored hash → skip;
else `memmem` for a chapter marker → full parse only when changed. Even full parse of every
tracked series once per cycle is trivially cheap at these rates (~2.6 ms per series page).
quick-xml 0.42 API notes: `QName::as_ref()` is `&str` now (compare with string literals),
`local_name().into_inner()`, and `BytesText::unescape()` is gone — use `quick_xml::escape::unescape`.
feed-rs 3.1 handled the SB RSS (namespaced, DC/content/slash modules) without issue.

---

## Spike 5 — UI toolchain check

(a) **wasm targets**: `rustup target list --installed` → aarch64-linux-android,
armv7-linux-androideabi, i686-linux-android, i686-unknown-linux-gnu, x86_64-linux-android,
x86_64-pc-windows-gnu, x86_64-pc-windows-msvc, x86_64-unknown-linux-gnu. **No `wasm32-*` target is
installed.** Nothing was installed (per instructions); `rustup target add wasm32-unknown-unknown`
will be needed before any leptos/yew/wasm build.

(b) **Tailwind v4 without Node**: crates.io has **no usable Tailwind v4 compiler crate** (only
codegen wrappers like tailwindcss-to-rust 0.3.2 / macro helpers / palettes; `tailwindcss-oxide` is
not published as a usable CLI). Official `@tailwindcss/cli` via `pnpm dlx` works without a project:
`pnpm dlx @tailwindcss/cli@latest -i in.css -o out.css --minify` (in.css = `@import "tailwindcss";`)
over a 796 B HTML → **v4.3.5, 9,021 B minified CSS (2,633 B gzipped)** containing the expected
utilities (text-2xl, bg-indigo-600, divide-gray-200, rounded-xl). Warm build time **~140-146 ms**
(incl. pnpm dlx startup); first run 0.8 s incl. package fetch. (A truly Node-free path exists via
the official standalone CLI binary from GitHub releases — same compiler, not separately tested.)

(c) **Preact + @preact/signals + esbuild** in a /tmp scratch pnpm project: `esbuild app.tsx
--bundle --minify --format=esm --jsx=automatic --jsx-import-source=preact` (esbuild 0.28.2,
preact + @preact/signals bundled) → **21,325 B raw, 8,413 B gzipped, ~28 ms**; `tsc --strict` with
`"jsx": "react-jsx", "jsxImportSource": "preact"` type-checks clean.

Verdict: the UI stack works with zero Node-runtime involvement beyond pnpm dlx/one-time installs;
bundle sizes are tiny. For the Rust rewrite, wasm32 target must be added to the toolchain before
starting any frontend work.

---

## Failed / skipped items

- **Spike 1 URL**: `royalroad.com/syndication/feed?rr_id=21220` → 404 (wrong URL form); replaced by
  the real `/syndication/21220` for all reuse/conditional tests. Not a spike failure.
- **SB per-thread threadmarks RSS** → 403 (6 KB body) even with impersonation; forum index RSS used
  for Spike 4 instead. Host itself is NOT blocked (homepage 200 for both clients).
- **RR feed conditional GET**: impossible — the feed sends no ETag/Last-Modified. 304 mechanics
  demonstrated on FFN and on the local axum endpoint instead.
- **No spike failed or was skipped outright.** One environment problem was worked around:
  aws-lc-sys distro bindings lacked ML-KEM symbols → switched reqwest to the ring provider.

## Cleanup state

- Throwaway Postgres container `wf-spike-pg` (postgres:16 on 127.0.0.1:55432): removed at the end
  of the session (`docker rm -f wf-spike-pg`).
- All spike code lives under `/tmp` (`/tmp/wf-spike-http`, `/tmp/wf-spike-web`, `/tmp/wf-spike-db`,
  `/tmp/wf-spike-parse`, `/tmp/wf-spike-ui`, `/tmp/crate-inspect`, `/tmp/wf-spike-http/bodies`);
  nothing was created or modified inside any git repository except this report file.

---

## Addendum — corrections after lead verification (2026-12-11/12)

- **Spike 1's SpaceBattles result covers the homepage only.** Thread pages
  (`/threads/{slug}.{id}/`, `/threadmarks`) return **403 `cf-mitigated: challenge`** to BOTH plain
  reqwest and wreq Chrome-149 impersonation (4/4 requests; no `bbWrapper`). TLS impersonation does
  not pass SB's managed challenge on thread routes. Design consequence: FlareSolverr leaves the
  polling path entirely (threadmarks RSS + `If-None-Match` → 304 needs no browser; FFN needs no
  browser at all) but remains an optional, lazily-used fallback for SB post HTML, with solved
  `cf_clearance` + UA persisted and reused.
- **The "SB threadmarks RSS → 403, path-level rule" finding was a URL error.** The spike requested
  `/threads/worm-complete.291693/threadmarks/rss` (slash — an HTML route, hence the CF challenge).
  The feed is `/threadmarks.rss` (dot). With the correct form the lead measured 60/60 feeds
  returning 200 on a random sample of tracked threads (median 143 ms, ~3.8 KB), plus a 304 on
  conditional re-request. One restricted thread (`worm-complete.291693`) returns an
  application-level 403 XML error to guests — a permission state, not a block.
- **Threadmarks feeds are `cf-cache-status: DYNAMIC`** — not edge-cached — so conditional GET
  reflects origin freshness. The HTTP cache must not honour the feed's `max-age=3600` for polling.
