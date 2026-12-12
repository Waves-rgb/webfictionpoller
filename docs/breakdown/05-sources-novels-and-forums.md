# 05 — Sources: web novels & forums — live protocol breakdown

**Date of live verification:** 2026-12-11 (all probe times UTC evening)
**Purpose:** ground the Rust rewrite's fetching layer in the *current* live behaviour of each source — fewest requests, fewest bytes, lowest latency for change detection, metasearch and chapter fetch.

## 0. Method and environment

- Probe: `curl 8.23.0` (libcurl with nghttp2 **and** ngtcp2/nghttp3 → `--http3` available; `--http2` used by default for all probes). `--compressed`, `-m 20` (45 for one AO3 retry), desktop Chrome 131 User-Agent unless stated otherwise.
- Anonymous GET/HEAD only, no logins, ~12 requests max per host, ≥1 s spacing (AO3: 2 s). On 403/429 the host was noted and probing stopped.
- Re-issued conditional requests with `If-None-Match` / `If-Modified-Since` and recorded 304s.
- Downloads under `/tmp/wfp-probe/data/` (untrusted, only grepped/parsed).
- Every table row below is marked **[V]** = verified live during this session, or **[I]** = inferred (docs, well-known behaviour, or code reading) and not re-verified.

Raw measurement appendix at the end (status / TTFB / total / wire bytes for every probe).

---

## 1. Royal Road (www.royalroad.com)

### What the Go engine assumes (`internal/providers/royalroad.go`)

| Assumption | Where | Detail |
|---|---|---|
| Chrome 131 UA constant | `royalroad.go:17` | `"Mozilla/5.0 … Chrome/131.0.0.0 Safari/537.36"` |
| RSS URL = `/syndication/{fictionID}` (ID = first path segment after `/fiction/`) | `buildRSSURL`, `royalroad.go:211` | `https://www.royalroad.com/syndication/15193` |
| Poll = RSS first, HTML scrape fallback | `PollUpdates` `royalroad.go:198,256` | fallback selectors `#chapters .chapter-row`, `time[datetime]` |
| "304 handling" | `pollRSS` `royalroad.go:230` | checks `StatusNotModified` but **never sends `If-None-Match`/`If-Modified-Since`** — dead code in practice |
| Chapter content `.chapter-content` (fallback `.portlet-body`), title `h1.font-white` | `FetchChapter` `royalroad.go:164-179` | |
| Search = `/fictions/search?page=N&search=Q`, selectors `.fiction-list-item`, `h2 a`, `.star[data-rating]` | `Search` `royalroad.go:296-352` | |
| Browse = `/fictions/{trending|best-rated|popular|latest-updates}?page=N` | `Browse` `royalroad.go:368` | |
| Rate 1 rps, poll 15 min | `Meta()` | |

### Live findings

- **[V] Cloudflare passes a plain curl with a normal UA.** `server: cloudflare`, HTTP/2, brotli, no challenge on any endpoint tried (robots, RSS, fiction page, search). `robots.txt` allows generic crawlers on everything except `/account/`, voting and review pages; it only restricts named AI bots (chapter text: `Disallow: /fiction/*/chapter/` for OAI-SearchBot, Claude-User, Perplexity-User etc.).
- **[V] Syndication RSS** `GET /syndication/15193`: 200, HTTP/2, TTFB 0.18 s, **8.0 KB wire** (brotli; 25.5 KB expanded), `content-type: text/xml`, `cf-cache-status: DYNAMIC`.
  - **[V] Exactly 10 items** (the 10 most recent chapter events; older chapters fall off — for a weekly serial that is 10 weeks of margin).
  - **[V] Fields per item:** `<title>` (story + chapter), `<link>` = `https://www.royalroad.com/fiction/chapter/{chapterID}`, `<guid isPermaLink="false">{chapterID}</guid>`, `<pubDate>` (RFC822, real timestamps), `<description>` = **the chapter HTML itself (full body, not a teaser)** — the guide/chapter text is in the feed.
  - **[V] No conditional GET:** no `ETag`, no `Last-Modified`, `cf-cache-status: DYNAMIC`. Re-request with validators is always a fresh 200. (Go's 304 branch can never fire.)
- **[V] Fiction page:** bare `/fiction/15193` → 302 to slug URL; with slug: 200, **71 KB wire / ~711 KB decompressed**, `cache-control: no-cache, no-store`, `cf-cache-status: DYNAMIC`.
  - **[V] Full chapter table is embedded**: 447 × `<tr class="chapter-row" data-url="/fiction/{id}/{slug}/chapter/{chapterID}/{slug}">` each with `<a>` title and `<time datetime="2017-11-23T15:14:07+00:00">`. Go's `#chapters .chapter-row` + `time[datetime]` selectors still match. ~10x the bytes of RSS for the same signal.
  - `application/ld+json` present (metadata), no `__NEXT_DATA__`.
- **[V] Sitemaps: the hypothesised bulk mechanism does not exist.** `/sitemap.xml` → 404; `/sitemap/fictions.xml` → 404; `/sitemap/fictions/fic1.xml` → 404 (all 404s are app-level "Not Found | Royal Road" pages served through CF in ~0.2 s). `robots.txt` declares no `Sitemap:` line. Web search surfaces only third-party sitemaps. **There is no fictions sitemap; one-request-covers-thousands via sitemap is not possible.**
- **[V] AMP CDN mirror is dead.** `www.royalroad-com.cdn.ampproject.org` no longer holds a valid wildcard certificate (TLS `no alternative certificate subject name` on connect). Google retired the AMP cache; do not use.
- **[V] Search works anonymously**: `GET /fictions/search?page=1&search=wandering+inn` → 200, 0.27 s TTFB, 36.7 KB wire, 20 × `.fiction-list-item` results with `h2.fiction-title` — Go's search selectors plausibly still match (exact inner layout not re-verified).

### Recommended change-detection protocol

1. `GET https://www.royalroad.com/syndication/{id}` — 1 request, ~8 KB wire, ~0.2 s. Diff `guid` (chapter IDs) against the DB; `<pubDate>` gives exact timestamps; item 1's `<description>` already contains the new chapter's HTML, so an unchanged-poll followed by content fetch of *only* the new chapter costs 2 requests.
2. No conditional GET is possible — throttle instead (15-min default is fine; 1 rps rate limit is fine).
3. Fallback if RSS errors: fiction page scrape (verify content-type; 711 KB). Avoid in steady state.
4. Never re-try the AMP mirror or any sitemap path.

**Metasearch:** `GET /fictions/search?page=N&search={q}` [V] (HTML, 20/page). There is no JSON API.
**Content fetch:** `GET /fiction/chapter/{chapterID}` → `.chapter-content` div [I — selectors unchanged per fiction-page structure; chapter page itself not separately probed]. RSS `<description>` is a zero-extra-request alternative for text-only needs.
**Etiquette:** robots.txt restricts named AI bots from chapter text; generic pollers are unaffected [V]. Keep 1 rps.

---

## 2. SpaceBattles (forums.spacebattles.com) — XenForo

### What the Go engine assumes (`internal/providers/xenforo.go`)

| Assumption | Where |
|---|---|
| Threadmarks RSS = `{thread}/threadmarks.rss`, "shows the 20-50 most recent threadmarks", "served from a CDN and are NOT behind Cloudflare" | `buildThreadmarksRSSURL:1035`, comment `pollUpdates:1069` |
| Full sync via `/threadmarks-load-range?category_id=1&min=-1&max=5000` → `/threadmarks` → FlareSolverr | `pollThreadmarksFull:1129-1138` |
| Post content: `/posts/{postID}/` redirect, `article[data-content="post-{id}"]` / `#post-{id}`, body `div.bbWrapper` | `fetchContentDirect:709-813` |
| CF challenge sniffing (`Just a moment...`, `cf-challenge`, `cdn-cgi/challenge`) → FlareSolverr sidecar | `isCloudflareChallenge:894`, `solveViaFlareSolverr:818` |
| Search = `/search/search?keywords=…&type=thread` | `Search:308` |
| Chapter URL canonicalisation to `/posts/{id}/` from `#post-N`, `/post-N`, RSS links | `normalizeChapterURL:964` |
| Rate 0.5 rps, poll 15 min | `Meta()` |

### Live findings

- **[V] Threadmarks RSS is the golden path and it honours conditional GET.**
  `GET /threads/{slug}.{id}/threadmarks.rss`: 200, **3.6 KB wire**, 0.14 s, `content-type: application/rss+xml`, **`cache-control: public, max-age=3600`**, **`etag: "3eea15a37d0129f41566372f86c304bc"`** (stable content hash), `last-modified` present. Re-request with `If-None-Match` → **304, 0 bytes** [V].
  - **[V] Exactly 10 items** (not 20-50). Ordered newest threadmark first.
  - **[V] Item shape:** `<title>` = threadmark label ("Chapter 36"), `<pubDate>`, `<link>` = `/threads/{slug}.{id}/page-2#post-127829187`, **`<guid>` = `https://forums.spacebattles.com/posts/127829187`** (already the canonical post URL the Go code normalises to), `<author>`/`<dc:creator>`, `<category>Threadmarks</category>`, **`<threadmarks:words>` = word count**, `<content:encoded>` = truncated bbWrapper HTML preview (~500 chars with a `…`), `<slash:comments>`.
  - Note: `max-age=3600` means an edge-cached copy up to 1 h old can be served; the ETag/304 still works through it.
- **[V] Forum-wide feeds exist and are cheap:**
  - `GET /forums/-/index.rss` → 200, 27 items (all forums), 11.2 KB wire, `etag` present **but it is a build-timestamp that churns on every post** (`"1797023725"` → `"1797023835"` seconds later) — conditional GET returns 200 again immediately; useless for 304s, still fine as an activity ticker.
  - `GET /forums/18/index.rss` (User Fiction) → 200, 30 items, 11.6 KB wire, same churny ETag. Per-forum feeds are a good pre-filter before touching any thread RSS.
  - **[V] `/whats-new/posts/feed.rss` and `/whats-new/feed.rss` are 404** (XenForo error XML "The requested page could not be found."). What's-new RSS does not exist; use the forum feeds.
- **[V] HTML thread pages are behind a Cloudflare managed challenge for curl:** `GET /threads/…/` → **403**, `cf-mitigated: challenge`, body = "Just a moment…" interstitial (2.9 KB wire). Any `.go` code path that needs thread HTML (threadmarks page, post fetch, metadata, search) is blocked anonymously. FlareSolverr (or a real-browser cookie jar) remains required for HTML.
- **[V] XenForo REST API is explicitly disabled:** `GET /api/index.php?threads/{id}/` and `GET /api/threads/{id}` → **400 `{"errors":[{"code":"api_disabled","message":"The API has been disabled by an administrator."}]}`** (JSON through CF, not challenged). Dead end on SB.
- **[V] Guest search is challenged:** `GET /search/search?...` → 403 `cf-mitigated: challenge`. The Go `Search()` cannot work anonymously on SB without FlareSolverr.
- **[V] HTTP/2 + gzip everywhere; ~0.06-0.25 s latency; dual CF PoPs observed (ATL).**

### Recommended change-detection protocol

1. Steady state: `GET /threads/{slug}.{id}/threadmarks.rss` with stored `If-None-Match` → **304 (0 bytes, ~0.15 s) when unchanged; 200 (~3.5 KB) when changed.** Store new ETag. This is the single cheapest reliable signal on any XenForo board.
2. On 200: parse `<guid>` post IDs (already canonical), titles, pubDates, word counts. 1 extra content fetch only for genuinely new posts.
3. Optional pre-filter for large libraries: per-forum `/forums/{id}/index.rss` (11 KB) or `/-/index.rss`; treat as an activity ticker only (churning ETag).
4. Full chapter list (initial add): the Go `threadmarks-load-range?min=-1&max=5000` trick [I — not live-verified because it needs HTML] still requires defeating CF on SB; via FlareSolverr/cookies, unchanged.
5. RSS cache staleness: `max-age=3600` can hide a just-posted chapter for ≤1 h; acceptable at 15-min poll intervals; force-freshness is not possible without cache-busting (do not).

**Metasearch:** none anonymously [V] — 403 challenge. Via FlareSolverr session, `/search/search?keywords=&type=thread` [I].
**Content fetch:** `/posts/{postID}/` redirect → page HTML (CF-challenged on SB) → `article[data-content=post-{id}] div.bbWrapper` [I — selectors assumed unchanged; HTML path blocked to curl]. Note the RSS `<content:encoded>` gives a ~500-char preview without any extra request [V].
**CF fallback:** unchanged — FlareSolverr / persistent browser cookies. Challenge is `cf-mitigated: challenge` 403, easily detected from headers alone.

---

## 3. Sufficient Velocity (forums.sufficientvelocity.com) — XenForo

Same engine and URLs as SB. Verified differences:

- **[V] `/-/index.rss`** → 200, 30 items, 13.0 KB wire, same churny build-timestamp ETag.
- **[V] Threadmarks RSS** → 200, **10 items**, 4.3 KB wire, **`cache-control: public, max-age=3600`**, stable MD5-style ETag, **304 verified** with `If-None-Match` (0 bytes, 0.14 s). Same item shape as SB (guid `/posts/{id}`, `threadmarks:words`, content preview).
- **[V] Thread HTML is NOT challenged on SV right now:** `GET /threads/{slug}.{id}/` → **200** (105 KB wire, `cache-control: private, no-cache`, `set-cookie: xen_csrf`). A plain curl gets the full thread HTML — **the Go engine could skip FlareSolverr entirely on SV** (its `fetchDocWithFlareSolverr` already tries the direct GET first, so behaviour is correct, but the CF assumption in comments is wrong for SV).
- **[V] REST API disabled** like SB: 400 `api_disabled`.

Protocols identical to SB (threadmarks RSS + 304 first). SV additionally allows a direct HTML fallback (threadmarks page, post page) without FlareSolverr as of this probe.

---

## 4. Questionable Questing (forum.questionablequesting.com) — XenForo

- **[V] No Cloudflare at all.** Server is **Caddy** (`Via: 0.0 Caddy`, `X-Clacks-Overhead: GNU Terry Pratchett`), direct IP 51.81.221.57, **HTTP/1.1** (no h2), gzip. The Go comment "blocked by CAPTCHA or Cloudflare" is wrong about CF; only the app-level guest wall exists.
- **[V] Homepage serves anonymous HTML** (74.7 KB decompressed, 200, "Log in" links) — the wall is per-forum content, not site-wide.
- **[V] Threadmarks RSS for guests: 403** — XenForo app-level XML error `The requested page cannot be represented in this format.` (140 B). Guests cannot read threadmarks; consistent with the Go provider requiring auth/cookies for QQ.
- **[V] REST API exists but demands a key:** `GET /api/index.php?threads/{id}/` → 400 `{"code":"no_api_key_in_request"}` — QQ's XF API is *enabled* but no anonymous access.
- **[I] With valid user cookies everything the XenForo engine does on SB/SV should work; CF detection code will simply never fire here.**

**Change detection:** as SB (threadmarks RSS + 304) but only after cookie auth; RSS for guests is not available [V]. Latency ~0.26-0.34 s; expect HTTP/1.1 (no multiplexing benefit; keep connection reuse).

---

## 5. Archive of Our Own (archiveofourown.org)

### What the Go engine assumes (`internal/providers/ao3.go`)

| Assumption | Where |
|---|---|
| 2 s global min delay, UA `"WebfictionPoller/1.0 (bots@archiveofourown.org)"` | `ao3MinDelay:21`, `ao3Get:55-70` |
| Work polling = full work page scrape `?view_adult=true`; chapter count from `dd.chapters`; chapter select `select#selected_id`; navigate fallback `/works/{id}/navigate` | `pollWork:283`, `pollMultiChapterWork:334-399` |
| Series polling = `li.work.blurb` + `<!--updated_at=UNIX-->` comment regex | `pollSeries:224-281`, `ao3UpdatedRe:19` |
| Search = `/works/search?work_search[query]=…` | `Search:494` |
| Rate 0.5 rps, poll 30 min | `Meta()` |

### Live findings

- **[V] AO3 is behind Cloudflare** (`server: cloudflare`, `cf-cache-status: DYNAMIC`, `alt-svc: h3=":443"`, bot-management cookies `__cf_bm` / `_cfuvid` on every response). No AWSELB header observed on these responses [V for this session; historically present — I].
- **[V] IPv6 connections hang:** two requests over IPv6 produced no bytes within 20 s (`2606:4700:…`, total=20.00 s, TTFB 0). IPv4 works. A Rust client should prefer IPv4 for AO3 or enforce a connect timeout much shorter than 20 s (Go's dialer also stalls here).
- **[V] Extremely slow even when answering:** `GET /tags/Fluff/feed.xml` (IPv4) → 404 after **7.8 s TTFB**. This is the "incredibly slow" complaint, live.
- **[V] Aggressive anti-bot: after 2 requests + 2 timeouts inside ~2 min, `GET /works/search?...` → **429** in 0.19 s with `The bot servers are currently overloaded, please try again later…` (221 B, `content-type: text/plain`).** Per the rules, probing stopped there. Consequences: (a) the search endpoint is the most heavily guarded; (b) back-off windows must be minutes, not 5 s (Go's `doWithRetry` retried 429 after 5 s — far too aggressive for AO3).
- **[V] `/tags/{tag}/feed.xml` does not exist** (404 HTML page). **[I] `/works/{id}/feed.xml` (Atom, latest chapters) and `/series/{id}/feed.xml` are documented AO3 feeds but were not reachable in this session due to the 429 — treat as "likely, verify from a clean IP".**
- **[I] Conditional GET:** Rails apps normally emit ETags; not verifiable this session.
- **[I] Etiquette:** community-documented norm is ≥5 s between requests (AO3 ToS; scraper READMEs state the 5 s delay is ToS compliance). Go's 2 s is below the norm; the 429 we received came *after* 2 s spacing, suggesting even 5 s is near the limit under current bot-load.

### Recommended change-detection protocol

1. Best effort: `GET /works/{id}` + `?view_adult=true` with `If-None-Match` if an ETag is served [I]; else full page (~1 MB HTML for big works) at ≥5 s spacing, 30-60 min interval. Parse `dd.chapters` stat ("n/?") as the change signal — cheapest field.
2. Prefer the Atom work feed `/works/{id}/feed.xml` if it validates (smaller than the work page) — verify ETag/304 once from a clean IP before relying on it.
3. Series: keep the `li.work.blurb` + `<!--updated_at=…-->` regex (cheap extraction, one request).
4. Search: expect 429s; treat as best-effort, cache aggressively, never call per keystroke.
5. On 429: back off ≥5 minutes (Retry-After absent [V]); rotate nothing; do not retry 4×5 s like `http.go` does.

**Content fetch:** `/works/{id}/chapters/{cid}?view_adult=true` → `div.userstuff`, title `.chapter-title` [I — selectors well-known; unverified this session].

---

## 6. FanFiction.net (www.fanfiction.net)

### What the Go engine assumes (`internal/providers/fanfictionnet.go`)

| Assumption | Where |
|---|---|
| **Every request goes through FlareSolverr**, retries ×3, rate 0.05 rps (one solve per ≥20 s, "30-60 s each") | `solve:75`, `Meta():49` |
| Metadata `#profile_top b` / `a` / `.xgray` / `img` | `FetchSeriesMetadata:137-152` |
| Poll = `#chap_select option` (value = chapter number) + `span[data-xutime]` timestamps | `PollUpdates:228-241,245` |
| Content `#storytext`, chapter title from selected `#chap_select option` | `FetchChapter:181-199` |

### Live findings

- **[V] Cloudflare challenge is User-Agent-conditional.** Same URL, same IP, seconds apart:
  - `curl/8.23.0` UA → **403 `cf-mitigated: challenge`** ("Just a moment…").
  - Chrome 131 UA → **200 in 67 ms**, `cf-cache-status: HIT`.
  A plain `curl --compressed` with a desktop Chrome UA reads FFN with **no FlareSolverr whatsoever**.
- **[V] FFN is Cloudflare-cached:** homepage `cache-control: public, max-age=300, age: 185, HIT`; story page `cache-control: public, max-age=3600, HIT`, `last-modified` present, `x-monk` header, brotli, HTTP/2, `alt-svc h3`.
- **[V] Conditional GET works:** repeat GET with `If-Modified-Since: <last-modified>` → **304, 0 bytes, 71 ms**. FFN has no ETag but honours IMS at the CF edge.
- **[V] Legacy DOM intact** (page 65 KB decompressed for a 122-chapter story, 19 KB wire):
  - `<SELECT id=chap_select>` (unquoted attribute, uppercase tag — goquery/cascadia parses it fine) with 244 `<option value=N>`; selected option = current chapter; **Go's `#chap_select option` selector still works**.
  - `#profile_top`, `.xgray` present; **`data-xutime`** epoch spans present (single-quoted — still matches).
  - `#storytext` present; chapter URLs now also exposed as plain `<a href="/s/{id}/{n}/{slug}">` links.
  - `NOARCHIVE` meta; ads/analytics tags; `api/ajax_review.php`, `api/ajax_subs.php`, `login_state_proxy.php` exist (auth-gated; not useful).
- **[V] No lighter JSON endpoint discovered on the page** — the story page *is* the chapter list (and it is small and CF-cached).
- **[I] FFN search:** the new SPA frontend uses internal JSON calls; no stable anonymous JSON search endpoint verified. Existing Go FFN provider has no Search implementation, so nothing breaks.

### Recommended change-detection protocol

1. `GET https://www.fanfiction.net/s/{id}/1/` with Chrome UA + `If-Modified-Since` (store `last-modified`) → **304 unchanged (0 bytes, ~70 ms)** / 200 (~19 KB wire) changed. Diff `#chap_select` option count + `data-xutime` max.
2. **Drop FlareSolverr for FFN.** Only re-introduce if/when CF starts challenging the Chrome UA (detect via `cf-mitigated: challenge` header — one header check, no body sniffing needed).
3. Content: chapter page → `#storytext` inner HTML; title from selected `chap_select` option [V selectors].
4. Staleness caveat: CF caches up to 1 h (`max-age=3600`); a brand-new chapter may lag. Acceptable at 30-min poll.
5. Etiquette: honour `max-age`, keep ≥1 s spacing; FFN has no published API policy [I].

---

## 7. NovelDex (noveldex.io)

**What it is [V]:** a Next.js (App Router) web-novel **and comic** reading platform (translated KR/JP/CN web novels, manhwa/manga/webtoons) behind Cloudflare, with coins/premium chapters, teams, schedules, promotions. It is a reader/hosting platform with an importer model (series carry `source_url`/`source_site`), not primarily an aggregator scraper.

### What the Go engine assumes (`internal/provider/text/noveldex/*.go`)

| Assumption | Where |
|---|---|
| Pages embed `#__NEXT_DATA__` JSON with pageProps | `parse.go:58` `extractNextData`, header comment in `noveldex.go:8-11` |
| Search = `/search?q={q}&page=N` HTML scrape (`a[href*='/series/']` + NEXT_DATA) | `search.go:19` |
| Poll = chapter anchors `a[href*='/chapter/']` + NEXT_DATA keys | `chapters.go:30` |
| Content = `.chapter-content` / `[class*='chapter-content']` / `.prose` / `article` / `main` | `content.go:50` |
| FlareSolverr first when `FLARESOLVERR_URL` set, else direct browser-UA GET | `fetch.go:20-29` |

### Live findings

- **[V] The `#__NEXT_DATA__` parser is dead.** NovelDex is on the **App Router** (`self.__next_f` RSC payload; zero `__NEXT_DATA__` occurrences). `vary: rsc, next-router-state-tree, …`. All NEXT_DATA-based fallbacks in the Go plugin silently produce nothing; only the DOM selectors still have a chance.
- **[V] Chapter text is NOT server-rendered:** chapter page returns 200 with 57.6 KB wire / **344 KB HTML containing "JavaScript is required to view this content"** — the reader hydrates client-side. The Go `FetchChapter` can never find a body in the HTML.
- **[V] Homepage/search/series pages ARE server-rendered HTML** (2.3 MB homepage decompressed!) but chapter lists/metadata are far better obtained from the APIs below.
- **[V] Official public API, keyless: `/api/ai/*`** (advertised in `llms.txt`, explicitly "JSON, to a plain GET with no key"):
  - `GET /api/ai/search?q={query}[&type=NOVEL|COMIC][&limit=]` → 200 JSON `{query, results:[{slug,title,type,author,chapter_count,status,…}], total}` — 1.9 KB for 3 results, 0.31 s. Title/alt-title/author matching.
  - `GET /api/ai/series/{slug}[?chapters=none]` → full metadata: `author, status, type, chapter_count, free/paid/early_access_chapter_count, latest_chapter{number,title,published_at,url,is_free}, last_chapter_at, last_activity, genres, tags, rating, cover…` — **1.1 KB**, 0.21 s. This one small JSON *is* the change-detection endpoint (`last_chapter_at`/`latest_chapter`).
  - `GET /api/ai/series/{slug}/chapters[?limit=100][&number=N]` → paginated chapter list with `number, title, is_free, published_at, url` (447 B for a page; counts+schedule included).
  - Also: `/api/ai/collections`, `/api/ai/genres`, `/api/ai/tags`.
  - Caveats: `cache-control: private, no-cache, no-store` → **no conditional GET**; `x-ratelimit-limit: 240` per window (~1 min; `x-ratelimit-reset` epoch-ms observed) even keyless; CORS `*`.
- **[V] Full REST API v1 exists but is key-gated:** `https://noveldex.io/api/v1/openapi.json` (OpenAPI 3.1, 218 KB wire, v1.11.1) describes 118 paths. `GET /api/v1/search?q=…` without `Authorization: Bearer <ndx_sk_…>` → **401 `AUTH-HEADER-MISSING`**. The v1 API adds: `/releases` (site-wide release feed with `since`, `event`, `series[]` filters, cursor paging, and a documented **`If-None-Match` parameter** → bulk change detection over thousands of tracked series), `/releases/lookup?ids=`, `/series?origin=&sort=`, chapter-by-number with the **sanitized HTML `content` field** (text chapters only), and `source_url`/`source_site` fields on Series. Keys are self-service (staff key via dashboard / team keys via Studio).
- **[V] Cross-source mapping exists but is key-gated:** the public Series schema carries `source_url` + `source_site` (Royal Road etc. imports), and v1 `/search` accepts a **`source_url` filter** ("search the raw link" to find duplicates). The keyless `/api/ai/*` responses do **not** include `source_url`.
- **[V] Cloudflare passes plain curl** (no challenge anywhere; h3 advertised). `robots.txt` disallows `/api/` and `/_next/` for all user-agent groups, but `llms.txt` explicitly permits: catalogue pages and `/api/ai/` open to all crawlers for indexing; **chapter text open to readers but not AI training; paid chapters never served to bots**; no pentesting, no design cloning. A personal tracker reading chapters as a user is squarely in "permitted" territory.
- **[I] URL shapes:** series `/series/novel/{slug}` (also `/series/comic/{slug}`), chapter `/series/{type}/{slug}/chapter/{number}` — matches Go's regex `^/series/(novel|comic)/([^/]+)/chapter/(\d+)` [V regex shape confirmed by llms.txt].

### Recommended protocol

1. **Change detection:** `GET /api/ai/series/{slug}?chapters=none` → 1.1 KB JSON, diff `last_chapter_at` / `latest_chapter.number`. No 304s (no-store) but the payload is tiny.
2. **Search (metasearch):** `GET /api/ai/search?q={q}` [V]. (The richer `q + source_url + updated_since + sort` search is v1/key-gated.)
3. **Chapter list:** `/api/ai/series/{slug}/chapters?limit=100`.
4. **Chapter content:** not available keylessly [V — HTML is client-rendered]. Either mint a v1 API key (operator registers once; `GET /api/v1/series/{slug}/chapters/{number}` returns sanitized HTML) or drive a headless browser. FlareSolverr does **not** help here — there is no challenge; the content simply requires JS.
5. Rate: ≤240 req/min/keyless window; keep ≤4 rps to be safe.

### Gap list vs Go code

- `extractNextData` → dead (App Router). NEXT_DATA probing in `metadata.go`, `chapters.go`, `search.go`, `browse.go` all no-ops.
- Chapter content fetch from HTML → impossible (client-rendered).
- FlareSolverr wiring for NovelDex is pointless — CF does not challenge; the API is the fix.
- The `/api/ai/*` endpoints (search/metadata/chapters) are not used at all and are the cheapest correct paths.
- `MatchURL` requires path prefix `/series/` or `/novel/` — `/api/` links and homepage links will not match; fine.

---

## 8. Dreamy Translations (dreamy-translations.com)

Doc: `docs/dreamy-translations-plugin.md`; engine `internal/provider/text/dreamy/*.go`.

- **[V] All endpoints in the doc still respond** (story `/novel/imc`, chapter `/novel/imc/chapter/0`): 200, Cloudflare fronted but **no challenge** for a browser-UA curl (zstd, HTTP/2, `x-powered-by: Next.js`).
- **[V] Story page:** 24.6 KB wire / 376 KB decompressed; `<h1>` title ("Be Careful When Installing Mods"), `meta[name=description]`, `og:image`, **306 × `a[data-chapter-index]`** anchors, supabase cover preload links — every selector the plugin uses (`h1`, `p:contains('by ') span.font-medium`, meta description, `a[data-chapter-index]`, `p.truncate`) still present.
- **[V] Chapter page:** `article.chapter-content` ×1, `main button.text-2xl` title button ×1, prose `<p>`s present — all content selectors verified.
- **[V] Next.js App Router** (`self.__next_f`, no `__NEXT_DATA__`) — irrelevant to the plugin (it never used NEXT_DATA) but worth noting for future work.
- **[V] No conditional GET:** `cache-control: private, no-cache, no-store`, no ETag/Last-Modified; re-request always 200 (~25 KB wire, ~0.57 s TTFB — slowish origin).
- **[V] Supabase REST requires a key:** `GET https://supabase.dreamy-translations.com/rest/v1/` → 401 `{"message":"No API key found in request"}` (Kong). The anon key quoted in the doc authenticates but table names remain unknown (doc's phase-2 note stands).

**Change detection:** unavoidable 1 request ≈ 25 KB wire (story page, chapter anchors). Hourly cadence as configured is right. **Search:** none exists [I]. **Content:** chapter page selectors verified [V]. **Premium chapters:** interstitial logic unchanged [I].

---

## 9. Additional sources — feasibility survey

| Source | Live probe | Findings | Feasibility |
|---|---|---|---|
| **Scribble Hub** (scribblehub.com) | `GET /robots.txt` [V] | **403 `cf-mitigated: challenge`** — *interactive* CF challenge even with desktop Chrome UA and even on robots.txt. curl cannot pass at all. RSS endpoints exist behind the wall [I]. | **Low without a browser.** FlareSolverr-class solution required; may still fail interactive challenges. |
| **Webnovel** (webnovel.com) | `GET /` [V] | 200 for plain Chrome-UA curl on CF (no challenge on homepage, 25 KB). Qidian-owned; APIs exist internally (`/api/…` variants) but are token-gated [I]. Chapter content heavily obfuscated/font-encoded [I]. | **Medium-low.** Homepage passes, but no public API; scraping is adversarial. |
| **Wattpad** (wattpad.com) | `GET /` [V] | **200, no Cloudflare** (AWS IP 52.84.150.61), 16 KB homepage. Official API exists (`api.wattpad.com`, API-key program) [I]; legacy `apiv2` endpoints historically token-gated [I]. | **Medium.** No CF wall; the official API is the right path (needs a key). RSS per story exists [I]. |
| **Inkitt** (inkitt.com) | `GET /` [V] | 200 via CF, Next.js (`__next_f`), 199 KB homepage. Public JSON API not found on homepage links [V-negative]; app-like SPA. | **Low-medium.** No documented public API; scraping SPA payload. |
| **Novel Updates** (novelupdates.com) | `GET /robots.txt` [V] | **403 `cf-mitigated: challenge`** (managed challenge) even on robots.txt. NU is XenForo-based; its series-database pages are the classic meta-index (maps novels → translation/RR/FFN sources) [I] — exactly the cross-source mapping that would help metasearch, but it is behind the challenge. | **Low for curl; Medium via FlareSolverr.** High *value* if a browser path exists. |
| **(bonus) MangaDex** | not probed (already a provider in repo) | Has a first-class public JSON API with auth token flow — the model example of a cheap source [I]. | **High** (existing). |
| **(bonus) FicHub** (fichub.net) | not probed | Community service exposing EPUB/JSON exports of RR/SB/AO3/etc. via a single API; useful as an off-site content-fetch fallback [I]. | **Medium.** |

---

## 10. Synthesis — the fastest reliable protocols

### Change detection per site (steady state)

| Site | Protocol (ordered) | Cond. GET | Unchanged cost | Changed cost | Poll cadence |
|---|---|---|---|---|---|
| Royal Road | `GET /syndication/{id}`; diff guids | **No** | ~8 KB / 0.2 s | same + 1 content fetch | 15 m |
| SpaceBattles | `GET /threads/{id}/threadmarks.rss` + `If-None-Match` | **Yes → 304 [V]** | **0 B / 0.15 s** | ~3.5 KB (+ content fetch) | 15 m |
| Sufficient Velocity | same as SB | **Yes → 304 [V]** | 0 B / 0.14 s | ~4.3 KB | 15 m |
| QQ (authed) | same as SB with cookies | Yes on SB/SV [I for QQ] | ~0 B | ~4 KB | 15 m |
| AO3 | `GET /works/{id}?view_adult=true` (+IMS if ETag [I]) | Unverified | ~0.3-1 MB / 5-8 s (!) | same | 30-60 m, ≥5 s spacing |
| FanFiction.net | `GET /s/{id}/1/` + `If-Modified-Since`, Chrome UA | **Yes → 304 [V]** | **0 B / 0.07 s** | ~19 KB | 30 m |
| NovelDex | `GET /api/ai/series/{slug}?chapters=none` | No (no-store) | ~1.1 KB / 0.21 s | same (+chapters call) | 30 m |
| Dreamy | `GET /novel/{slug}` story page | No (no-store) | ~25 KB / 0.57 s | same (+ content) | 1 h |

### Bulk tricks that work

1. **XenForo threadmarks ETag/304** — the only true free-when-unchanged signal in this ecosystem (SB/SV verified).
2. **Forum-wide `/forums/{id}/index.rss` feeds** — 11-13 KB covering every recent thread on the board; usable as a "has anything I track moved?" pre-filter before issuing per-thread 304 probes. (ETags churn; don't bother with validators here.)
3. **NovelDex `/releases` feed (key-gated)** — site-wide release stream with `since` + `series[]` filters and If-None-Match; one request can cover thousands of tracked series if a v1 key is minted. The hypothesised Royal Road sitemap equivalent **does not exist** [V: all sitemap paths 404, no Sitemap in robots.txt].
4. **FFN + Chrome UA** — CF edge caches pages and serves 304s; polling costs ~0 bytes. A shared CF-cleared UA is worth more than any browser solve.
5. **Royal Road RSS `<description>` contains the full chapter HTML** — for text-only archives the new chapter can come from the poll response itself (zero extra request).
6. **XenForo RSS `<guid>` is already the canonical `/posts/{id}` URL** — Go's `normalizeChapterURL` work is only needed for `#post-N`-style links.

### Broken vs the Go code's assumptions

| Go assumption | Reality |
|---|---|
| RR RSS may return 304 | Never sends validators; RR serves none [V]. Dead branch. |
| RR sitemap tree `/sitemap/fictions/ficN.xml` (task hypothesis) | 404; no sitemap at all [V]. |
| AMP CDN mirror for RR | TLS cert invalid — decommissioned [V]. |
| XenForo threadmarks RSS "20-50 items" | Exactly 10 [V on SB+SV]. |
| "RSS not behind Cloudflare" (comment) | RSS *is* served through CF but not challenged; HTML *is* challenged on SB [V]. SV HTML currently not challenged [V]. QQ has no CF at all (Caddy) [V]. |
| QQ blocked by "CAPTCHA or Cloudflare" | No CF; app-level guest wall only [V]. FlareSolverr useless for QQ. |
| SB/SV/QQ REST API 401/403 | SB/SV: 400 `api_disabled`; QQ: 400 `no_api_key_in_request` [V]. |
| FFN requires FlareSolverr per request | Chrome UA passes; CF caches; 304 works [V]. FlareSolverr removable. |
| FFN `#chap_select` / `data-xutime` may be gone | Intact (unquoted/single-quoted attrs; goquery fine) [V]. |
| NovelDex `#__NEXT_DATA__` | App Router — no `__NEXT_DATA__`; RSC payload instead [V]. All NEXT_DATA paths dead. |
| NovelDex chapter body in HTML | Client-rendered; "JavaScript is required" [V]. Key-gated v1 API is the only clean content path. |
| AO3 2 s min-delay is enough | 429 "bot servers overloaded" after trivial traffic; community norm 5 s; back-offs must be minutes [V]. IPv6 to AO3 hangs [V]. |
| AO3 tag feeds `/tags/{tag}/feed.xml` | 404 [V]. Work/series Atom feeds still documented [I]. |
| http.go 429 retry (5 s ×4) | OK for RR/XF/FFN/ND; dangerous for AO3 [V]. |

### Cloudflare playbook (per engine)

- Detect via response **header** `cf-mitigated: challenge` (or 403/503 + tiny body), not body sniffing; `x-frame-options`-style header checks are cheaper than reading 4 KB of body (Go currently reads bodies [V-coded]).
- SB (and any future CF'd board): keep FlareSolverr or a persistent cookie jar only for **HTML** paths; never for RSS.
- SV/QQ: skip CF machinery entirely (no challenge / no CF).
- FFN/RR/NovelDex/Dreamy: desktop Chrome UA is sufficient; add `cf-mitigated` detection for drift.
- SH/NU: curl-class clients cannot pass today; if added at all, they need a browser pool and should be treated as best-effort, low-frequency.

### Metasearch endpoints

| Source | Endpoint | Status |
|---|---|---|
| Royal Road | `GET /fictions/search?page=N&search={q}` (HTML, 20/page) | [V] works anonymously |
| SpaceBattles | `/search/search?keywords={q}&type=thread` | [V] 403 challenge anonymously; FlareSolverr session needed |
| Sufficient Velocity | same as SB | [I] (not re-probed) |
| QQ | n/a (login) | [V] |
| AO3 | `GET /works/search?work_search[query]={q}` | [V] 429-prone; treat as slow path |
| FanFiction.net | none stable anonymously | [V-negative] |
| NovelDex | `GET /api/ai/search?q={q}` (JSON) | [V] keyless, fast |
| Dreamy | none | [I] |
| (cross-source) | NovelDex v1 `/search?source_url=…` + Series `source_url`/`source_site` | [I] key-gated |

---

## Appendix — raw probe log (2026-12-11, ATL egress)

```
label                 status  proto  ttfb_s    total_s   wire_B    note
rr-sitemap-index      404     h2     0.198     0.198     6038      /sitemap.xml
rr-robots             200     h2     0.116     0.117     440       cache max-age=3600, cf HIT, etag
rr-rss                200     h2     0.184     0.186     8005      /syndication/15193, 10 items, no validators
rr-fiction            302     h2     0.200     0.200     0         bare id -> slug
rr-fiction-slug       200     h2     0.437     0.680     71071     711 KB decompressed, 447 chapter-rows
rr-sitemap-child1     404     h2     0.223     0.224     6033      /sitemap/fictions/fic1.xml
rr-sitemap-fictions   404     h2     0.200     0.200     6038      /sitemap/fictions.xml
rr-amp-mirror         000     -      -         0.095     0         TLS cert mismatch (decommissioned)
rr-search             200     h2     0.265     0.393     36758     20 results
sb-whatsnew-feed      404     h2     0.154     0.155     130       /whats-new/posts/feed.rss
sb-forum-index-feed   200     h2     0.172     0.172     11183     /forums/-/index.rss, 27 items, churny etag
sb-whatsnew2          404     h2     0.140     0.141     130       /whats-new/feed.rss
sb-uf-feed            200     h2     0.186     0.186     11551     /forums/18/index.rss, 30 items
sb-index-feed-cg      200     h2     0.165     0.165     11051     etag already changed -> 200
sb-threadmarks-rss    200     h2     0.141     0.141     3562      10 items, public max-age=3600, stable etag
sb-tmrss-cg           304     h2     0.153     0.153     0         If-None-Match honoured
sb-thread-html        403     h2     0.056     0.056     2851      cf-mitigated: challenge
sb-api-thread         400     h2     0.145     0.145     132       api_disabled
sb-api-path           400     h2     0.119     0.119     132       api_disabled
sb-search             403     h2     0.105     0.105     2874      cf-mitigated: challenge
sv-index-feed         200     h2     0.255     0.255     13012     30 items
sv-threadmarks-rss    200     h2     0.151     0.151     4255      10 items, etag, public 3600
sv-tmrss-cg           304     h2     0.138     0.138     0         honoured
sv-thread-html        200     h2     0.223     0.278     104976    NO challenge on SV HTML
sv-api                400     h2     0.129     0.129     133       api_disabled
qq-threadmarks-rss    403     h1.1   0.277     0.277     140       app-level "cannot be represented in this format" (guest wall)
qq-home               200     h1.1   0.266     0.343     17212     Caddy, no CF
qq-api                400     h1.1   0.257     0.257     134       no_api_key_in_request
ao3-tag-feed          000     -      -         20.00     0         IPv6 hang
ao3-tag-feed-v4       404     h2     7.809     7.809     2779      /tags/Fluff/feed.xml does not exist
ao3-search            000     -      -         20.00     0         IPv4 but stalled
ao3-search-retry      429     h2     0.188     0.188     221       "bot servers are currently overloaded"
ffn-home (curl UA)    403     h2     0.101     0.101     2616      cf-mitigated: challenge
ffn-home-chrome       200     h2     0.067     0.067     5647      cf HIT, max-age=300
ffn-story             200     h2     0.143     0.144     19161     65 KB decompressed, HIT, max-age=3600, chap_select+storytext+xutime intact
ffn-story-ims         304     h2     0.071     0.071     0         If-Modified-Since honoured
nd-robots             200     h2     0.216     0.216     3060      disallows /api/ for bots; h3 advertised
nd-home               200     h2     0.071     0.443     199394    2.3 MB decompressed, App Router (no __NEXT_DATA__)
nd-openapi            200     h2     0.269     0.447     217933    1.1 MB spec, 118 paths, x-ratelimit 240
nd-api-search         401     h2     0.264     0.264     103       AUTH-HEADER-MISSING (v1 key-gated)
nd-llms-txt           200     h2     0.208     0.209     5260      /api/ai/ documented keyless
nd-ai-search          200     h2     0.313     0.314     1881      JSON results
nd-ai-series          200     h2     0.213     0.214     1112      full metadata + latest_chapter
nd-chapter-html       200     h2     0.077     0.320     57606     344 KB decompressed; "JavaScript is required"
nd-ai-chapters        200     h2     0.239     0.239     447       is_free/published_at list
dy-story              200     h2     0.566     0.567     24623     376 KB decompressed, 306 chapter anchors
dy-chapter            200     h2     0.258     0.379     14742     article.chapter-content + title button present
dy-story-cg           200     h2     0.366     0.367     24772     no validators -> always 200
dy-supabase-root      401     h2     0.648     0.648     45        Kong: No API key found
sh-robots             403     h2     0.118     0.118     2744      interactive challenge
wn-home               200     h2     0.164     0.165     24966     CF passes
nu-robots             403     h2     0.171     0.171     2691      managed challenge
wp-home               200     h2     0.153     0.165     16015     AWS, no CF
inkitt-home           200     h2     0.215     0.306     199168    Next.js on CF
```

Probe environment: `curl 8.23.0` (nghttp2 + ngtcp2/nghttp3 → `--http3` supported), Chrome/131 UA, `--compressed`, HTTP/2 forced. Scratch data in `/tmp/wfp-probe/data/`.

---

## Addendum — lead verification pass (2026-12-11/12, same egress IP)

Corrections and confirmations made directly by the lead after the survey, to be treated as
authoritative where they differ from the body above.

1. **Threadmarks RSS is NOT edge-cached by Cloudflare.** `cf-cache-status: DYNAMIC` on both SB
   and SV threadmarks feeds despite `cache-control: public, max-age=3600`. Conditional GET
   therefore gives true freshness: 304 in ~130–150 ms with 0 bytes. The "≤1 h staleness" worry in
   §2/§10 does not apply. Consequence for the client: a shared cache that honoured `max-age=3600`
   *would* introduce that staleness — list polls must be `CacheMode::Revalidate` (always send the
   validators; the cache only supplies the body on 304), never freshness-based.
2. **Guest readability of the tracked library: 60/60.** A random sample of 60 threads from the
   legacy `data/data.db` snapshot (53 SpaceBattles, 7 Sufficient Velocity; 584 tracked in total)
   was polled once each at the current app's rate (0.5 rps, 1 concurrent): **60 × 200**,
   `application/rss+xml`, no `cf-mitigated`. TTFB p50 143 ms, p90 185 ms, p99 1976 ms (one
   outlier). Mean body 3,818 B, max 4,795 B; mean 9.3 items per feed (556 threadmarks total).
3. **Per-thread application-level 403 exists.** `GET /threads/worm-complete.291693/threadmarks.rss`
   → **403, 139 B, `application/rss+xml`, `cf-cache-status: DYNAMIC`, no `cf-mitigated`**, body
   `<errors><error>The requested page cannot be represented in this format.</error></errors>`.
   That is XenForo refusing the format for a guest on a restricted thread (same error string as QQ
   guests), not Cloudflare. Engines must classify it as `Restricted` (needs login cookies), not as
   a challenge and not as a transient failure.
4. **URL form matters.** `/threads/{slug}.{id}/threadmarks/rss` (slash) is a different route and is
   CF-challenged HTML (403 `cf-mitigated: challenge`, "Just a moment…"). Only
   `/threads/{slug}.{id}/threadmarks.rss` (dot) is the feed.
5. **SpaceBattles thread HTML is a managed challenge for TLS impersonation too.** Tested with
   reqwest 0.13.5 (rustls, Chrome UA) and wreq 0.16.5 (Chrome 149 emulation, cookie store) on a
   tracked thread page and its `/threadmarks` page: **403 `cf-mitigated: challenge` for all four
   requests**, "Just a moment…" interstitial, no `bbWrapper` in either body. Conclusion: polling
   (RSS) needs no browser; reading SB post HTML (`/posts/{id}/`) and the threadmarks page still
   need a real browser session — FlareSolverr (optional) or user-supplied `cf_clearance` cookies,
   reused across requests instead of re-solved per request. The spike report's "SB passes
   impersonation" (08 §Spike 1) was measured on the **homepage** only and does not extend to
   thread pages.
