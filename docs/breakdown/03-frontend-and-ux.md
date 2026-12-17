# 03 — Web Frontend & UX Breakdown (source-verified)

Read-only analysis of the Go web UI of `webfictionpoller` as it exists today, to drive a
ground-up Rust rewrite. Everything below is **verified from source** unless marked *(inference)*.

Scope read in full:
- `internal/handlers/templates/*.html` — 20 files (19 templates + `head.html` partial), ~3,200 lines
- `internal/handlers/templates.go`, `internal/static/*` (static.go, sw.js, manifest.webmanifest, app.css), `input.css`, `tailwind.config.js`, `package.json`
- `internal/handlers/{handlers,series_handlers,reader_handlers,comic_handlers,archive_handlers,sources_handlers,admin_handlers,plugins_handlers,token_handlers,import_export_handlers,discover_handlers,update,sync_handlers}.go`
- `cmd/main.go` (routes, CSP, caching), `GUI_REVIEW.md`, `ATSU_REWORK.md` (Wave 2D), `internal/plugin/textutil.go`
- Spot-checks: `internal/handlers/store_reader.go`, `store_chapters.go`, `store_series.go`, `internal/worker/archiver.go`, `internal/providers/royalroad.go`, `internal/provider/text/dreamy/dreamy.go`, `internal/comics/mangadex.go`

Stack: Go `html/template` rendered by chi, vendored htmx 1.x + Alpine 3.x, one compiled Tailwind 3 CSS file, per-page vanilla JS. Auth = scs session cookie, CSRF = nosurf, POSTs from JS carry `X-CSRF-Token` injected by a global inline script.

---

## 1. Page inventory (route → template → data → interactions → endpoints)

Global shared pieces:

- `head.html:1-10` `head_assets` partial: htmx `<script>`, inline CSRF bootstrap
  (`var _csrf=...` + `htmx:configRequest` header injection, head.html:6), Alpine (defer),
  `app.css?v=<commit>`, `boot_js`.
- `head.html:12-35` `boot_js`: (a) **version takeover** — polls `/api/v1/meta` every 60 s and
  `location.reload()` on `build_version` mismatch; (b) SW registration on `load` (HTTPS or localhost only).
- `nav.html:1-234`: top nav. Contains ~150 lines of **inline JS**: rating widget
  (`ratingColor/ratingApplyStyle/ratingInput/ratingSync/ratingDown/ratingUp/ratingSaveFromEl`, nav.html:5-156),
  a document-level click handler that swaps the rating `<span>` for a number `<input>` (nav.html:71-108),
  global IMG error hiding (nav.html:70), and `startPoll` (nav.html:119-149).
  Desktop nav: Discover, Comics, Add (+), Poll-now (spinner + progress "n/m"), Settings dropdown (Alpine).
  Settings dropdown links: Version & Updates, Import OPML, Export OPML, Export Backup, Plugins,
  Library & OPDS, API Tokens, Logs, Logout (POST form w/ CSRF). Mobile: hamburger (`sm:hidden`)
  duplicating all links (nav.html:212-233). Note `accent == primary` so the "gradient" logo
  (`from-primary to-accent`, nav.html:159) renders flat red — verified `tailwind.config.js:14-15`.

### 1.1 `GET /` → `dashboard.html` (495 lines) — Dashboard
Data given (series_handlers.go:17-81): `TimeGroups` (50 latest chapters grouped by day, `groupByDay`
templates.go:118-145), `AllSeries` (**every** series, no pagination), `RatingDist` (101 buckets),
`Stats` {total, active, unread}, `SortBy`, `UnreadOnly`, `SeriesSort`, `HasMoreTime`, `TimePage`.

Interactions:
- Alpine root (`dashboard.html:208-210`): `view` time|series persisted to `localStorage('dashView')`;
  client-side filter input hides rows by `data-st` substring match (150 ms debounce, inline style);
  `sortBy`/`unreadOnly` persisted and **watched → `location.href` change = full page reload**
  (dashboard.html:266-267).
- Head inline script re-applies saved sort/unread from localStorage via `location.replace`
  before first paint (dashboard.html:17).
- Time view: day-grouped rows; row click → `/reader/{seriesID}?chapter={id}`; per-row buttons:
  rating −/+ (desktop only, `hidden sm:flex`), "open at source" (`openExt`), mark-read (`markCheck`),
  HH:MM timestamp. Unread = amber left bar; read = dimmed + badge grayed (dashboard.html:273-313).
- Infinite scroll: sentinel `hx-get="/api/chapters/time?page=N&sort=&unread="` `hx-trigger="intersect once"`
  `hx-swap="outerHTML"` (dashboard.html:320-323) → returns `time_page_partial`.
- Series view: rating-distribution histogram (inline `style` heights + `ratingHue` template func);
  **mobile cards** and **desktop 10-column table** duplicating all controls:
  status `<select hx-post="/api/series/{id}/status" hx-include="this">` (active/binge/hiatus/dropped),
  Archive on/off toggle button (`hx-vals` archive=true/false), Sources link, Sync icon,
  Read link, Delete (hx-confirm). Delete/status responses set `HX-Redirect: /` → **full page reload**
  (series_handlers.go:302, 342).
- "Mark All Read": `hx-post /api/read-all hx-confirm` → `HX-Redirect /` (reader_handlers.go:62-69).
- Context menu: right-click on any time-view row opens custom menu (dashboard.html:105-202):
  mark read, mark story read, open at source, open in reader, sync story, drop story, delete story.
  Drop/delete use native `confirm()` then `location.href='/'`.
- Per-series "Sync" button: `fetch /api/series/{id}/sync` → modal dialog (`sync-result`) with
  inserted/total or error (dashboard.html:64-103).
- Endpoints called from this page: `POST /api/chapters/{id}/read`, `POST /api/series/{id}/rating`,
  `POST /api/series/{id}/status`, `POST /api/series/{id}/archive`, `POST /api/series/{id}/delete`,
  `POST /api/series/{id}/read-all`, `POST /api/read-all`, `POST /api/series/{id}/sync`,
  `GET /api/chapters/time`, `POST /api/poll` + `GET /api/poll/progress` (nav).

**Bug (verified):** `time_page_partial.html` rows call the **old** JS signatures —
`openExt({{.ID}}, '{{.URL}}')` (line 39) vs current `openExt(e, id, url)` (dashboard.html:47) and
`markCheck(this, {{.ID}})` (line 43) vs `markCheck(e, btn, id)` (dashboard.html:40). So on every
infinite-scroll-loaded page: "open at source" throws (`e.stopPropagation` on a number) and
"mark read" POSTs to `/api/chapters/undefined/read` and never updates the row.
Also the partial's rating span emits `{{ratingStyle ...}}class=` with no space (line 34) — a parse-error-but-tolerated attribute join.

**Dead code (verified):** `GET /api/chapters/{id}/preview` (main.go:273,
series_handlers.go:114-169) renders `chapter_preview.html`, which calls `toggleFullReader()` —
a function that exists nowhere — and no template or JS ever requests the endpoint.

### 1.2 `GET /series/add` → `add_series.html`
Form `hx-post /series/add` with `url` input; supported-provider chips rendered server-side
(add_series.html:26-32). Button disabled + "Adding..." during flight (htmx:beforeRequest,
add_series.html:91-95); on completion, JSON parsed from XHR into a **modal dialog**
(Series Added / Error, with "View Library" and "Add Another" buttons).
Failure mode: if the server replies with a non-JSON error page (e.g. plain-text 500),
`JSON.parse(xhr.responseText)` throws inside `showAddResult` and no dialog appears (add_series.html:62).
Server side: `AddSeries` (series_handlers.go:194-278) matches provider by URL, fetches metadata
**synchronously** (may take seconds; FlareSolverr-backed providers longer), saves series, then
**kicks chapter discovery into a goroutine** and immediately returns
`{"success":true,"title":...,"chapters":<always 0>}` — `chapterCount` is declared at line 237 and
never updated. The dialog therefore always reads "added with 0 chapters".

### 1.3 `GET /discover` → `discover.html`
Provider badges (only text providers implementing `SeriesSearcher`, discover_handlers.go:14-36);
clicking a badge just switches the local `activeProvider` JS var and clears results (discover.html:69-80).
Search: form `onsubmit=discoverSearch` → `GET /api/discover/search?provider=&q=` (JSON),
results rendered by **string-concatenation into `innerHTML`** with manual `escHtml` (discover.html:96-117).
Result card: cover, title, author, star-emoji rating, 300-char summary, ≤8 tags, "Add to Library".
Add: `POST /series/add` (url=source_url) → on success **native `alert()`** "Added: Title (0 chapters)"
(same zero-count bug), on failure `alert('Error: ...')` (discover.html:141-144).
Card styles are a **local `<style>` block hardcoding emerald-green** `rgba(16,185,129,…)` for the
add button (discover.html:62-63) — off-palette vs the crimson primary used everywhere else.

### 1.4 `GET /comics` → `comic_browse.html` — Comics & Manga
Single-page Alpine app (`comicApp()`, comic_browse.html:163-310) with three client-side tabs:
Library / Search / Series-detail.
- Search tab: input + button → `GET /api/comics/search?q=&page=`; server defaults to the single
  registered comic provider (MangaDex) or 400s with a provider list it never shows
  (comic_handlers.go:88-107). Placeholder text hardcodes "Search manga on MangaDex...".
  Results list: cover (direct `uploads.mangadex.org` URL, mangadex.go:112), genres/status,
  description, per-item Add button with adding/added states. Whole row is clickable to add.
  "Load more..." button appends page+1.
- Add: `POST /api/comics/series` `{source_id, provider_name}` — synchronous
  `MangaDetails` + `ChapterList` round trips (comic_handlers.go:148-171); success flips the row to
  "Added" and reloads the whole library JSON; **errors are swallowed** (catch only resets `adding`,
  no message, comic_browse.html:211-212).
- Library tab: `GET /api/comics/library` → cover grid, `x/y read` under each title.
- Series tab: `GET /api/comics/series/{id}` → details header + chapter list; per-chapter row:
  number, title, page count, downloaded check, **Download** button, per-row download progress
  text ("n/m"), failure ⚠ icon. Chapter row click → `location.href=/comics/read/{id}`.
  Buttons: Refresh (`POST .../refresh`), Mark All Read (`POST .../read-all`), Delete Series
  (`confirm()` + `DELETE /api/comics/series/{id}`).
- Download flow: `POST /api/comics/chapter/{id}/download` (202) → **poll every 1.5 s**
  `GET .../download/status` until state complete/failed (comic_browse.html:286-308).
  A cancel endpoint exists (`POST .../download/cancel`, main.go:331) but **no UI button calls it**.
- The detail response includes `progress_chapter`/`progress_page` (comic_handlers.go:237,246-247)
  — the UI **never reads them**; there is no "continue reading" affordance.
- Cover fallback `/static/placeholder.png` (comic_browse.html:38) — **file does not exist** in
  `internal/static/` (verified ls), and no route serves it.

### 1.5 `GET /comics/read/{id}` → `comic_reader.html` — see §3.

### 1.6 `GET /reader/{id}?chapter=` → `reader.html` — see §2.

### 1.7 `GET /admin/library` → `library.html` — "Library & Archive"
Data: `ArchiveStats`, `ArchiveAll`, placeholder OPDS URL string (series_handlers.go:362-381).
Client Alpine: `GET /api/archive/status` polled **every 10 s forever** + on load;
`GET /api/archive/storage`. Sections: OPDS catalog URL with Copy button; Archiver status
(idle/archiving, current series, n/m progress, last run) + "Run Now"
(`POST /api/archive/run`, feedback only via the next 10 s poll, library.html:57-61);
"Archive All" toggle — `hx-post /api/archive/all` then **`location.reload()`**
(library.html:139); Storage cards (total/chapters/images/count) + per-series rows with
progress bars and **two-click inline confirm** Re-archive / Delete
(`POST /api/series/{id}/archive/re-archive|delete`, library.html:41-56);
"Archive Progress" server-rendered list (per-series archived/total bars).

### 1.8 `GET /series/import` → `import_opml.html`
Two plain multipart forms (full page POSTs): OPML import (`POST /series/import`) and
JSON backup restore (`POST /series/backup`). Server loops synchronously and ends with a
**303 redirect to `/`** — the imported/skipped/unmatched counts are logged server-side only,
never shown (import_export_handlers.go:20-91,155-186). Errors render as bare `http.Error` text pages.
Export links (nav dropdown): `GET /series/export` (OPML download), `GET /series/backup` (JSON download).

### 1.9 `GET /admin/series/{id}/sources` → `sources.html`
Alternate-source manager. Server-rendered list; per-source forms (full-page POST →
`HX-Redirect` back to same page): Make primary, Enable/Disable, Delete (with `confirm()`);
add-source form (provider select + URL + priority number). Shows ok/fail/fails counters and
last error per source (sources.html:40-51). Every action = full page reload
(sources_handlers.go:78,89,103,116). Deleting the only source → 409 text error page.

### 1.10 `GET /admin/plugins` → `plugins.html`
Provider registry browser: per-provider card with favicon, kind badge (text/comic),
go/toml badge, capability chips, auth modes, rate limits, worker metrics, last error,
and a poll-interval override form (`POST /admin/plugins/poll-interval` → `HX-Redirect`,
plugins_handlers.go:70-97 = full reload). Link to `/admin/providers`.

### 1.11 `GET /admin/providers` → `provider_config.html`
Per-provider credential forms (username / password / cookie string) posted via
`hx-post /admin/providers` → `HX-Redirect` back (full reload). Extras: "View" button fetches the
**decrypted password in plaintext** to the browser (`GET /api/providers/password`,
admin_handlers.go:158-188); "Check Auth" button re-submits the form via fetch then calls
`POST /api/providers/check-auth` and shows an inline status chip (provider_config.html:46-85).

### 1.12 `GET /admin/tokens` → `tokens.html`
Token list + create form (full POST re-renders page with `NewTokenPlain` embedded and revealed
once via Alpine; copy button + `alert('Copied')`). Revoke = confirm() + full POST → `HX-Redirect`.

### 1.13 `GET /admin/logs` → `logs.html`
Client fetch `GET /api/logs?lines=500`, client-side filter select (all/error/info filters by
`[ERROR]` substring), colored lines, Refresh button. One-shot fetch; no tailing/autorefresh.

### 1.14 `GET /admin/version` → `version.html`
Server version vs GitHub master commit. Polls `GET /api/version` every 15 s; "Check for Updates"
button; "Update Now" POSTs `/api/version/update` then runs a **1 s log-poll loop**, parses the log
string for "ERROR"/"No restart needed", and if restarting, a nested 3 s poll (up to 60 tries)
waits for the server to disappear and reappear — all inside a giant inline Alpine `@click`
expression (version.html:63-113). Self-update shells out to docker compose (update.go:164-246).

### 1.15 `GET /login` → `login.html`, `GET /setup` → `setup.html`
Standalone forms with hidden CSRF input; login has IP ban middleware (5 fails → 15 min,
main.go:668-677). Error rendered inline. These two pages do NOT load htmx/Alpine (lean).

### 1.16 Partials returned to htmx
- `time_page_partial.html` — infinite-scroll feed page (see bug above).
- `chapter_preview.html` — orphaned (§1.1).
No other partials: all other interactivity is JSON + client DOM, or `HX-Redirect` full reloads.

### 1.17 OPDS (linked from UI, not HTML)
`GET /opds`, `/opds/cover/{id}`, `/opds/epub/{id}`, `/opds/images/{...}`, `/opds/comic/{id}/cbz`
(main.go:201-206) behind Basic-auth/bearer (main.go:760-788). E-readers can consume the library.

---

## 2. Text reader (`/reader/{id}`) in depth

**Opening a chapter.** Entry points: dashboard row link `/?...` → `/reader/{seriesId}?chapter={id}`
(dashboard.html:274), series-view "Read" → `/reader/{id}` (no chapter), ctx-menu "open in reader".
`ReaderPage` (reader_handlers.go:71-95) renders a shell with `Series`, `InitChapterID` (query),
`ReaderSettings` (server JSON). The page then makes **3 sequential client round trips**:
1. `GET /api/reader/{id}/chapters` → full chapter list (id, title, url, published_at, is_read,
   has_content) + `progress_chapter_id` + `scroll_position` (reader_handlers.go:97-143).
2. Load target: explicit `?chapter=` → else saved progress chapter (+saved scroll) → else first
   chapter with `has_content` (reader.html:178-195).
3. `GET /api/reader/chapter/{id}` → JSON `{content, fetching?, premium?, error?, word_count,
   prev_id, next_id}` (reader_handlers.go:145-233).

**How content is loaded — server-cached HTML, NOT client-direct fetch.** The response `content`
field is sanitized HTML stored server-side: the **archiver** fetches chapter bodies via provider
`ContentFetcher`, sanitizes with `bluemonday.UGCPolicy()` at save time (archiver.go:58, handlers.go:17),
and the reader API returns the cached HTML verbatim (reader_handlers.go:180-189).
If not cached: server starts an **async background fetch goroutine** and returns `fetching:true`
immediately (reader_handlers.go:196-232, explicit comment: avoids blocking 10-30 s on
FlareSolverr Cloudflare challenges). The client then **polls with 2/4/8 s exponential backoff,
3 attempts**, showing "Fetching from source site. Retrying in Ns..."; after that a manual
"Retry now" button (reader.html:319-342). If the background fetch fails, the server only logs;
the client keeps polling into the void until attempts run out.
**CORS implications:** there is no client-side cross-origin fetch of chapter content — the browser
only ever talks to same-origin `/api/*` (CSP `connect-src 'self' ...mangadex`, main.go:445), so CORS
is a non-issue for text. However **images inside chapter HTML keep their upstream absolute URLs**
(sanitizer preserves `<img src>`), so the *user's browser* fetches images directly from RoyalRoad et al.,
leaking IP/referrer and breaking on hotlink-protection/mixed-content; CSP `img-src https:` permits all.
The client re-hydrates injected `<img>`s with `loading=lazy decoding=async` (reader.html:359-366).

**Rendering & sanitisation.** Content injected with Alpine `x-html="content"` (reader.html:522) —
XSS safety rests entirely on server-side bluemonday. Styling is a small hand-rolled `.reader-content`
block (paragraph margins, img max-width, headings, blockquote, tables, pre/code, links) in a
per-page `<style>` (reader.html:61-73) — **no Tailwind typography `prose`** (that exists in the
compiled CSS but is only used by the dead chapter_preview partial). Error/premium/no-content
messages are built via an awkward `mkHTML()` helper that string-builds tags from
`String.fromCharCode(60/62)` to survive Go templating (reader.html:9-24).

**Reading settings** (settings side panel, reader.html:416-482):
- Font: 3 choices — Serif (Georgia), Sans (system-ui), Mono (reader.html:145-149).
- Size: 12–32 px step 2 via A−/A+ buttons.
- Theme: 4 CSS-variable themes — dark (#0a0a0a bg), light, warm, sepia (reader.html:29-60).
- Width: 28–64 rem slider.
- Preload next: none / partial ("Next chapter") / full ("Aggressive").
- Persisted to `localStorage('readerSettings')` **and** `PUT /api/reader/settings` on every change
  (reader.html:244-251). Server stores it as **one global settings row** — not per user
  (`settings.key='reader_settings'`, store_reader.go:208-220), so multi-user installs share settings.
- Missing: line-height control (hardcoded `--reader-lh:1.8`), justification, letter-spacing,
  font-weight, custom fonts, per-series overrides.

**Navigation.** Prev/next buttons in header and at article end (`prev_id/next_id` from a single
query, store_reader.go:190-206); keyboard ←/→ (ignored while typing in inputs, reader.html:212-221);
slide-out chapter sidebar lists all chapters with active/read styling; "open at source" external link.
No chapter-number jump, no "scroll to top", no position indicator, no chapter-end "next chapter"
preload banner.

**Mark-as-read.** `POST /api/chapters/{id}/read` is fired **immediately in `loadChapter()`, before
any reading happens** (reader.html:290) — opening a chapter marks it read; there is no unread-on-skip.

**Scroll progress.** Scroll listener debounces 2 s then `POST /api/reader/progress`
(form-encoded series_id/chapter_id/scroll_position) + one save after render (reader.html:196-211,386-395).
Store keeps **one row per series** (chapter_id + raw pixel `scroll_position`, store_reader.go:178-185).
Restore sets `scrollTop = savedScroll` raw pixels (reader.html:354-358) — inaccurate across
font-size/width/viewport changes *(inference on accuracy, verified on mechanism)*. Progress is only
re-fetched when entering without explicit `?chapter=`.

**Preloading.** `maybePrefetchNext()` warms `/api/reader/chapter/{next}` into a promise map
(triggered 3 s after chapter settle, or at ~80 % scroll); navigation reuses the promise
(reader.html:252-277). **Note: `preload:'full'` behaves identically to `partial` for text** —
the mode check only tests `=== 'none'` (reader.html:260); "Aggressive" prefetches nothing more.
Map trimmed to 2 entries.

**Comments.** Toggle button → `GET /api/reader/chapter/{id}/comments` → provider `FetchComments`
(live upstream call, no client timeout); rendered with `x-html` per comment (reader.html:371-385,537-546).
RoyalRoad extracts comments as **plain text** (royalroad.go:82), so injection risk is currently low
but the render path is raw-HTML-capable and unsanitized server-side (dreamy returns nil comments,
dreamy.go:143-146). Errors surface as "No comments found." (misleading).

**Error states.** Upstream failure → `error` string in JSON → red paragraph; premium → amber
"paywalled" notice (reader.html:344-347, reader_handlers.go:166-177); Cloudflare manifests as the
`fetching` retry loop described above; fetch reject → `Error: TypeError...` raw message in the pane
(reader.html:310-314).

**Mobile.** Full-screen layout, header auto-hides on scroll-down (reappears on hover — hover
does not exist on touch; it reappears on scroll-up), sidebar/settings are slide-over panels with
overlay. Rating is absent from the reader. No special touch affordances (no tap-left/right paging).

---

## 3. Comic reader (`/comics/read/{id}`) in depth

Vanilla JS (no Alpine, no htmx), ~350 lines inline (comic_reader.html:54-401).

**Loading.** Page receives `{{.ChapterID}}` only. Full-screen spinner overlay while
`GET /api/comics/chapter/{id}/pages` returns the **manifest**: `{chapter, pages:[{index,url,width,
height,aspect_ratio}], prev_chapter, next_chapter}` (comic_handlers.go:259-369). Pages URLs are
**proxied same-origin** `/comics/page/{cid}/{i}` (comic_handlers.go:280) — the browser never hits
MangaDex directly for pages (covers do go direct). If pages aren't known yet, the server calls the
provider `PageList` inline (blocking) before responding (comic_handlers.go:346-368). Opening the
chapter also immediately POSTs `/api/comics/chapter/{id}/read` (comic_reader.html:191-195).

**Download-then-read vs streaming.** Streaming-first: if page *bytes* aren't in the blob store,
`GET /comics/page/{cid}/{i}` fetches from upstream synchronously, streams to the browser, and
caches in a background goroutine (comic_handlers.go:507-549, including marking the chapter
downloaded once every page is cached). Explicit "Download for offline" runs a tracked job
enumerating pages, skipping already-stored ones (resumable), tolerating per-page failures
(comic_handlers.go:708-757); UI polls status at 1.5 s.

**Aspect-ratio placeholders (zero-CLS).** When width/height are known, each wrapper gets
`aspect-ratio: w/h` and a shimmer block until `onload` fades the image in (comic_reader.html:246-287);
unknown dims get `min-height:60vh`. Missing dims are lazily backfilled by decoding served bytes
(comic_handlers.go:430-444). First 3 pages eager + `fetchpriority=high` on page 0, rest `loading=lazy`.

**Preloading modes** (shared `localStorage['wfp.reader.preload']`): none / partial (next chapter's
first 3 images) / full (all images), triggered 3 s after settle or once all current pages settled
(comic_reader.html:318-342). Plus **adjacent decode warming**: IntersectionObserver asks the
browser to `decode()` loaded-but-undecoded pages k−1..k+2 (comic_reader.html:214-226).
Note the semantic mismatch with the text reader, where "partial" = one chapter JSON and "full" = nothing extra.

**Navigation.** Prev/Next fixed bottom buttons; ←/→ chapter nav, **Esc → back to /comics**;
clickable progress bar scrub-jumps to page floor(pct·n); bars (top title + preload select +
page counter; bottom counter + progress bar) show on scroll/click and auto-hide after 3 s.
No page-by-page mode, no RTL, no fit-width/height toggles, no zoom, no double-spread.

**Progress.** rAF-throttled UI; current page = last image whose top is above 50 % viewport
(comic_reader.html:125-134); `POST /api/comics/progress` JSON `{series_id, chapter_id, page_index}`
rate-limited to 1 per 2 s with trailing timer, flushed with `keepalive` on `visibilitychange`/
`pagehide` (comic_reader.html:147-176,394-397). **Restore is not implemented**: the reader always
opens at page 0; saved `progress_chapter/page` from the series-detail API is unused by the browse
UI — no "continue where you left off" anywhere (verified: no reference in comic_browse.html).

**Errors.** Manifest fetch failure → title bar "Error loading chapter" (comic_reader.html:198-201);
empty pages → "No pages found"; per-page failure → 30 % opacity + alt text.

---

## 4. "Saving" flows, step by step

Legend: RT = HTTP round trips; full reload = entire page re-render.

| Flow | Steps / RT | Optimistic UI? | Success feedback | Failure feedback | Verdict |
|---|---|---|---|---|---|
| **Add series by URL** | 1 POST `/series/add` (metadata fetched synchronously, seconds; FlareSolverr longer) | button disabled only | modal "Series Added — 'X' added with 0 chapters" | modal w/ error; non-JSON errors break the handler (add_series.html:62) | Always-0 chapter count (series_handlers.go:237,276); no progress during long fetches; chapters appear later silently |
| **Add via Discover** | same endpoint, but feedback = native `alert()` | per-card adding/added | `alert('Added: X (0 chapters)')` | `alert('Error: ...')` | jarring alert(); same 0-chapters bug |
| **Add via Comics search** | 1 POST (details+chapters synchronous) | per-item adding/added spinner | row → "Added"; library silently reloads | **none** — catch resets spinner only (comic_browse.html:211) | silent failure; blocking request, no timeout messaging |
| **OPML import** | full form POST, synchronous loop, 303 → `/` | none | none — just lands on dashboard | plain-text error page | no summary of imported/skipped/unmatched (logged only, import_export_handlers.go:89); no async/progress |
| **Backup restore** | same shape | none | none | plain-text error page | same |
| **Mark read (single)** | 1 POST + row dim | **yes** (optimistic dimming + unread decrement) | row dims, amber dot removed | **none** — no rollback, silent | nav bar count drifts if POST fails |
| **Mark story read** | 1 POST; server sets `HX-Redirect:/` | none | **full page reload** | none | heavy-handed; loses scroll/feed page |
| **Mark all read** | 1 POST (hx-confirm) | none | full page reload | none | same |
| **Scroll progress** | debounced POST every ≥2 s | continuous | none (invisible) | none | text reader only saves raw px; comic reader saves page but never restores (§3) |
| **Rating** | 1 POST per step via `htmx.ajax`, sync'd across all widgets for that series | **yes** | colored value updates everywhere | **none** — no `.catch` (nav.html:80-83,150-156) | silent loss on failure; 20×20 px buttons |
| **Archive toggle (dashboard)** | 1 POST `/api/series/{id}/archive` | none | **none** — button label unchanged until reload (dashboard.html:384-385,446-447; archive_handlers.go:14-28 returns empty 200) | none | user cannot tell it worked |
| **Archive for offline (what it triggers)** | toggle only flags the series; the hourly archiver (`worker.Archiver`, main.go:140,386) fetches & sanitizes all flagged chapters in background; "Run Now" on Library page triggers `go archiver.RunOnce()` | — | Library page shows status/progress (10 s polling) | none in dashboard; library page errors only as thrown-then-swallowed | discoverability: nothing on the dashboard explains archive state; un-archive = same toggle (still no feedback); per-series delete/re-archive only on `/admin/library` |
| **Comic chapter download** | 1 POST (202) + 1.5 s status polling | per-row "Starting..." + n/m | row shows ✓ downloaded | ⚠ icon only | no cancel button though endpoint exists; no batch download; no storage cost shown |
| **Manage alternate sources** | each action = full-form POST → `HX-Redirect` same page | none | page reloads | bare 409/400 text page (sources_handlers.go:113) | 3-4 reloads to reorder one series' sources |
| **Delete series** | `confirm()` → POST → `location.href='/'` | none | dashboard reload | none | no undo, no "type name to confirm"; comics variant identical |
| **Status change** | select `hx-post` → `HX-Redirect:/` | none | full reload | none | whole dashboard re-render for one select |
| **Sync story** | 1 POST (RSS `PollUpdates`, **not** FullSync — sync_handlers.go:60) | spinner icon | modal "Sync Complete: N new of M" (M = RSS window only) | modal w/ error | manual sync can't backfill older chapters; async goroutine only on initial add |

Cross-cutting: nearly every destructive or stateful flow mixes metaphors — some optimistic,
some modal, some alert(), some full reload, some silent. There is no toast system, no undo,
no shared pending/finish indicator.

---

## 5. Library / dashboard / feeds

- **Views:** Time view (chapter feed grouped by day, "Today"/"Yesterday" labels) and Series view
  (table/cards), toggled client-side and remembered in localStorage (dashboard.html:208).
- **Sorting:** Time: published vs received (server query, full reload on change, dashboard.html:224-227);
  Series: title/author/provider/rating/status via `?seriesSort=` (full reload, store_series.go:106-117).
- **Filtering:** unread-only toggle (server, full reload); free-text filter is **client-side only**,
  substring over pre-rendered rows (dashboard.html:210).
- **Pagination:** Time view = offset pagination 50/page via htmx infinite scroll
  (store_chapters.go:29-49). Series view = **unpaginated** — renders every series at once.
- **Density:** feed rows are single-line (favicon chip + series chip + title + time + 3 icon buttons);
  series table has 10 columns. No cover images in time view; covers only 8×11 thumbs in series view.
- **Unread state:** amber left bar + white title vs dimmed read rows; global "N unread" counter in
  header (decremented client-side on mark-read). No per-series unread counts on dashboard; comics
  show "x/y read" only.
- **New chapters surfacing:** only via this feed; no notifications (web push or otherwise), no
  "new since last visit" highlighting, no badge anywhere. Dropped/hiatus series silently excluded
  from the feed (`WHERE status IN ('active','binge')`, store_chapters.go:37) — a user who sets
  hiatus stops seeing new chapters with no explanation in UI.
- Separate comic feed: **none** — comics surface only in the Comics tab library grid.

---

## 6. Discover / search / metasearch as it exists

- **Text providers:** badge list of every registered text provider implementing `SeriesSearcher`
  (discover_handlers.go:17-21). **One provider searched per query** — badges are radio, not checkboxes;
  no fan-out, no `page` param even passed by the UI (discover.html:89 omits it).
- **Comic search:** MangaDex only in practice (UI sends no provider; server uses the sole registered
  comic provider or errors invisibly, comic_handlers.go:88-107).
- **Result → tracked:** text results POST `source_url` to the generic add endpoint (same async-
  discovery path); comic results POST `{source_id, provider_name}`.
- **Missing for true metasearch (all verified absent):** parallel fan-out across providers; result
  merging/dedup; linking editions/translations of the same work across sources; provider-scoped
  pagination in UI; "already tracked" badge on results; search-in-library; no result caching or
  recent-searches; no filters (language/status/genre) despite MangaDex API supporting them.

---

## 7. Design-system audit

**Palette (quoted, tailwind.config.js:11-17):**
`background:#2C2C2C`, `surface:#522546` (dark plum), `surfaceHighlight:#88304E` (magenta-plum),
`primary:#F7374F` (crimson), `accent:#F7374F` (**identical to primary**), `muted:#C5C6C7`.
Manifest/SW use the same two anchors (`#2C2C2C`/`#F7374F`).

**Why it looks poor, concretely:**
1. **No accent differentiation** — `accent==primary` makes `btn-accent` a tint of primary and the
   header logo's `bg-gradient-to-r from-primary to-accent` (nav.html:159) a red→red "gradient".
2. **Muddy, clashy surfaces.** Deep-gray background against a saturated plum `surface` and magenta
   `surfaceHighlight` reads as dated glassmorphism-by-template; translucent `glass-panel`
   (`bg-surface/80 backdrop-blur(12px) border-white/5 shadow-glass`, input.css:18-24) stacked over
   a dark gray produces unpredictable perceived colors.
3. **Three competing surface schemes.** Most pages use theme tokens; `import_opml`, `version`,
   `setup` hardcode `bg-neutral-900/border-neutral-800` (import_opml.html:15,37; version.html:30);
   the reader defines its own 4-theme CSS-variable palette (reader.html:29-60); discover.html adds a
   **hardcoded emerald** for its add button (discover.html:62) and comic_browse relies on
   `dark:`-era styling remnants (GUI_REVIEW.md P3a documented this drift; still visible in source).
4. **Washed-out hierarchy.** Text opacity suffixes (`text-muted/60`, `/70`, `/80`,
   `text-neutral-600`) dominate; many labels are `text-xs` (12 px) at 40-60 % opacity on dark
   backgrounds — weak contrast and no clear type scale.
5. **Tiny tap targets.** Rating arrows are `w-5 h-5` = 20 px (dashboard.html:299-302); `.icon-btn`
   28 px (dashboard.html:12); sources/tokens buttons are `text-xs px-2 py-0.5`. Far below 44 px guidance.
6. **No visual identity.** The logo is gradient-clipped text; the only iconography is inline
   copy-pasted heroicon paths (duplicated dozens of times), plus emoji (`⭐` discover.html:105,
   `⚠` plugins.html:68, `✓/⚠` comic rows, `◀▲` entities for rating).
7. **Fonts.** Inter via **Google-Fonts `@import` inside app.css** (input.css:1, compiled into
   app.css first line) — a self-hosted app making a render-blocking third-party request; reader
   uses Georgia/system-ui/monospace.
8. **Component inventory (everything that exists):** glass-panel, glass-header, btn-primary/
   secondary/accent, input-field (defined but **unused/purged** — absent from compiled app.css),
   icon-btn + result-dialog + series-highlight (defined per-page in `<style>`), prose/typography
   plugin classes (used only by dead partial), rating widget (nav-global JS), custom context menu,
   modal dialogs (add/sync), select chips, toggle switch (library), progress bars, histogram.
9. **Layout/responsive:** `sm:` breakpoint everywhere; desktop nav ↔ hamburger duplication of the
   same links; dashboard switches table→cards; per-page max-widths zigzag (6xl/4xl/3xl/5xl/7xl/xl).
   Readers are full-bleed.
10. **Dark/light:** app is dark-only (`darkMode:'class'` configured, never used); light exists only
    inside the reader themes.
11. **Accessibility:** post-GUI_REVIEW state is better (aria-labels on icon buttons, aria-expanded
    on toggles, keyboard rating via tabindex+Enter/Arrows — nav.html:100,109-118), but: contrast
    failures from low-opacity grays; no focus-visible styling; no skip-links; mobile nav doesn't
    manage focus; `x-html` regions are unlabelled; prefers-reduced-motion ignored (spinners,
    shimmer, pulse everywhere).

---

## 8. Frontend performance

**Payloads (uncompressed bytes on disk):** app.css 58,918 B; htmx.min.js 50,917 B;
alpine.min.js 44,758 B → **~154.6 KB raw**, ≈ **40.6 KB brotli** on the wire (ATSU_REWORK.md:104-107:
css 8,804 B, htmx 15,954 B, alpine 15,840 B). Every nav page ships all three; readers ship
app.css (+Alpine for text reader only).

**Inline JavaScript (all CSP `unsafe-inline`):** nav.html ~150 lines; dashboard.html ~190 lines;
reader.html ~400 lines (Alpine state object + helpers); comic_reader.html ~350 lines;
comic_browse.html ~150; discover ~90; provider_config ~85; version.html one ~50-line Alpine
`@click` expression; tokens/logs/add_series 20-60 each. Roughly **1,500+ lines of inline JS** —
uncacheable, unlintable, and the reason CSP keeps `'unsafe-inline'`.
**CSP (quoted, cmd/main.go:440-446):**
```
default-src 'self'; script-src 'self' 'unsafe-inline' 'unsafe-eval' https://static.cloudflareinsights.com;
style-src 'self' 'unsafe-inline' https://fonts.googleapis.com; img-src 'self' data: https:;
font-src 'self' https://fonts.gstatic.com data:; connect-src 'self' https://api.mangadex.org
https://*.mangadex.network; frame-ancestors 'none'
```
`'unsafe-eval'` is kept because vendored htmx calls `eval()` (GUI_REVIEW.md P2c); `connect-src`
mangadex domains and the `uploads.mangadex.org` preconnect (head.html:2-3) exist for direct cover
fetches; `img-src https:` wide open for upstream images.

**Service worker** (sw.js): precaches shell css/js; **cache-first for `/static/*` and
`/comics/page/*`** (immutable, per-build cache name `wfp-shell-<commit>`); navigations network-first
with a generated offline fallback page; never intercepts `/api/` or `/opds/`. Text chapters and
comic manifests are therefore **not** available offline (only previously-seen page bytes).

**PWA manifest:** standalone display, SVG-only icon (data-URI, `sizes: any`), theme #F7374F.

**Caching/versioning:** static assets `?v=<commit>` + `immutable` 1-year + strong sha256 ETag +
pre-rendered brotli/gzip variants (main.go:471-498); HTML `no-cache, must-revalidate`
(htmlCachePolicy main.go:602-620); comic pages immutable with strong ETag
(comic_handlers.go:374-399). Asset story is genuinely good post-ATSU.

**Waterfalls / shifts:**
- Text reader: HTML → chapters JSON → content JSON (3 serial hops) with possible 2/4/8 s retry
  loops before any prose appears; then images fetch direct-from-upstream lazily.
- Comic reader: HTML → manifest (which may itself block on upstream `PageList`) → images via proxy.
  Zero-CLS via aspect-ratio placeholders (good). Bars/pager appear only after manifest.
- Dashboard: one big HTML (50 feed rows + all series + histogram) — no skeleton; images small.
  Series-view covers have fixed boxes; time-view favicons fixed; minimal CLS.
- Comic browse: HTML → library JSON → covers direct from `uploads.mangadex.org` (the preconnect
  helps); missing `placeholder.png` 404s for cover-less items.
- Google Fonts `@import` in app.css adds a serial third-party fetch before first paint on cold loads.
- `startPoll` full-reloads the page when polling finishes (nav.html:144); Archive-All toggle reloads;
  every status/delete/sync-story/OPML import navigates or reloads — **page-reload churn is the
  biggest felt performance problem**, dwarfing byte sizes.

---

## 9. Ranked UX defects & the best-in-class feature checklist

### Ranked defects (worst first; all evidence above)
1. **Feedback chaos / "saving is terrible"**: no toast system; mixes native `alert()` (discover,
   tokens), modals (add/sync), full `HX-Redirect` reloads (status, delete, mark-story-read, mark-all,
   sources, plugins-interval, providers, tokens-revoke), and **completely silent** successes
   (archive toggle returns empty 200 with no UI change — dashboard.html:384,446; comic add failure
   swallowed — comic_browse.html:211; ratings/progress without error paths — nav.html:80).
2. **Comic reader never restores progress** — page/series progress saved but never read back;
   no "continue reading" anywhere (comic_browse.html:224-232,266-268; comic_handlers.go:237,246).
3. **Broken infinite-scroll rows**: time_page_partial.html:39,43 call stale JS signatures →
   "open at source" throws and "mark read" POSTs `/api/chapters/undefined/read`.
4. **Add-series reports "0 chapters" always** (series_handlers.go:237,273-277) and gives no
   progress/async feedback for a multi-second synchronous metadata fetch.
5. **Open-by-accident read marking**: text reader marks chapters read on open (reader.html:290);
   no way to keep unread.
6. **Full-reload culture**: sort/filter/status/sync/subscribe flows all navigate; scroll position
   and infinite-scroll pages lost; localStorage patched over some of it (dashboard.html:17,208).
7. **Discover is single-provider, alert()-driven, with no tracked-state awareness** (§6).
8. **Scroll restore is raw pixels** on text (store_reader.go:178-185) — wrong after setting changes;
   comics have none.
9. **"Aggressive" preload does nothing extra for text** (reader.html:260); mode semantics differ
   between readers (comic: 3 pages vs all).
10. **Silent background fetch failures**: uncached chapters rely on client polling; if the server
    goroutine fails, user sees retry-then-stuck with only a manual retry (reader_handlers.go:196-232).
11. **Visual identity failures**: §7 items 1-6 (accent==primary, plum-on-gray glassmorphism, three
    surface schemes, hardcoded emerald in discover, 20 px tap targets, washed-out text).
12. **Accessibility debt**: contrast, focus, reduced-motion, touch-only gaps (context menu is
    right-click only — mobile loses drop/delete/sync quick actions).
13. **Dead/broken affordances**: unused chapter preview endpoint + `toggleFullReader` (§1.1);
    unused download-cancel; missing `/static/placeholder.png`; unused `input-field` style;
    mobile rating hidden in time view.
14. **Global (not per-user) reader settings row** (store_reader.go:208-220) and localStorage
    last-writer-wins on top.
15. **OPML/backup import gives no outcome summary**; errors as raw text pages.
16. **Comic library has no feed/unread surfacing** in the main dashboard feed; two parallel
    libraries with different paradigms (text dashboard vs comics SPA).

### Feature checklist for the redesign (best-in-class tracker + reader UI)
- **Reader:** per-user/per-series reading profiles (font family + weight + size + line-height +
  justification + margins + width); themes incl. auto (prefers-color-scheme); true position restore
  (percentage/anchor-based, survives font changes); never-auto-mark-read (mark on threshold/scroll
  end or explicit action); visible position indicator + chapter scrubber; keyboard (j/k, n/p,
  b/f marks, s settings, ? help) and tap zones; preload modes with consistent semantics and
  cancellation; offline chapter cache surfaced in UI with sync state; comments sanitized and
  collapsible; no raw `innerHTML` for third-party content.
- **Comic reader:** persisted current page + "continue" everywhere; paged (LTR/RTL) and continuous
  modes; fit-width/fit-height/original + zoom; double-page spread; page preloading with visible
  buffer; per-page retry on failure; same progress semantics as text.
- **Library/organisation:** unified feed for text + comics; per-series unread counts and badges;
  "new since last visit" markers; inbox model (new chapters arrive → triage: read now/queue/archive);
  status incl. hiatus with explicit "paused — won't poll" UI; tags/custom shelves; bulk actions with
  real selection UI; sorting + filtering server-side with URLs; search across library; pagination/
  virtualisation for 1,000+ series; covers in feed.
- **Saving/sync:** one consistent async-job system with toasts, progress, cancel, retry, undo for
  destructive ops (delete/drop), and optimistic UI with rollback; no native alert/confirm; no
  full-page reloads for mutations; form validation inline.
- **Adding/tracking:** paste-URL flow that runs in background with live status ("matching provider →
  fetching metadata → fetching chapters n/m"); metasearch across all providers in parallel with
  merged, deduped results and existing-library badges; edition linking; import/export with results
  summary; per-source health surfaced inline.
- **Offline/PWA:** full offline read of downloaded/archived content (reader routes + content in SW
  cache), download queue manager, storage usage + cleanup, background sync of progress.
- **Notifications:** optional web-push/digest on new chapters per series.
- **Platform:** per-user settings (server-side), themable design tokens, motion + contrast +
  focus-visible + reduced-motion a11y passes, ≥44 px targets, real icon set, no third-party font
  dependency (self-hosted), CSP without `unsafe-inline`/`unsafe-eval` (no framework that evals),
  one shared bundle (or none — consider server-first HTML + minimal islands), single nav model.
