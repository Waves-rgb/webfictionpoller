# Breakdown 01 — Fetching Engines and the Polling Pipeline

Read-only technical breakdown of `webfictionpoller` (Go) covering every fetching engine, the HTTP
plumbing, the scheduler/worker pool, ingestion, and the content pipeline. Written as the
specification input for a ground-up Rust rewrite focused on speed, latency and reliability.

Everything below is **verified by reading the code** unless explicitly marked *(inferred)*.
File references are `path:line` relative to the repo root. Line numbers refer to the tree as of
2026-12-11.

---

## 1. Engine inventory

All engines self-register into the process-global `plugin.Default` registry
(`internal/plugin/registry.go:265`). Compiled-in text providers register via `init()` in
`internal/providers/register.go:10-17` and `internal/comics/register.go:6-8`; the two "modern"
text providers register via `init()` in `internal/provider/text/noveldex/noveldex.go:56-61` and
`internal/provider/text/dreamy/dreamy.go:57-61`; TOML providers are loaded at startup from
`data/providers/*.toml` (`cmd/main.go:96-103`, `internal/plugin/declarative.go:121-158`).
The directory does not exist in this checkout, so **zero declarative providers are active**
(verified: `ls data/providers` → absent).

### 1.1 Capability interfaces

Base interface (`internal/plugin/catalog.go:71-76`):

```go
type Provider interface {
    Meta() Meta          // Name, DisplayName, Kind, Homepage, FaviconURL, AuthModes, Rate, PollIntervalDefault
    MatchURL(rawURL string) bool
}
```

Capabilities (`internal/plugin/registry.go`):

| Capability | Interface | Line |
|---|---|---|
| SeriesLister | `FetchSeriesMetadata(rawURL) (models.Series, error)` | registry.go:20-22 |
| Poller | `PollUpdates(series) ([]models.Chapter, error)` | registry.go:27-29 |
| HTMLFetcher (legacy) | `FetchChapterContent(rawURL) (string, error)` | registry.go:32-34 |
| ContentFetcher (canonical) | `FetchChapter(url) (plugin.ChapterContent, error)` | content.go:88-90 |
| CommentFetcher | `FetchComments(rawURL) ([]models.Comment, error)` | registry.go:36-39 |
| SeriesSearcher | `Search(query, page) ([]SeriesSearchResult, error)` | registry.go:62-64 |
| SeriesBrowser | `BrowseCategories() / Browse(category, page)` | registry.go:86-91 |
| Searcher (comic) | `Search(query, page) (*models.MangasPage, error)` | registry.go:42-44 |
| ComicDetailsFetcher | `MangaDetails(sourceID)` | registry.go:94-96 |
| ChapterLister | `ChapterList(sourceID)` | registry.go:99-101 |
| PageLister | `PageList(chapterSourceID)` | registry.go:104-106 |
| CookieAuth | `SetCookies(cookieStr)` | registry.go:109-111 |
| FullSyncer | `FullSync(series)` | registry.go:118-120 |
| LoginAuth | `Login(username, password)` | registry.go:123-125 |
| CredentialSource | `SetCredentialSource(fn)` | registry.go:128-130 |

Legacy adapter: providers implementing only `HTMLFetcher` are wrapped by
`plugin.AsContentFetcher` → `AdaptHTMLFetcher` (`internal/plugin/content.go:101-137`).

There is also the **legacy `providers.Provider` interface**
(`internal/providers/provider.go:8-19`: `Name/MatchURL/FetchSeriesMetadata/PollUpdates/
FetchChapterContent/FetchComments/RequiresAuth/SetCookies/SupportsLogin/Login`). It is the gate
for the worker pool and scheduler (see §5, and the critical §9.10 finding).

### 1.2 Registered engines

| # | Name (data key) | Source file | Kind | Compiled-in? | Capabilities implemented (verified via `registry_integration_test.go:19-32` + code) |
|---|---|---|---|---|---|
| 1 | `royalroad` | internal/providers/royalroad.go | text | yes | legacy Provider; Poller, SeriesLister, HTMLFetcher, ContentFetcher, CommentFetcher, SeriesSearcher, SeriesBrowser |
| 2 | `spacebattles` | internal/providers/xenforo.go (instance `NewSpaceBattlesProvider`, :43-45) | text | yes | legacy; Poller, SeriesLister, HTMLFetcher, ContentFetcher, CommentFetcher, SeriesSearcher, SeriesBrowser, **FullSyncer** (:1049), CookieAuth |
| 3 | `sufficientvelocity` | xenforo.go (:47-49) | text | yes | same as spacebattles |
| 4 | `questionablequesting` | xenforo.go (:51-53), `requires=true` | text | yes | same + LoginAuth, CredentialSource, CookieAuth (Meta AuthModes login+cookies, xenforo.go:90-94) |
| 5 | `fanfictionnet` | internal/providers/fanfictionnet.go | text | yes | legacy; Poller, SeriesLister, HTMLFetcher, ContentFetcher. AuthMode `flaresolverr` (:47) |
| 6 | `ao3` | internal/providers/ao3.go | text | yes | legacy; Poller, SeriesLister, HTMLFetcher, ContentFetcher, SeriesSearcher, SeriesBrowser (FetchComments returns nil, :89-91) |
| 7 | `mangadex` | internal/comics/mangadex.go | comic | yes | Searcher, ComicDetailsFetcher, ChapterLister, PageLister; also legacy `comics.ComicProvider` (SearchManga/MangaDetails/ChapterList/PageList, internal/comics/provider.go:5-12); MatchURL via `plugin.HostMatch(rawURL,"mangadex.org")` (mangadex.go:41-43, forward-compat only) |
| 8 | `noveldex` | internal/provider/text/noveldex/ | text | yes | Provider, SeriesLister, Poller, ContentFetcher, SeriesSearcher, SeriesBrowser (compile-time asserts noveldex.go:108-115). **Does NOT implement legacy providers.Provider** |
| 9 | `dreamytranslations` | internal/provider/text/dreamy/ | text | yes | Provider, SeriesLister, Poller, ContentFetcher, CommentFetcher (asserts dreamy.go:149-155). **Does NOT implement legacy providers.Provider** |
| 10 | declarative TOML | internal/plugin/declarative.go / declarative_impl.go | text | **TOML-defined** | Provider, Poller, SeriesLister, HTMLFetcher, CommentFetcher (asserts declarative_impl.go:280-286). No search/auth/comments by design. **Does NOT implement legacy providers.Provider** |

### 1.3 URL matching (exact code, not regex except where noted)

There are **no regex-based host matchers**; matching is host equality/suffix plus, for two
providers, path prefix checks. Exact expressions:

- royalroad (`royalroad.go:46-53`):
  ```go
  host == "royalroad.com" || host == "www.royalroad.com" || strings.HasSuffix(host, ".royalroad.com")
  ```
- XenForo family (`xenforo.go:98-104`): `u.Host == p.domain || strings.HasSuffix(u.Host, "."+p.domain)`
  with domains `forums.spacebattles.com`, `forums.sufficientvelocity.com`, `forum.questionablequesting.com`.
- fanfictionnet (`fanfictionnet.go:54-61`): `host == "fanfiction.net" || host == "www.fanfiction.net" || strings.HasSuffix(host, ".fanfiction.net")`
- ao3 (`ao3.go:72-79`): `host == "archiveofourown.org" || host == "www.archiveofourown.org"`
- mangadex (`mangadex.go:41-43`): `plugin.HostMatch(rawURL, "mangadex.org")` — host equals or is a subdomain (`registry.go:250-261`)
- noveldex (`noveldex.go:79-90`): `plugin.HostMatch(rawURL, "noveldex.io")` AND path has prefix `/series/` or `/novel/`.
  Chapter URL regex: `chapterPathRe = ^/series/(novel|comic)/([^/]+)/chapter/(\d+)` (`noveldex.go:47`)
- dreamytranslations (`dreamy.go:76-88`): `plugin.HostMatch(rawURL, "dreamy-translations.com")` AND path prefix `/novel/`.
  Slug regex: `slugRe = ^/novel/([^/?#]+)/?(?:chapter/([^/?#]+))?/?$` (`dreamy.go:49`)
- declarative (`declarative_impl.go:54-59`): `HostMatch(rawURL, spec.Hostname())` where hostname is parsed from `homepage`.

`Registry.ByURL` returns the **first registered match** (registration order =
`init()` order: royalroad, spacebattles, sufficientvelocity, questionablequesting, fanfictionnet,
ao3, mangadex, noveldex, dreamy, then TOML) — `registry.go:195-205`.

### 1.4 Per-engine Meta (rate + default poll interval)

| Engine | RateSpec (rps / burst / concurrency) | PollIntervalDefault | AuthModes | Source |
|---|---|---|---|---|
| royalroad | 1.0 / 2 / 1 | 15m | none | royalroad.go:33-44 |
| xenforo (all 3) | 0.5 / 1 / 1 | 15m | none (SB, SV); login+cookies (QQ) | xenforo.go:71-96 |
| fanfictionnet | **0.05 / 1 / 1** (1 solve per 20 s ceiling) | 30m | flaresolverr | fanfictionnet.go:40-52 |
| ao3 | 0.5 / 1 / 1 | 30m | none | ao3.go:42-53 |
| mangadex | 5.0 / 10 / 2 | 1h | none | mangadex.go:25-36 |
| noveldex | 0.5 / 1 / 1 | 30m | flaresolverr | noveldex.go:63-77 |
| dreamytranslations | 0.5 / 1 / 1 | 1h | none | dreamy.go:63-74 |
| declarative | from TOML `[rate]`, else **default token bucket 1/1/1** (pool.go:117-121); Meta.Rate passes TOML values through, zero → pool default | TOML `poll.interval` or unset → global | none | declarative.go:37-39, declarative_impl.go:33-52, pool.go:117-121 |

---

## 2. Wire protocol per engine

Shared request plumbing first, because every engine builds on it:

- `providers.doGet/doWithRetry` (`internal/providers/http.go:16-81`): GET, header `User-Agent`
  only (no Accept/Accept-Language), shared tuned transport injected by `outbound()`
  (http.go:24-31). Retry policy: up to 3 retries (4 attempts); backoff
  `(500ms + rand(0..1000ms)) * 2^attempt`; retry on transport error, HTTP ≥ 500, and HTTP 429
  (429 sleeps `Retry-After` parsed as seconds — `time.ParseDuration(ra + "s")` — default 5 s if
  unparseable/HTTP-date; log line in `data/logs/app.log` shows real 2m0s sleeps for
  `threadmarks.rss`). 4xx other than 429 returns immediately.
- `safefetch.Get` (`internal/safefetch/client.go:80-87`): GET with the same Chrome UA, 15 s
  client timeout, SSRF-guarded transport (§4.3). Used by dreamy, noveldex-direct, declarative,
  archiver images, OPDS covers.
- `comics.doGet` (`internal/comics/provider.go:14-21`): GET, UA `WebFictionPoller/1.0`, **no
  retry, no rate limiting of its own**.
- FlareSolverr call shape (all users): `POST {FLARESOLVERR_URL|http://flaresolverr:8191}/v1`
  with JSON `{"cmd":"request.get","url":target,"maxTimeout":60000}`; response
  `solution.response` is the rendered HTML. FFN/noveldex retry 3 attempts with 5 s/10 s linear
  backoff (`fanfictionnet.go:84-89`, noveldex fetch.go:81-86); XenForo's `solveViaFlareSolverr`
  makes a **single** attempt (`xenforo.go:818-848`).

### 2.1 royalroad

**(a) Add series** — `FetchSeriesMetadata(url)` (`royalroad.go:101-138`)
1. GET `https://www.royalroad.com/fiction/{id}/{slug}` (1 RT).
2. goquery parse: `.fic-title h1` → title; `.fic-header .author a` → author; first `.description`
   → summary; `.fic-header img` src → cover (protocol-relative `//` → `https:`).
3. Fields → `models.Series{Title, Author, SourceURL, ProviderName, Status:"active", Summary, ImageURL}`.

**(b) Poll** — `PollUpdates` (`royalroad.go:198-209`)
1. Build RSS URL by splitting the source URL on `/`, finding segment `fiction`, taking the next
   segment's leading digits → GET `https://www.royalroad.com/syndication/{fictionID}` (1 RT).
   Unit-tested in `royalroad_test.go:30-55`.
2. Parse with `gofeed` (`pollRSS`, :222-254): every `<item>` → `models.Chapter{Title: item.Title,
   URL: item.Link, PublishedAt: item.PublishedParsed or time.Now()}`. (A `304` branch exists at
   :230-232 but is dead — no conditional headers are ever sent.)
3. On **any** RSS error → fallback `pollScrape` (:256-292): GET the fiction page (1 RT), goquery
   `#chapters .chapter-row` → per row `a` href (prefixed `https://www.royalroad.com` when
   relative) + `time[datetime]` parsed RFC3339 (fallback `time.Now()`).

**(c) Chapter content** — `FetchChapter` (`royalroad.go:152-196`): GET chapter URL (1 RT);
goquery `.chapter-content`, fallback `.portlet-body`; inner HTML → BodyHTML; title from
`h1.font-white` → `h1`; images via `plugin.ExtractImageURLs` (src, fallback data-src, resolved
against the chapter URL — `textutil.go:53-83`); BodyText via `HTMLToText`; WordCount =
`strings.Fields` count.

**(d) Search/Browse** — `Search` GETs
`https://www.royalroad.com/fictions/search?page={n}&search={q}` (:295-353); `Browse` GETs
`https://www.royalroad.com/fictions/{category}?page={n}` (:368-427). Both parse
`.fiction-list-item, .fiction-list .fiction` → title (`h2 a, .fiction-title a`), author
(`.author a`), summary (`.fiction-description, .text`, truncated to 300 chars), `img` cover,
rating from `.star[data-rating]` or `.fiction-meta .stars`, tags `.tags .tag, .fiction-tags .tag`,
status `.fiction-meta .status`. Categories: trending, best-rated, popular, latest-updates (:357-364).

**(e) Covers** — never fetched by RR itself; stored URL only. Fetched on demand by OPDS cover
proxy (`internal/opds/catalog.go:131-176`) or EPUB generation (catalog.go:302-322) via safefetch.

Round trips: add = 1; poll = 1 (RSS) or 2-3 (RSS fail → scrape; each retry can add up to 3 more);
content = 1. All sequential.

### 2.2 xenforo (spacebattles / sufficientvelocity / questionablequesting)

Client: `http.Client{Timeout: 30s, Jar: cookiejar}` (`xenforo.go:55-67`). QQ cookies are loaded
from `provider_configs.cookie_data` at boot (`cmd/main.go:690-736`), or login at boot:
GET `/login/` → scrape `input[name='_xfToken']` → POST `/login/login` form
(`login`,`password`,`_xfToken`,`remember=1`), Content-Type
`application/x-www-form-urlencoded`, success verified by `xf_user` cookie presence
(`xenforo.go:181-248`). Runtime re-login on `errAuthRequired` with a 5-minute cooldown
(`reloginCooldown`, xenforo.go:27, 124-161).

**(a) Add series** (`FetchSeriesMetadata`, xenforo.go:250-303)
1. Normalize the thread URL: strip path segments `unread`, `latest`, `page-N`,
   `threadmarks.rss`; keep only query params `uid`, `auth`, `rss`; drop fragment
   (`normalizeThreadURL`, :987-1019).
2. If URL contains `threadmarks.rss` → GET the RSS (1 RT) and take feed title/description/image
   (:446-486). Otherwise GET the thread page (1 RT) and parse `.p-title-value h1` /
   `h1.p-title-value` (fallback: slug from URL), summary from
   `.threadmarkListing ...` then `meta[property='og:description']`, cover from
   `meta[property='og:image']`.

**(b) Poll** (`pollUpdates`, xenforo.go:1059-1123) — **RSS first by design** (comment at
:1069-1078 explains RSS is CDN-served, not Cloudflare-fronted, ~1 s; threadmarks HTML goes
through FlareSolverr at ~15 s/series and "made the 15-minute poll cycle impossible to complete"):
1. GET `{threadURL}/threadmarks.rss` (1 RT; `buildThreadmarksRSSURL`, :1035-1043).
2. `gofeed` parse → chapters; **each link is canonicalized** by `normalizeChapterURL`
   (:964-985): post ID extracted from fragment `#post-N`, path `/posts/N/`, or path segment
   `post-N` → `{baseURL}/posts/{N}/`. Chapter titles used as-is (no numbering prepend on this
   path).
3. If RSS fails/empty → `pollThreadmarksFull` (:1129-1242): tries, in order,
   `{threadURL}/threadmarks-load-range?category_id=1&min=-1&max=5000`,
   `{threadURL}/threadmarks?category_id=1&min=-1&max=5000`,
   `{threadURL}/threadmarks` — each via `fetchDocWithFlareSolverr` (:1246-1283): plain GET
   first; on 403/503 or CF markers in body (`isCloudflareChallenge`: "Just a moment...",
   `cf-challenge`, `cdn-cgi/challenge`, :894-898) → FlareSolverr. Parses XF2
   `.structItem--threadmark .structItem-title a` (fallback XF1 `.threadmarkList li a,
   .threadmarkListing li a`); time from `time[datetime]` (RFC3339, `2006-01-02T15:04:05-0700`,
   `2006-01-02T15:04:05Z`) falling back to `time[data-time]` unix seconds; **titles get
   `"{n}. "` prepended unless `hasChapterNumber`** (:903-928, checks leading digit, "chapter
   N"/"ch. N"/"part N"/"epilogue"/"prologue"/"interlude", or `N:`/`N.`).
4. `FullSync` (:1049-1057) = same threadmarks parse; used only on series add.

**(c) Chapter content** (`FetchChapter` → `fetchContentDirect`, xenforo.go:500-520, 709-814)
1. post ID from URL; fetch URL rewritten to `{baseURL}/posts/{postID}/` so stale page numbers
   self-heal via redirect (1 RT + redirect).
2. On 403/503 with CF markers → FlareSolverr (1 RT to sidecar, 60 s internal budget) then
   `parseChapterHTML` (:853-892). Non-CF 403 + requiresAuth → `errAuthRequired`.
3. CF markers on a 200 body → FlareSolverr too (:752-764).
4. Auth check for QQ: page contains `input[name='login']` / `a[href*='/login/']` with
   `<title>` containing "Log in" → `errAuthRequired` (:771-777).
5. Post extraction: `article[data-content="post-{id}"]` → `#post-{id}` → `#js-post-{id}`;
   body `div.bbWrapper` → `div.messageContent`; inner HTML.
6. Images re-parsed from the HTML string (`extractContentImages`, :525-531).

**(d) Search/Browse** — Search GETs `{base}/search/search?keywords=..&type=thread&order=relevance&page=N`
(:308-368), parses `.contentRow, .searchResult` (`.contentRow-title a` / `h3 a, h2 a`,
`.username`, `.contentRow-snippet`, `.datetime`), normalizes hits via `normalizeThreadURL`.
Browse maps category → forum id (user-fiction=18, creative-writing=20) and GETs
`{base}/forums/{id}/page-N` (:385-444), parsing `.structItem--thread`. Both wrapped in
`withRelogin` for QQ.

**(e) Comments** (`FetchComments`, xenforo.go:533-607): GET thread URL + `#post-{id}` anchor
(1 RT), parse `article.message` excluding the chapter post itself, body `.message-body
.bbWrapper`, author `.message-name`, date `time[title]`, avatar `.message-avatar img`.

Round trips: add = 1-2; poll = 1 (happy) up to 3 URL attempts × (1 GET + optional
FlareSolverr) + optional re-login (2 RT) when RSS dies; content = 1 (+ redirect + optional
FlareSolverr + optional re-login). All sequential.

### 2.3 fanfictionnet

**Every single upstream interaction goes through FlareSolverr** — there is no direct-fetch path.
`solve()` (`fanfictionnet.go:75-123`): POST to FlareSolverr, 3 attempts, backoff 5 s/10 s,
client timeout 90 s. The 0.05 rps pool limiter exists precisely because "FlareSolverr solves are
expensive (Cloudflare bypass, ~30-60s each)" (Meta comment, :48-49).

**(a) Add** — solve story URL → `#profile_top b` title, `#profile_top a` author,
`#profile_top .xgray` summary, `#profile_top img` cover (protocol-relative/absolute fixups).
**(b) Poll** (`PollUpdates`, :216-277) — solve story URL → `#chap_select option` (value =
chapter number → URL `https://www.fanfiction.net/s/{storyID}/{value}`), plus
`#profile_top span[data-xutime]` unix timestamps: min → chapter[0].PublishedAt, max →
chapters[last].PublishedAt; **middle chapters keep `time.Now()`**. story ID extracted from the
source URL path after `/s/` (:279-287).
**(c) Content** — solve chapter URL → `#storytext` inner HTML; title from
`#chap_select option[selected]` with leading `N. ` stripped when the dot is within the first 6
chars (:194-200); images via ExtractImageURLs.
Round trips: every operation = 1 FlareSolverr solve (which internally launches a headless
browser and can take 30-60 s).

### 2.4 ao3

Client: `http.Client{Timeout: 45s}` (`ao3.go:32-38`), **default transport** (does not use
`outbound()`; `ao3Get` calls `p.client.Do` directly, :64-69 — so no retries either). Global
politeness: a mutex-serialized minimum **2 s** between any two AO3 requests process-wide
(`ao3MinDelay`, ao3.go:21-26, 55-62). UA: `WebfictionPoller/1.0 (bots@archiveofourown.org)`
(:68).

**(a) Add** — `/series/{id}` → `h2.heading`, `dl.series.meta dd a[rel='author']`,
`div.series.meta blockquote.userstuff`, `meta[property='og:image']`; `/works/{id}` →
`h2.title.heading`, `a[rel='author']`, `div.summary.module blockquote.userstuff`. URL cleaned of
`view_adult`/`view_full_work`/`show_comments` first (`cleanURL`, :470-481); fetched with
`?view_adult=true` appended. 1 RT.
**(b) Poll** — series: GET `{sourceURL}?view_adult=true` (1 RT), parse `li.work.blurb` →
`h4.heading a` (work URL + title); date from the HTML comment `<!-- updated_at={unix} -->`
(regex `ao3UpdatedRe`, :19) inside `div.header.module`, else `p.datetime` parsed
`02 Jan 2006`. Work: GET `{sourceURL}?view_adult=true`; read `dd.chapters` stat `N/M`; if ≤1
chapter return single chapter; if `select#selected_id option` present → parse chapter index
DOM `ol#chapter_index li a, div#chapter-index li a` (same page); else second RT to
`{sourceURL}/navigate` parsing `ol.chapter index a, ol.index a, li a[href*='/chapters/']`.
**All AO3 chapter PublishedAt values are `time.Now()`** (:312-317, 349-354, 389-394) — no real
dates for work chapters.
**(c) Content** — GET chapter URL + `?view_adult=true`; `div.userstuff` (fallback
`#chapters div.userstuff`) inner HTML; title `.chapter-title a` → `.chapter-title` →
`.preface .title`.
**(d) Search/Browse** — GET `https://archiveofourown.org/works/search?commit=Search&page=N&
work_search[query]=..` (search) or `work_search[sort_column]=kudos_count|revised_at|created_at`
(browse); parse `li.work.blurb, .search-blurb-result`; canonical URL strips `?query`.
**(e)** Comments: none. Covers: URL only, proxied by OPDS/EPUB paths.

Round trips: add = 1; poll = 1 (series) or 1-2 (work); content = 1. Sequential; all AO3
requests serialized process-wide at ≥2 s apart.

### 2.5 mangadex (comic)

Pure JSON API, UA `WebFictionPoller/1.0`, client timeout 30 s, no retry, no rate limiter of its
own (pool limiter 5 rps applies only if polled through the worker pool — it is not, see §5.6).

- **Search** (`SearchManga`, mangadex.go:52-136): GET
  `https://api.mangadex.org/manga?limit=20&offset={20*(page-1)}&contentRating[]=safe&
  contentRating[]=suggestive&includes[]=cover_art&title={q}` → decode JSON; cover URL built as
  `https://uploads.mangadex.org/covers/{mangaID}/{fileName}.512.jpg`; `SourceURL =
  https://mangadex.org/title/{id}`; status mapped ongoing→active, completed→completed,
  hiatus→hiatus, cancelled→dropped (:326-338); tags joined ", ".
- **Add** (`MangaDetails`, :138-219): GET
  `https://api.mangadex.org/manga/{id}?includes[]=cover_art&includes[]=author&includes[]=artist`.
- **Poll** (`ChapterList`, :221-285): pages of 100, sequential loop until offset ≥ total; GET
  `https://api.mangadex.org/manga/{id}/feed?limit=100&offset={n}&translatedLanguage[]=en&
  order[chapter]=asc&contentRating[]=safe&contentRating[]=suggestive`. Chapters with
  `externalUrl != null` are skipped. Chapter record: `{SourceID: uuid, Title: title|"Ch. "+num,
  ChapterNum, VolumeNum, SourceURL: https://mangadex.org/chapter/{uuid}, Pages, PublishedAt:
  publishAt}`.
- **Pages** (`PageList`, :287-316): GET `https://api.mangadex.org/at-home/server/{chapterUUID}`
  → `baseUrl + "/data/" + hash + "/" + file` per page (the "at-home" aggregator).
- **Cover/images** (`ComicSearchAPI` etc.): cover URLs fetched only when served through OPDS
  cover proxy? — no: OPDS covers are text-series only; comic covers are hot-linked from
  uploads.mangadex.org by the UI. Comic *pages* are fetched by the download path
  (`comicPageClient` = `httpx.NewOutboundClient(30s)`, comic_handlers.go:28) or — on the
  on-demand serve path — by a bare `http.Get(targetURL)` **with no timeout**
  (comic_handlers.go:507).

Round trips: add = 2 (details + full chapter list, N/100 pages); poll = N/100 sequential GETs;
download = 1 (at-home) + P page GETs sequential.

### 2.6 noveldex

Next.js site; fetch strategy `fetchHTML` (`noveldex/fetch.go:20-29`): **if `FLARESOLVERR_URL`
is set, try FlareSolverr first** (3 attempts, 5 s/10 s backoff), fall back to direct
`safefetch.Get`; Cloudflare interstitials → typed `errCloudflare` (parse.go:45-54, markers
include `challenges.cloudflare.com`).

- **Add** (`metadata.go:14-72`): GET series page; parse `#__NEXT_DATA__` JSON
  (parse.go:58-68) probing `props.pageProps.{series|novel|data}` for
  title/name, author/authorName, description/summary/synopsis,
  cover_image/coverImage/cover/thumbnail, status/state; DOM fallbacks: `h1`, `og:title`,
  `<title>` (strip " - NovelDex"), `a[href*="/community"]`/`[class*='author']`,
  meta description, `og:image`, `img[class*='cover']`.
- **Poll** (`chapters.go:16-62`): GET series page; chapters from `__NEXT_DATA__`
  `props.pageProps.{chapters|chapterList|chapter_list|data}` (title/name, number/chapter_number/
  chapterNumber/index, slug+number → `{home}/series/novel/{slug}/chapter/{num}`, url/href);
  supplemented by DOM `a[href*='/chapter/']` filtered through `chapterPathRe`. No PublishedAt
  on the list path. Zero chapters → error "page may be client-side rendered".
- **Content** (`content.go:22-81`): GET chapter page; `__NEXT_DATA__`
  `props.pageProps.{chapter|data}` (title/name; content/body/bodyHTML/html; publishedAt
  RFC3339); DOM fallback `.chapter-content`, `[class*='chapter-content']`, `.prose`,
  `article`, `main`.
- **Search** (`search.go:15-55`): GET `{home}/search?q={q}&page={n}`; `__NEXT_DATA__`
  `props.pageProps.{results|series|novels|data}` + DOM `a[href*='/series/']`.
- **Browse** (`browse.go:27-77`): homepage only, page>1 returns empty; categories popular /
  latest / trending.
Round trips: 1 per operation (+FlareSolverr hop when configured). Sequential.

### 2.7 dreamytranslations

Direct fetch only: `fetchDoc` uses `safefetch.Get` (15 s, browser UA), detects CF on 403/503
snippets and even on a 200 whose `<title>` contains "just a moment" (`dreamy.go:115-141`).
FlareSolverr is *not* wired for this provider (error text tells the operator to set the env var;
dreamy.go:160).

- **Add** (`metadata.go:14-39`): GET `https://dreamy-translations.com/novel/{slug}`; `h1` title;
  author via `h1 ~ p:contains('by ') span` then `p:contains('by ') span.font-medium` (empty is
  accepted); synopsis `meta[name=description]` then `og:description`; cover `og:image` then
  `img[src*='supabase.dreamy-translations.com/storage/v1/object/public/covers']`.
- **Poll** (`chapters.go:22-72`): GET story page; every `a[data-chapter-index]`, dedupe by
  integer index (the "Start Reading" CTA duplicates chapter 0 — fixture has 205 anchors / 204
  unique, dreamy_test.go:162-178); title `p.truncate` else first `span` ("Ch. N"), cleaned by
  `cleanTitle` (strips "Ch. " prefix). **PublishedAt is left zero** (not exposed in list view,
  chapters.go:65-68).
- **Content** (`content.go:27-59`): GET chapter page; title `main button.text-2xl span span` →
  `main .group\/title button span` → `<title>` parsing "... - Chapter N: TITLE - Dreamy
  Translations"; body `article.chapter-content` (fallback `main article`) inner HTML; premium
  paywall detection when article missing: `body:contains("Sign in for Pass")`,
  `a:contains("Sign in for Pass")`, `button:contains("Pass")` → `ChapterContent{Premium:true}`
  (:139-143); images from `article.chapter-content img` deduped, absolutized.
Round trips: 1 per operation. Sequential.

### 2.8 declarative TOML engine

- **Add** (`declarative_impl.go:82-115`): `safefetch.Get(seriesURL)` (status must be 200) and
  applies `series_title_selector`, `series_author_selector`, `series_summary_selector`
  (goquery `.First().Text()`). Title selector must match or add fails.
- **Poll** (:119-239): if `poll.rss_feed_template` configured → `gofeed.NewParser().ParseURL`
  with `{id}` replaced by the last all-numeric path segment of the series URL
  (`seriesSourceID`, :168-196). **gofeed's default client is `&http.Client{}` with no timeout**
  (verified in gofeed@v1.3.0 parser.go:199-204) — hang risk. Else GET series page via safefetch
  and iterate `chapter_list_selector`, reading attr `chapter_url_attribute` (default `href`),
  absolutizing against homepage, optional `chapter_title_selector` for the label.
- **Content** (:245-266): safefetch GET chapter URL, inner HTML of `chapter_content_selector`.
  Not sanitized here — callers sanitize.
- No FullSyncer; no search; no auth; no comments. Rate/interval from TOML.

---

## 3. Conditional fetching and caching

**Outbound (upstream): there is none.**

- No code path sets `If-None-Match` or `If-Modified-Since` on any upstream request (verified
  across providers/, provider/text/, comics/, plugin/, worker/, opds/, handlers/).
- No ETag/Last-Modified from an upstream response is ever persisted. The only `304` handling is
  dead code (`royalroad.go:230-232` checks `StatusNotModified` but nothing sends validators).
- There is no in-memory or on-disk cache of upstream responses of any kind; every poll refetches
  and reparses the full payload. No stale-if-error / stale-while-revalidate anywhere.
- The only process-lifetime caches: `handlers.FaviconCache` (in-memory favicon bytes per
  provider, negative-caching via `misses` map, no TTL — lives until restart,
  `internal/handlers/favicon.go:15-27`) and `download.Tracker` (in-memory job status,
  lost on restart by design, `internal/download/tracker.go:5-8`).

**Inbound (serving our own clients): well-developed, and worth porting.**

- `httpx.WriteJSONCached` — weak ETag `W/"sha256(body)[:16]"` + `If-None-Match` → 304 for JSON
  API responses (`internal/httpx/httpx.go:37-82`).
- Static assets: strong sha256 ETag, pre-rendered brotli-5/gzip variants,
  `Cache-Control: public, max-age=31536000, immutable` (`cmd/main.go:471-498`).
- Comic pages: ETag `"cp-{chapterID}-{pageIndex}"`, immutable 1-year cache,
  304 before touching blob store or upstream (`comic_handlers.go:374-421`).
- OPDS cover: ETag of the *source URL* (so revalidation avoids the upstream refetch),
  max-age 604800 (`opds/catalog.go:150-160`). OPDS chapter images: ETag of stored bytes
  (catalog.go:241-251).
- Response compression middleware: brotli-5 / gzip-4 negotiation with 1 KiB buffering threshold,
  content-type allowlist, Vary handling (`internal/httpx/compress.go`).

---

## 4. HTTP client configuration

### 4.1 Shared transport

`internal/httpx/client.go:11-19`:

```go
&http.Transport{
    Proxy:                 http.ProxyFromEnvironment,
    MaxIdleConns:          100,
    MaxIdleConnsPerHost:   8,
    IdleConnTimeout:       90 * time.Second,
    TLSHandshakeTimeout:   10 * time.Second,
    ExpectContinueTimeout: 1 * time.Second,
    ForceAttemptHTTP2:     true,
}
```

`providers.outbound()` swaps any bare `&http.Client{Timeout: X}` onto this transport, keeping
timeout and cookie jar (`providers/http.go:24-31`). Note `NewOutboundClient` replaces `Jar` with
nil — clients that need cookies (XenForo) carry their own client whose Transport stays nil
(bare default transport, MaxIdleConnsPerHost = 2).

**Clients that bypass the shared transport** (verified): XenForo (`Jar` client, default
transport), AO3 (`ao3Get` uses `p.client.Do` directly with default transport), FFN's
FlareSolverr client, `comics.doGet` clients, favicon fetcher (`http.Client{Timeout: 10s}`,
favicon.go:38), FlareSolverr client in `xenforo.solveViaFlareSolverr`
(`http.Client{Timeout: 90s}`).

### 4.2 Per-engine client matrix

| Engine | Client timeout | Retries / backoff | UA | Cookies | Redirects | Compression sent |
|---|---|---|---|---|---|---|
| royalroad | 30 s | 3 retry, jittered exp (500-1500 ms)·2^n + 429 Retry-After | Chrome/131 Win64 | no | default (≤10) | none (Go transparent gzip only) |
| xenforo ×3 | 30 s | same via doWithRetry; re-login on errAuthRequired (5 min cooldown) | Chrome/131 | cookiejar + operator cookies | default | none |
| fanfictionnet | 90 s (FlareSolverr) | 3 attempts, 5 s/10 s linear | n/a (to FlareSolverr) | held inside FlareSolverr | n/a | n/a |
| ao3 | 45 s | **none** (ao3Get has no retry loop); global ≥2 s spacing | `WebfictionPoller/1.0 (bots@archiveofourown.org)` | no | default | none |
| mangadex | 30 s | **none** | `WebFictionPoller/1.0` | no | default | none |
| noveldex | 90 s (FlareSolverr client); direct via safefetch 15 s | FS 3 attempts linear; **direct path has no retry** | Chrome/131 (safefetch) | no | default | none |
| dreamy | 15 s (safefetch) | **none** | Chrome/131 | no | default | none |
| declarative | safefetch 15 s (scrape); **no timeout** via gofeed `ParseURL` (RSS) | none | Chrome/131 (scrape); gofeed default UA ("gofeed (http://github.com/mmcdole/gofeed)") *(inferred: gofeed default)* | no | default | none |
| archiver images / OPDS cover / EPUB cover | 15 s (safefetch) | none | Chrome/131 | no | default | none |
| comic page download | 30 s (`comicPageClient`) | none | none set (Go default "") — `fetchAndCacheComicPage` builds a bare request with no UA (comic_handlers.go:867-890) | no | default | none |
| comic page on-demand serve | **none** (`http.Get`, comic_handlers.go:507) | none | Go default | no | default | none |

Note: outbound requests never send `Accept-Encoding` explicitly, so Go's transport adds
`gzip` automatically and transparent-decompresses; brotli upstream responses are never
requested.

### 4.3 safefetch SSRF guard (`internal/safefetch/client.go`)

Blocks (verified :29-78):
- requests whose URL has no host;
- any resolved IP that is loopback, link-local unicast/multicast, IPv4 `10/8`,
  `172.16/12`, `192.168/16`, `127/8`, `0/8`; IPv6 `IsPrivate()`;
- literal-IP hosts are checked directly, hostnames resolved via `net.DefaultResolver.LookupIPAddr`
  and **all** resolved addresses must be public;
- each redirect hop passes through the guard again (guard wraps the RoundTripper).

Allows: everything else on the public internet. Known gaps: DNS-rebinding TOCTOU (guard
resolves, then transport re-resolves when dialing — the comment at :24-28 acknowledges the
dial re-resolves); non-16-bit-block IPv4-mapped forms rely on `net.IP.IsPrivate`; no
port restrictions; no re-check after each individual redirect target's *DNS* beyond the
RoundTrip guard (it does cover them). No cookie jar, no auth headers, 15 s timeout.

### 4.4 FlareSolverr invocation points and cost

| Trigger | Site | Where | Cost |
|---|---|---|---|
| Chapter content fetch hits CF (403/503 + markers, or markers in a 200 body) | xenforo | xenforo.go:728-744, 752-764 | 1 solve, up to 60 s internal + 90 s client; single attempt |
| Threadmarks fallback URLs (poll full-sync) | xenforo | xenforo.go:1246-1283 | 1 solve per URL attempt; up to 3 attempts × 3 URLs |
| **Every** metadata/poll/content fetch | fanfictionnet | fanfictionnet.go:75-123 | 1 solve per operation, 30-60 s typical, 3 attempts |
| Every fetch when `FLARESOLVERR_URL` set (falling back to direct on error) | noveldex | noveldex/fetch.go:20-29 | 1 solve per operation |
| Never | dreamy, declarative, RR, AO3, MangaDex | — | — |

FlareSolverr sessions/cookies are never recycled back into the provider clients (`return
result.Solution.Response` only; cookies in the FS response are ignored) — every solve pays the
full challenge cost again.

---

## 5. Scheduler / worker pool

### 5.1 Process topology at startup (`cmd/main.go`)

1. Providers self-register; TOML providers loaded (main.go:93-103).
2. `providerList := registryTextProviders()` — **filters `plugin.Default.ByKind(KindText)` to
   providers that also implement the legacy `providers.Provider` interface**, logging and
   skipping the rest (main.go:424-437). Verified consequence: `noveldex`, `dreamytranslations`,
   and every declarative provider are **excluded from the worker pool** (they lack
   `Name()`, `FetchChapterContent(string) (string, error)`, `RequiresAuth`, etc.).
3. `worker.NewWorkerPool(4, providerList, onChapters)` — **4 worker goroutines**, job channel
   buffered 1000 (`pool.go:181-213`); `onChapters` = `store.InsertChapters` (main.go:123-128).
4. Credentials loaded per provider; QQ login at boot attempted with decrypted password
   (main.go:690-736).
5. `scheduler` goroutine (main.go:366-367), `comicScheduler` goroutine
   (`COMIC_POLL_INTERVAL` default 1h, main.go:372-379), `archiver.Run`
   (`ARCHIVE_INTERVAL` default 1h, main.go:381-386).

### 5.2 Text scheduler (`cmd/main.go:862-1004`)

- **Startup: `runPoll(ctx, force=true)` runs immediately** (main.go:901-903) → every active
  series of every pooled provider is queued at once. Real-world evidence:
  `data/logs/app.log:4` — `[scheduler] polling 601 series` at boot (older build's wording;
  current code logs `queued %d series across %d providers`, main.go:1001-1003). The log shows
  the whole run took ~5 min 15 s (23:33:23 → 23:38:43, shutdown mid-run), with SpaceBattles
  `threadmarks.rss` requests already receiving **429s with `Retry-After: 2m0s`**
  (app.log tail, 9 occurrences of 429).
- Then a ticker fires every **1 minute** (`wakeIntervalFor` returns `floor`=1 m unconditionally,
  main.go:893-899).
- Interval resolution per provider (main.go:920-938): settings key `poll_interval:<name>` →
  `plugin.Meta.PollIntervalDefault` → global `POLL_INTERVAL` (default `15m`, main.go:52).
- `providerDue` (main.go:943-952) keeps `lastPoll` in a **memory-only map**: a restart resets it,
  and the force-boot poll re-fires everything regardless.
- Per wake: `GetAllActiveSeries()` (1 query), bucket by provider, skip whole providers whose
  interval hasn't elapsed; for each due series run `ActiveSourcesForPoll(seriesID)`
  (**1 query per series per cycle**, main.go:993-996) and `Submit(Job{Series, Provider, Sources})`.
- No prioritization: submission order is Go map iteration over providers (random); jobs are
  FIFO through the 1000-slot channel.
- **Queue overflow drops jobs silently** with an error log (`pool.Submit`, pool.go:223-229).
- **`StartPoll` is only called on the manual paths** (`SubmitAll`, `PollNow`) — scheduler-driven
  cycles never set `pollActive`, so `GET /api/poll/progress` only tracks manual polls
  (pool.go:499-530; sync_handlers.go:28).

### 5.3 Worker pool mechanics (`internal/worker/pool.go`)

- 4 workers pull jobs; each job: acquire provider token-bucket token (seeded full burst;
  refill ticker period `1s/rate`, floor 10 ms; pool.go:117-156), acquire provider concurrency
  semaphore, sleep **jitter 200-1000 ms** (pool.go:292-297), then poll with a
  **90 s context** (single-source, pool.go:299) or **5 min context** (multi-source, pool.go:318).
- `pollOne` prefers a context-aware `PollUpdatesCtx` if implemented; none of the current
  providers implement it, so **provider calls ignore the context entirely** (pool.go:414-422)
  — the 90 s/5 min budget is unenforceable.
- Multi-source path: iterate `job.Sources` in order (`is_primary DESC, priority ASC, id ASC`,
  store_sources.go:78-91); first success wins and dispatches `onChapters`; failures recorded
  per source (`RecordSourceOK`/`RecordSourceFail`, store_sources.go:216-234); after the job,
  `AutoPromoteIfFailing(seriesID, threshold)` runs when threshold > 0 (pool.go:404-409).
- `AUTO_PROMOTE_THRESHOLD` default **10** consecutive primary failures before the healthiest
  alternate (lowest consecutive_fails, then priority) is promoted (main.go:174-178;
  store_sources.go:242-280).
- Metrics per provider (atomics; pool.go:38-68, 425-441): `LastPollAt, LastErrorAt, LastError,
  LastChapterCount, TotalPolls, TotalErrors, TotalChapters`, exposed via the plugins page and
  `MetricsSnapshots()`.

### 5.4 Manual poll paths

- `POST /api/poll` → `PollNow`: list all active series, submit each, `StartPoll(count)`
  (sync_handlers.go:13-31). Same legacy-interface filter applies (dreamy/noveldex skipped
  silently).
- `POST /api/series/{id}/sync` → `SyncSeriesNow`: synchronous `PollUpdates` + `InsertChapters`
  in the HTTP handler (sync_handlers.go:39-78). Uses `h.pool.GetProvider` → returns
  "provider not found" for dreamy/noveldex. No timeout on the request (provider client timeout
  only), so a QQ FlareSolverr path can hold the request ~minutes.
- `POST /api/archive/run` → `archiver.RunOnce()` in a goroutine (archive_handlers.go:126-133).

### 5.5 Archiver (`internal/worker/archiver.go`)

- `Run(ctx, interval)` executes one cycle immediately at boot, then ticks
  (ARCHIVE_INTERVAL default 1h). Single-flight via buffered chan (`mu chan struct{}`, :55-61).
- Scope: `archive_all` setting true → all active series; else `archive=TRUE` series only.
- Per series: `GetChaptersNeedingContent` (content_html empty AND not premium,
  store_archive.go:126-146); per chapter: `waitForSiteRateLimit` = **minimum 10 s since the last
  request to the same provider + 0-5 s jitter** (:92-107) → ~≤6 chapters/minute/provider;
  `plugin.AsContentFetcher(provider).FetchChapter(ch.URL)`; download images
  (provider list preferred, regex `(?i)src=["']([^"']+)["']` fallback, :21, 200-276);
  sanitize `bluemonday.UGCPolicy()+AllowImages`; `SaveChapterContent` (gzip);
  `SetChapterWordCount`; `UpdateChapterTitle` when provider returned a better title;
  `MarkChapterPremium` for paywalled.
- `ArchiverStatus` is read/written without a mutex (data race; benign-ish but real).

### 5.6 Comic scheduler (`cmd/main.go:1010-1066`)

- Own ticker (default 1 h). **Runs in its own goroutine, serially**, calling
  `store.RefreshComicChapters` per series — this bypasses the worker pool, so MangaDex's
  `Rate 5 rps/burst 10/conc 2` from Meta is **never applied to polling** (limiters are built
  only from `providerList`, pool.go:191-205, and MangaDex isn't in it).
- Each refresh = full paginated `ChapterList` (100/page, sequential) + `UpsertComicChapters`.

### 5.7 FullSync vs RSS poll distinction

- Series add (any provider): `AddSeries` handler fetches metadata synchronously, inserts the
  series, then **asynchronously** runs `FullSync` when the provider implements `plugin.FullSyncer`
  (only XenForo), falling back to `PollUpdates`; results inserted (series_handlers.go:237-271).
  This is the only FullSync usage.
- Routine polls always use `PollUpdates` (RSS-first for RR/XenForo).

---

## 6. Ingestion

- **Dedupe key**: `chapters` has `UNIQUE(series_id, url)` (internal/database/db.go:31-40);
  `series` has `UNIQUE(source_url)` (db.go:20-29); `series_sources` `UNIQUE(series_id,
  source_url)` (db.go:167-181); `comic_chapters.source_id` globally UNIQUE (db.go:118-132).
- **URL normalization** (per provider, no shared normalizer):
  - XenForo → `{base}/posts/{postID}/` (xenforo.go:964-985) — idempotent across
    RSS/threadmark/redirect forms; applied twice in two call sites (harmless:
    xenforo.go:1176-1177, 1324-1325).
  - RR → relative hrefs prefixed `https://www.royalroad.com` (royalroad.go:281-283).
  - FFN → `https://www.fanfiction.net/s/{storyID}/{chapterNum}` (fanfictionnet.go:234-235).
  - AO3 → absolute-ized `/works/...` hrefs; `?view_adult` stripped only on add-path
    (`cleanURL`), poll chapters keep whatever href the page had.
  - dreamy/noveldex → absolutized against homepage; no canonicalization beyond that.
  - No trailing-slash/query/fragment stripping generally; the same chapter can therefore exist
    under 2 URLs for some providers (e.g. AO3 `/works/123/chapters/456` vs same with query).
- **Insertion**: `InsertChapters` loops per chapter, one
  `INSERT ... ON CONFLICT DO NOTHING` per row, **no batching, no transaction**, zero
  PublishedAt replaced with `time.Now()` (store_chapters.go:211-233). RowsAffected counted for
  the "inserted" figure. An unchanged series therefore still executes N statements per poll
  (RSS returns ~10-50 items every time) plus the per-poll `RecordSourceOK` UPDATE on
  `series_sources`.
- **Chapter numbering**: there is no numeric chapter-number column at all. Order derives from
  `published_at` (with `id` tiebreak). Quirks:
  - XenForo threadmarks: sequence number prepended into the *title* (`"N. Title"`) — the only
    place absolute order is preserved.
  - FFN: only first/last chapters get real timestamps; middles get `time.Now()` at poll time.
  - AO3 works: all chapters get `time.Now()`.
  - dreamy: zero timestamps → inserted with `time.Now()` per `InsertChapters` (store_chapters.go:214-219),
    so relative order equals insertion order (list order) on first add, but a later poll that
    discovers older backfill chapters would sort them by their (late) insertion time.
  - RR scrape fallback: RFC3339 `time[datetime]`.
  - MangaDex: real `publishAt` from API (stored as string in `comic_chapters.published_at`).
- **Read state**: `is_read` defaults FALSE; `ON CONFLICT DO NOTHING` means user read-state can
  never be clobbered by polls. Unread counts come from `COUNT(*) WHERE is_read = FALSE`
  (store_series.go:214-237) with a partial index (db.go:191).
- **Multi-source ingestion**: the winning source's chapters are inserted under the *series* id,
  regardless of which provider won. Chapter URLs from different providers coexist
  un-deduplicated (no cross-provider identity mapping exists anywhere — verified: no code
  matches chapters across providers).
- **Comic ingestion**: `UpsertComicChapters` batches 100 rows per multi-VALUES statement with
  `ON CONFLICT (source_id) DO UPDATE` (never touches `is_read`/`downloaded`); inserted count
  derived from before/after COUNT queries (comic_store.go:199-247).

---

## 7. Content pipeline

### 7.1 Fetch → sanitize → store (text chapters)

1. **Fetch**: provider `FetchChapter` → `plugin.ChapterContent{Title, BodyHTML, BodyText,
   PublishedAt, WordCount, Premium, AuthorNote, Images, SourceURL}` (`plugin/content.go:26-75`).
2. **Sanitize**: `bluemonday.UGCPolicy()` in two variants:
   - archiver: `UGCPolicy()` + `AllowImages()` (`worker/archiver.go:58-63`);
   - reader/preview path: package `contentPolicy = bluemonday.UGCPolicy()` — **without**
     `AllowImages` (`handlers/handlers.go:17`), so reader-async-fetched chapters are stripped of
     `<img>` even though the archiver keeps them (inconsistent policy between paths).
   - UGCPolicy content (verified against bluemonday@v1.0.27 `policies.go:54-260`,
     `helpers.go:128-189`): allows `article aside details figure section summary h1-h6 hgroup
     blockquote[quote cite] br div hr p span wbr a[href] map/area[...] abbr acronym cite code dfn
     em figcaption mark s samp strong sub sup var q[quote cite] time[datetime] b i pre small
     strike tt u bdi bdo[dir] rp rt ruby del ins[cite datetime] ol ul li (AllowLists) table
     elements (AllowTables) meter progress`; URLs restricted to `http/https/mailto` +
     relative, `rel=nofollow` forced on links; `AllowImages` adds
     `img[align alt height width src]` with the same URL policy (relative URLs allowed).
     Everything else (style, script, iframe, class, id, forms) is stripped.
3. **Compression**: `SaveChapterContent` gzip-**default-level** compresses the sanitized HTML
   into `chapters.content_html` with `content_compressed=TRUE`
   (`handlers/store_archive.go:88-95`); reads decompress via `decompressGzip`
   (store_archive.go:57-61, store_reader.go:99-105). `preview_html` is stored uncompressed
   (store_chapters.go:197-200).
4. **Storage columns**: `chapters.content_html` (gzip), `preview_html`, `word_count`,
   `premium`; images in `chapter_images(chapter_id, url, data, content_type)` with
   `UNIQUE(chapter_id, url)` and **upsert-overwrite semantics** (store_archive.go:148-155).
   Text chapter image bytes go to the DB (there is no blob-store path for text images).
5. **Serving**:
   - Reader web API: cached HTML decompressed and returned as JSON; on cache miss, an
     **uncoordinated background goroutine** fetches, sanitizes, and caches
     (reader_handlers.go:196-222). Multiple concurrent requests for the same chapter spawn
     duplicate upstream fetches (no singleflight).
   - `ChapterPreview` (dashboard popup) does a **synchronous** live
     `FetchChapterContent` on the request path when nothing is archived
     (series_handlers.go:140-155) — with FFN/QQ this can hold the HTTP request for 30-90 s+.
   - OPDS images: `/opds/images/{chapterId}/{url}` serves from `chapter_images`
     (opds/catalog.go:218-252). **Stored HTML is never rewritten to point at this route** —
     body HTML keeps original absolute image URLs, so the web reader loads images from the
     origin site and the OPDS image route is effectively only useful for hand-built clients.
6. **EPUB** (`opds/catalog.go:178-388`): generated from scratch on **every** request
   (`ServeEPUB` → `generateEPUB`): zips mimetype/container/toc/stylesheet/title page +
   per-chapter XHTML (content HTML embedded verbatim) + content.opf + nav; the **cover is
   re-fetched from the upstream `ImageURL` via safefetch on every EPUB download**
   (catalog.go:302-322). No caching of the generated artifact. Chapter XHTML keeps remote
   image URLs (EPUB readers generally won't load them — defect, verified by reading
   `generateChapterHTML` catalog.go:441-455).

### 7.2 Comic page path (MangaDex at-home → blob store)

1. **Listing**: `ComicChapterPagesAPI` (comic_handlers.go:288-369): if `comic_pages` rows exist
   with an `image_url`, serve manifest immediately (with width/height/aspect_ratio for
   zero-CLS placeholders). Otherwise `PageList` (at-home server) → save metadata rows
   (`SaveComicPage(id, idx, url, nil, "")`) → return manifest.
2. **On-demand serve**: `ComicServePage` (comic_handlers.go:401-555): 304 via ETag first; if
   bytes cached → serve from blob store (or legacy DB blob); dimension backfill in background
   when width/height were 0 (decode via `image.DecodeConfig` — gif/jpeg/png/webp registered,
   AVIF yields 0x0, comic_store.go:16-41); if bytes missing → **`http.Get(targetURL)` with no
   timeout** → stream to client and cache in a background goroutine
   (`SaveComicPageWithDims`, marks chapter downloaded when all pages present).
3. **Explicit download job**: `ComicDownloadChapterAPI` → `download.Tracker.Start` key
   `comic-chapter:{id}` (comic_handlers.go:687-757): PageList → for each page sequentially:
   skip if blob-stored (resume), `fetchAndCacheComicPage` — GET via `comicPageClient`
   (30 s timeout, 25 MiB cap, **no User-Agent**), `decodeImageDims`, save metadata + blob
   (`blob.Put` kind `comic-page`, name `page-%06d`, comic_store.go:308-337, 452-454). Progress
   via `Reporter`, cancellable, status endpoint + cancel endpoint.
4. **Blob store**: filesystem backend `{root}/{kind}/{id}/{name}` with temp-file+rename atomic
   writes (blob/fs.go:43-80) or MinIO (blob/minio.go); chosen by `blob.FromEnv()` at boot
   (main.go:113-119).
5. **CBZ**: per-chapter streaming zip from the blob store with `ComicInfo.xml`
   (comic_handlers.go:799-862); whole-series CBZ via OPDS (catalog.go:505-573).

---

## 8. Multi-source model

- Table `series_sources` (db.go:167-183): one row per (series, provider, url) with
  `priority` (lower = higher), `is_primary`, health (`last_ok`, `last_fail`, `last_error`,
  `consecutive_fails`), `disabled`. Model: `models/series_source.go:12-25`.
- `AddSeries` seeds the first source as primary and mirrors provider/url into `series`
  (store_chapters.go:269-275). `AddSource` auto-primary when it's the first source, demotes
  others (store_sources.go:18-57).
- **Polling order**: `ActiveSourcesForPoll` → primary first, then priority ascending
  (store_sources.go:78-91). The pool tries each in order, first success wins; every failure is
  recorded; after each job `AutoPromoteIfFailing` may swap the primary after N=10
  (env `AUTO_PROMOTE_THRESHOLD`) consecutive primary failures, choosing the alternate with
  lowest `consecutive_fails` then priority (store_sources.go:242-280). Promotion rewrites
  `is_primary`, sets priority 0, and mirrors provider/url into `series`
  (`PromoteSource`, store_sources.go:190-212).
- Manual management: promote/toggle/delete endpoints (main.go:262-266);
  `DeleteSource` refuses to remove the last source and promotes a replacement when the primary
  is deleted (store_sources.go:153-185).
- **Chapter identity across sources**: none. `chapters` are keyed by `(series_id, url)`. When
  the primary moves from e.g. SpaceBattles to RoyalRoad, the RR poll inserts a fresh set of
  rows with RR URLs; the SB rows remain. There is no matching/merging, so the series shows
  duplicated chapters from both hosts (verified: no cross-provider matching code exists).
  Read-state is per row, so read chapters on the old source stay read but the "same" chapters
  on the new source appear unread.

---

## 9. Why it is slow and unreliable — ranked causes

Each item is verified in code (file:line above). Impact estimates are rough orders of
magnitude for the production shape (~678 series / ~32k chapters, majority XenForo-family).

1. **FlareSolverr in the hot path** — FFN routes *every* operation through a solve
   (fanfictionnet.go:75-123, 0.05 rps limiter = 1 op/20 s ceiling per provider); XenForo
   full-sync fallback and NovelDex (when configured) likewise. A solve is a headless-browser
   challenge run (30-60 s typical; Meta comment fanfictionnet.go:48-49). Cookies from solves
   are discarded, so the cost recurs forever. Impact: dominant latency for those providers;
   FFN polls are effectively limited to ~3/minute.
2. **Boot thundering herd** — the scheduler force-polls every active series at startup
   (main.go:901-903); combined with 4 workers and per-provider rates of 0.5 rps, a
   XenForo-heavy library of 600 series takes many minutes; observed 601 series ≈ 5m15s
   (data/logs/app.log:4 onward), with SB 429s and 2-minute Retry-After sleeps already
   appearing at 23:38:42. The in-memory `lastPoll` map guarantees this recurs on every restart
   (main.go:886, 943-952). Impact: multi-minute high-CPU/high-egress bursts; rate-limit bans.
3. **429 handling stalls workers while holding slots** — the Retry-After sleep happens inside
   the worker job (`providers/http.go:56-69`), and up to 3 such sleeps can chain per request.
   With only 4 workers, a handful of rate-limited series freezes the whole pipeline (each
   blocked worker holds its provider semaphore; other providers starve). Observed: 2 m0s
   sleeps in the log.
4. **No conditional GETs / no upstream response cache** — every poll refetches and reparses the
   full payload even when nothing changed (§3). RSS feeds (RR syndication, XenForo
   threadmarks.rss) are ideal ETag/Last-Modified candidates. Impact: bandwidth + parse CPU +
   rate-limit budget spent re-downloading identical bytes 96×/day per series at 15 m intervals.
5. **Per-provider throughput ceiling vs. fleet size** — 0.5 rps / concurrency 1 for SB/SV/QQ/AO3/
   noveldex/dreamy; 1 rps for RR. With hundreds of series on one provider, a 15 m interval is
   mathematically impossible (e.g. 300 SB series × 2 s = 10 min of pure rate-limit time per
   cycle, before jitter/retries/FlareSolverr). Interval resolution is per *provider*, not per
   *series*, so one hot series cannot be polled more often without accelerating the whole fleet.
6. **Scheduler is unaware of dreamy/noveldex/declarative providers** — the pool is built from
   providers that implement the legacy interface only (main.go:424-437); those three engines
   lack `Name()`/`FetchChapterContent(string)`, so series from them are silently skipped by
   `GetProvider` in the scheduler, `PollNow`, `SyncSeriesNow`, and the archiver
   (main.go:982-987; sync_handlers.go:21, 54; archiver.go:150-153). They can be *added*
   (AddSeries uses `plugin.Default.ByURL`) but then **never polled or archived**. This is the
   single largest correctness/reliability defect found.
7. **Per-row inserts without batching or transactions** — `InsertChapters` runs one
   round-tripping `INSERT ... ON CONFLICT DO NOTHING` per chapter (store_chapters.go:211-233);
   each poll of an unchanged series replays the full recent list (10-50 statements), and a
   fresh XenForo full-sync of 500+ chapters is 500 sequential statements to Postgres. Comic
   ingestion, by contrast, batches 100/stmt (comic_store.go:199-247) — the text path simply
   never got the same treatment.
8. **Archiver pacing: 10 s + jitter per chapter, serial, single worker** (archiver.go:92-107,
   169-233). A 500-chapter series takes ~1.5 h to archive; an "archive all" sweep of 32k
   chapters takes days at these rates, and the archiver re-runs every hour fighting the poll
   scheduler for the same rate budgets (separate limiter, so no coordination).
9. **Uncoordinated/duplicated live fetches in the reader path** —
   `ChapterPreview` fetches synchronously in-request (series_handlers.go:140-155);
   `ReaderChapterContentAPI` spawns an unbounded goroutine per miss with no singleflight
   (reader_handlers.go:196-222); the v1 API does the same (api/v1/server.go:1240-1257) and its
   bulk `archiveSeries` saves **unsanitized** BodyHTML directly
   (api/v1/server.go:1327, 1252 — bypasses bluemonday; the web paths sanitize).
10. **No timeout / no UA on the comic on-demand page fetch** (`http.Get`, comic_handlers.go:507)
    and **no timeout on declarative RSS** (`gofeed.ParseURL` default client — gofeed@v1.3.0
    parser.go:199-204). Both are request-path hang risks; a stalled upstream pins a goroutine
    and the HTTP request indefinitely.
11. **Full parse of full pages every poll** — RR's scrape fallback parses the entire fiction
    page when RSS hiccups (log line: `[royalroad] RSS poll failed ... falling back to scrape`,
    app.log:5); AO3 reparses the series/work page each poll; dreamy/noveldex parse whole story
    pages. With `__NEXT_DATA__` sites, one HTML parse = full JSON decode of the page payload.
12. **Comic scheduler bypasses the pool and is serial** (main.go:1034-1066): MangaDex full
    chapter lists (N/100 sequential GETs per series, each up to 30 s timeout, no rate limiter)
    run one series at a time in the scheduler goroutine; a big library delays later series'
    refreshes unboundedly.
13. **Poll progress endpoint doesn't see scheduled polls** (`StartPoll` only on manual paths,
    pool.go:499-530) and **jobs silently drop** when the 1000-slot queue fills (pool.go:223-229)
    — the operator sees "queued N" that never completes and series silently skip cycles.
14. **`context` is not propagated into providers** — `pollOne` only uses `PollUpdatesCtx` when a
    provider opts in; none do (pool.go:414-422). Shutdown, cancellation, and the 90 s job
    budget cannot interrupt an in-flight provider loop (e.g. XenForo's 3×3 threadmarks
    attempts with FlareSolverr, or a paginating MangaDex ChapterList).
15. **Multi-source poll overhead** — one `ActiveSourcesForPoll` query per series per cycle even
    when there is a single source (main.go:993-996; comment acknowledges it), and
    `AutoPromoteIfFailing` runs two extra queries per multi-source job (store_sources.go:242-280).
16. **Cover re-fetch per EPUB download** (catalog.go:302-322) and cover proxy per OPDS request
    with no positive cache (catalog.go:162-176) — repeated upstream hits for the same image.
17. **Restart resets everything in-memory**: provider metrics, poll-progress counters, favicon
    cache, download tracker, scheduler lastPoll — all lost, contributing to #2 and to blind
    spots right after deploys.
18. **XenForo threadmark duplicate normalization** (xenforo.go:1176-1177, 1324-1325) and
    `pollUpdatesHTML` dead path — cosmetic, but signals the fragile fallback layering
    (RSS → load-range → threadmarks → XF1 selectors), each step with different URL/date/title
    semantics.

---

## 10. Invariants

### 10.1 A rewrite must preserve (observable behaviour)

1. **Identity keys**: `chapters UNIQUE(series_id, url)`; `series UNIQUE(source_url)`;
   `series_sources UNIQUE(series_id, source_url)`; `comic_chapters.source_id` globally unique
   (db.go). Provider name strings (`royalroad`, `spacebattles`, `sufficientvelocity`,
   `questionablequesting`, `fanfictionnet`, `ao3`, `mangadex`, `noveldex`,
   `dreamytranslations`) are persisted data keys (catalog.go:46-49).
2. **XenForo canonical chapter URL** `{base}/posts/{postID}/` — the dedupe guarantee across
   RSS/threadmarks/redirect forms (xenforo.go:954-985; comment explicitly cites the UNIQUE
   constraint). XenForo post-ID extraction from `#post-N`, `/posts/N/`, `/post-N`
   (xenforo.go:930-952).
3. **XenForo title numbering**: `"N. "` prepend unless `hasChapterNumber` (xenforo.go:903-928,
   1197-1203).
4. **RR RSS mapping**: fiction URL → `https://www.royalroad.com/syndication/{fictionID}`
   (royalroad.go:211-220, tests royalroad_test.go:30-55); RR scrape fallback selectors
   `#chapters .chapter-row`.
5. **FFN chapter URL format** `https://www.fanfiction.net/s/{storyID}/{chapterNum}` and the
   first/last `data-xutime` publication semantics (fanfictionnet.go:228-274).
6. **AO3 etiquette**: bot UA `WebfictionPoller/1.0 (bots@archiveofourown.org)` and ≥2 s spacing
   (ao3.go:21-26, 68) — a policy promise to the site.
7. **MangaDex API semantics**: `contentRating[]=safe,suggestive`, `translatedLanguage[]=en`,
   `order[chapter]=asc`, external-URL chapters skipped, cover URL
   `uploads.mangadex.org/covers/{id}/{file}.512.jpg`, at-home page URLs (mangadex.go).
8. **Insert semantics**: `ON CONFLICT DO NOTHING` — polls never overwrite existing chapters and
   never clobber `is_read`; zero PublishedAt → now() (store_chapters.go:211-233). Comic upsert
   never touches `is_read`/`downloaded` (comic_store.go:225-232).
9. **Multi-source**: first-success-wins per poll; primary mirrored into `series`;
   consecutive-fail counting; auto-promote threshold semantics (default 10, env-overridable,
   0 disables); deletion of last source forbidden (store_sources.go).
10. **Interval precedence**: settings `poll_interval:<provider>` > Meta default > global
    `POLL_INTERVAL` (main.go:920-938); env knobs `POLL_INTERVAL`, `COMIC_POLL_INTERVAL`,
    `ARCHIVE_INTERVAL`, `AUTO_PROMOTE_THRESHOLD`, `FLARESOLVERR_URL`, `ARCHIVE_ALL`,
    `PROVIDERS_DIR`, `ADDR`, `DB_PATH`/`DATABASE_URL`, `LOG_DIR`, `SECRET_KEY_PATH`,
    `COOKIE_SECURE`.
11. **Sanitization boundary**: stored chapter HTML must be bluemonday-sanitized before
    persistence on the primary paths (archiver/reader), with UGCPolicy semantics incl. forced
    `rel=nofollow` and http/https/mailto-only URLs.
12. **Premium flag**: `ChapterContent{Premium:true}` → `chapters.premium=TRUE`, body stays
    empty, content fetches stop retrying it (archiver.go:206-211,
    store_archive.go:126-146 filter).
13. **Reader latency contract**: uncached chapters must not block the HTTP response — async
    fetch + `fetching:true` placeholder (reader_handlers.go:192-233).
14. **CORS/CSP-relevant URLs**: reader consumes chapter content via same-origin JSON; comic
    pages via `/comics/page/{chapterId}/{pageIndex}` with immutable caching and stable
    `cp-{id}-{idx}` ETags.
15. **Search/Browse result canonicalization**: result URLs are absolute and can be fed straight
    to `FetchSeriesMetadata` (registry.go:46-47; XenForo normalize step xenforo.go:349).

### 10.2 A rewrite should deliberately change

1. **First-class capability-based scheduling** — drop the legacy `providers.Provider` gate;
   schedule anything implementing `Poller` so noveldex/dreamy/declarative actually get polled
   (fixes §9.6).
2. **Conditional fetching upstream** — persist ETag/Last-Modified per (series, resource);
   send validators on RSS/JSON APIs; treat 304 as "no new chapters" fast path. Add a
   bounded TTL response cache with stale-if-error for feeds and cover images.
3. **Persisted per-series scheduling state** — `next_poll_at`, `last_poll_at`, per-series
   intervals, jittered/exponential backoff on failures, priority for newly-added series;
   eliminate the boot herd and the restart amnesia (§9.2, §9.17).
4. **Batched, transactional ingestion** — multi-VALUES `INSERT ... ON CONFLICT DO NOTHING`
   (mirror the comic path), plus a cheap `updated` watermark so unchanged series perform zero
   writes.
5. **Context propagation end-to-end** — every provider call takes `ctx`; cancellation and
   deadlines actually work (§9.14).
6. **429/5xx handling outside worker slots** — retry in a scheduler-owned timer, not while
   holding a worker + semaphore (§9.3).
7. **FlareSolverr session reuse** — persist solved cookies (FlareSolverr returns them) into the
   provider cookie jars; keep solves as a last-resort fallback rather than FFN's only path
   where feasible; add a TTL on solved sessions.
8. **Singleflight + request-path hygiene** — coalesce concurrent reader fetches per chapter;
   remove the synchronous preview fetch; add timeouts + UA everywhere (comic serve, gofeed).
9. **Image pipeline** — rewrite stored HTML `src` to local routes; store text-chapter images in
   the blob store instead of DB rows; cache OPDS covers; cache generated EPUBs (invalidate on
   chapter insert).
10. **Sanitize uniformly** — apply the same policy (with images) in the v1 API save paths
    (§9.9).
11. **Chapter ordering data** — persist a numeric ordinal (threadmark index, MangaDex chapter
    number, FFN dropdown index) instead of encoding order in titles or relying on
    `time.Now()` timestamps (§6 quirks).
12. **Cross-provider chapter identity** — define a stable per-series chapter ordinal so a
    primary-source switch maps old rows to new ones instead of duplicating (§8).
13. **Honest progress reporting** — scheduler-driven cycles reported in `/api/poll/progress`;
    queue rejection surfaced as an error, not a silent drop.
14. **Concurrency shape** — per-provider semaphores + a global fairness queue sized to the
    fleet; per-host connection pools shared by all clients (including XenForo/AO3 which
    currently bypass the tuned transport).
15. **Rate limits as budgets, not straitjackets** — make poll interval per-series with
    provider-wide rate caps enforced at the HTTP layer (a Rust-side limiter per host), so a
    15 m interval remains achievable while politeness is preserved.

---

## Appendix A — Round-trip accounting per operation (happy path)

| Engine | Add | Poll | Content | Search | Cover/images |
|---|---|---|---|---|---|
| royalroad | 1 | 1 (RSS; 2-3 if fallback) | 1 | 1/page | 0 (URL only; OPDS/EPUB fetch on demand) |
| xenforo | 1-2 | 1 (RSS; up to 9 + FS when fallback) | 1 (+redirect, +FS, +relogin) | 1/page | 0 |
| fanfictionnet | 1 FS solve | 1 FS solve | 1 FS solve | n/a | 0 |
| ao3 | 1 | 1 (2 for indexed works) | 1 | 1/page | 0 |
| mangadex | 1 + ceil(N/100) | ceil(N/100) | n/a | 1/page | P page GETs on download |
| noveldex | 1 (+FS if configured) | 1 (+FS) | 1 (+FS) | 1/page | 0 |
| dreamy | 1 | 1 | 1 | n/a | 0 |
| declarative | 1 | 1 (RSS or scrape) | 1 | n/a | 0 |

All operations are strictly sequential; nothing in the codebase fans out parallel upstream
requests (the only parallelism is the 4-worker pool across series, plus uncoordinated reader
goroutines).

## Appendix B — Real-world log evidence (data/logs/app.log, single boot cycle 2026-05-10)

- `23:33:23 starting server on :8080 (poll interval: 15m0s)` then
  `[scheduler] polling 601 series` (older wording of the boot force-poll).
- `23:33:24 [royalroad] RSS poll failed for series 2, falling back to scrape: Failed to detect
  feed type` — the scrape fallback fires even on transient RSS parse failures.
- Sustained ~2 series/second completion across workers 0-3 for the entire run.
- `23:38:42-43 [http] 429 rate limited for .../threadmarks.rss, retry after 2m0s` ×3 visible
  (9 occurrences in the file) — SpaceBattles rate-limits the poller during the boot herd.
- Process SIGTERMed at 23:38:50 while still draining the queue (workers still completing
  series) — shutdown does not drain or checkpoint progress.
