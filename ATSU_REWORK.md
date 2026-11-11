# ATSU_REWORK — Transplanting the atsu.moe performance architecture

**Status: COMPLETE (2026-11-10).** All waves executed, merged to master, full suite green (`go test ./...` = 14 pkgs ok), and verified live on the wire (17-point smoke test: br/gzip negotiation, 304 round-trips on static + API, Server-Timing, immutable assets, meta/version-takeover feed, aggregate + keyset endpoints with real rows, SW interpolation).

**Source model:** reverse-engineering of https://atsu.moe (see `~/Projects/atsumaru-reverse/REPORT.md` + `findings/`).
**Scope:** rework webfiction_poller's internals & architecture for efficiency, responsiveness, reliability — following the atsu.moe model of *choreography, not magic*: one round-trip per screen, keyset pagination, zero-CLS image manifests, immutable caching + version takeover, prefetching the next unit of consumption.

## Terminology mapping (requesting/API conventions)

| atsu.moe convention | webfiction_poller equivalent adopted here |
|---|---|
| `GET /api/manga/page?id=` — fat aggregate (meta + chapters + recs, one round-trip) | `GET /api/v1/library/{id}/page?kind=` — series + full minimal chapter list + sources + read-state, one round-trip |
| `GET /api/read/chapter?mangaId=&chapterId=` → page manifest with `width/height/aspectRatio` | `GET /api/v1/read/chapter/{id}` (comic) → pages with `width/height/aspect_ratio` + prev/next |
| `allChapters` full-list-in-one-response (350 tiny rows) | included in the library page aggregate (`has_more_chapters` always resolvable) |
| Keyset cursor `"<score>_<cuid2>"`, `nextCursor` | `"<unix>__<id>"` over `(published_at, id)` on `GET /api/v1/chapters`; `next_cursor` + `has_more` in response |
| Query param vocabulary: `limit`, `cursor`, `sort`, `page` (random-access lists keep page) | same vocabulary across `/api/v1`; `page` retained for back-compat |
| Server-side humanization (`views: "17.4M"`) | `word_count_label` ("3.4k words"), `published_label` ("2h ago") on chapter DTOs |
| `GET /api` → `{buildVersion, upSince, deploymentSlot}` | `GET /api/v1/meta` → `{build_version, commit, started_at, go_version}`; clients poll + reload on change (version takeover) |
| `max-age=31536000, immutable` on one-URL-one-entry images | comic pages + static assets (URL versioned via `?v=<BuildCommit>`) |
| HTML `no-cache, must-revalidate`; dynamic API uncached but 304-able | same + weak ETag on API GETs (`If-None-Match` → 304) |
| Compression: brotli preferred, gzip fallback, skip <1KB, text types only | `internal/httpx` compress middleware (q-value negotiation) |
| `server-timing: cfOrigin;dur=` on every response | `Server-Timing: app;dur=` middleware |
| Reader settings: PRELOADING `none / partial / full` | same enum persisted in reader settings, drives next-chapter prefetch |
| SW precache + navigation fallback + reload-on-activate | hand-rolled `/sw.js` (~100 lines), cache keyed by build commit |

## Workstreams & waves

Execution is file-disjoint across parallel subagents in isolated git worktrees; waves merge sequentially.

### Wave 1 (parallel)

**1A — `internal/httpx` (new package)**: compress middleware (brotli via andybalholm/brotli + gzip via klauspost/compress, `Accept-Encoding` q-negotiation, skip bodies <1KB, text/html|css|js|json only, `Vary: Accept-Encoding`); weak-ETag/304 response helper for API GETs; `Server-Timing` middleware; shared tuned outbound `http.Client`/`Transport` constructor. Self-contained unit tests.

**1B — API rework (`internal/api/v1` + text store)**: aggregate `GET /library/{id}/page`; keyset `GET /chapters?cursor=&limit=` (+ legacy `page`); `GET /meta`; preformatted labels; OpenAPI update; store N+1 fixes (dashboard `GetSeriesView` emptiness without per-series 30-chapter fetch; `GetTimeView` keyset query); unread-count on partial index.

**1C — comic image pipeline (`internal/database`, `internal/models`, comic store/handlers)**: `comic_pages.width/height` columns (SQLite + PG parity migrations) captured at fetch via `image.DecodeConfig` (+ x/image/webp), lazy backfill on serve; batched chapter upserts; comic library N+1 fix (GROUP BY counts); `/comics/page/*` serving gets strong ETag + `immutable`.

### Wave 2 (parallel, after wave-1 merge)

**2D — frontend choreography (templates + static)**: zero-CLS aspect-ratio placeholders in comic reader (kills the full-chapter spinner); PRELOADING setting (none/partial/full) driving next-chapter manifest+image prefetch in both readers; in-flight promise reuse for text reader (`window.earlyChapter` pattern); throttled progress posts (rAF/IntersectionObserver instead of unthrottled scroll); lazy images in injected chapter HTML; versioned asset URLs `?v=<BuildCommit>`; inline theme/version-takeover boot script; service worker + PWA manifest embedded in `internal/static`.

**2E — wiring**: `cmd/main.go` middleware chain (Server-Timing → Compress → Logger → Recoverer → …), static asset cache policy, `/sw.js` + `/manifest.webmanifest` routes; `GET /api/v1/read/chapter/{id}` comic manifest endpoint (post-1C model); OPDS cover caching; safefetch/providers shared client swap.

### Wave 3 (integration)

Merge, wire SW routes, `go build && go vet && gofmt && go test ./...` green, README + this doc updated, milestone commits.

## Cache policy matrix (adopted)

| Resource | Policy |
|---|---|
| `/static/*` (embedded, `?v=<commit>`) | `public, max-age=31536000, immutable` |
| `/comics/page/{cid}/{i}` | strong ETag `"cp-<cid>-<i>"`, `public, max-age=31536000, immutable` |
| HTML templates | `no-cache, must-revalidate` |
| API GETs | weak ETag (sha256 body prefix), `private, no-cache`, honor `If-None-Match` → 304 |
| OPDS covers | ETag + `max-age=604800` |
| SW | never intercepts `/api/`; SWR for cached pages; network-first navigation w/ offline fallback |

## Explicitly deferred

- HTTP/3/QUIC + `alt-svc` (production sits behind a reverse proxy that terminates TLS)
- Typesense-class full-text local search index
- base62/cuid2 ID re-scheme (breaking, zero payoff for a private deployment)
- Renaming existing DTO fields (iOS client plan consumes them; new fields are additive)

## As-built notes (deviations from the plan worth remembering)

- Cursor tokens are `<unix-nanos>__<chapterID>` (nanos, not secs — same-second truncation provably skipped rows; `datetime()`-wrapped comparison on SQLite because `created_at` is stored naive).
- `GetSeriesView` keeps its `Chapters` field (30 per series) but via ONE window-function query — a test depends on the shape.
- `SaveComicPage` kept its old signature (pinned by the v1 Store interface); dims decode happens inside it; `SaveComicPageWithDims` added for explicit callers. Zero-dim re-saves never clobber captured dims (`CASE WHEN EXCLUDED.width > 0`).
- safefetch's SSRF guard became a RoundTripper on the shared transport — it now also checks every redirect hop (strictly safer than the old dial-time check).
- `/api/v1/meta` is public + `no-store` (version takeover polls it from pre-auth pages).
- sw.js serves with `no-cache` and the `__BUILD_VERSION__` placeholder interpolated to `version.Commit()` per request; cache name `wfp-shell-<commit>`.
- Known accepted wart: `published_label`/`word_count_label` age between requests → ETag churn on `/chapters` (never a *stale* 304; bytes are hashed at write time).
- Pre-existing gofmt drift in 10 untouched files left as-is (baseline state).

## Deployment benchmark (live instance, CT 104 — 2026-11-10)

Old image (ghcr `:latest`, built Oct 27) vs reworked build, same Postgres
(678 series / 32,057 chapters), benchmarked from the LAN with
`scripts/bench.go` (`go run scripts/bench.go -url … -n … -c … [-H …] [-etag …]`).
Two follow-up fixes came out of the first measurement round and are included
in the deployed build: pre-rendered static br/gzip variants (per-request
brotli cost 10–15 ms CPU on cold hits) and a 5-min bcrypt token-verification
cache (bcrypt cost-10 was ~50–100 ms on EVERY authed request — the dominant
API latency, old and new alike).

Authenticated (bearer, warm token cache):

| Endpoint | OLD p50 | NEW p50 | OLD→NEW bytes |
|---|---|---|---|
| `GET /api/v1/library` | 349.5 ms | **41.9 ms** (8.3×) | 202,158 → 38,117 (−81%) |
| `GET /api/v1/unread-count` | 203.8 ms | **0.6 ms** (~340×) | 13 → 13 |
| `GET /api/v1/chapters?page=1` | 253.4 ms | **112.9 ms** (2.2×) | 13,054 → 2,921 (−78%) |
| `GET /api/v1/chapters?cursor=…` (new) | — | 72.1 ms | — → 3,459 |
| `GET /api/v1/chapters?unread=true` | 179.4 ms | **6.6 ms** (~27×) | 292 → 1,095 |
| `GET /api/v1/library` +ETag 304 (new) | — | 14.5 ms | — → **0 bytes** |

Anonymous:

| Endpoint | OLD p50 | NEW p50 | OLD→NEW bytes |
|---|---|---|---|
| `/login` (HTML) | 0.6 ms | 3.7 ms | 1,616 → 572 (−65%) |
| `/static/app.css` | 5.3 ms | **0.9 ms** | 60,747 → 8,804 (−86%) |
| `/static/htmx.min.js` | 4.6 ms | **1.5 ms** | 50,917 → 15,954 (−69%) |
| `/static/alpine.min.js` | 4.2 ms | **1.5 ms** | 44,758 → 15,840 (−65%) |
| `/static/app.css` +ETag 304 (new) | full re-dl | **0.5 ms / 0 bytes** | — |

Notes: `/login` trades ~3 ms of per-request brotli CPU for −65% bytes (real
browsers see this once, then the SW/immutable cache takes over). Remaining
known costs: the chapters-feed JOIN (offset 113 ms / keyset 72 ms — next
candidate: covering index or denormalized series_title on chapters), and
library 304s still regenerate the body before hashing (inherent to body-hash
ETags; validator-ETags on a version counter would skip that).


