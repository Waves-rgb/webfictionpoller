# 06 — Manga Sources, Change Detection & Cross-Source Identity Linking

Research input for the Rust rewrite. Established by reading the current Go code (read-only),
one local artifact from the atsumaru-reverse project, and a **live, polite HTTP survey on
2026-12-11** (anonymous GET/HEAD only, ≥1.1 s spacing, ≤~12 requests per host, `curl
--compressed`, normal Chrome UA for websites and a descriptive UA for the MangaDex API; a
single read-only GraphQL POST to AniList where the protocol requires POST; official docs
fetched from api.mangadex.org/docs and its GitLab source).

Everything is **verified live / verified from source** unless marked *(inferred)* or *(documented — not live-tested)*.

Test subject used for cross-checking everywhere: *Witch Hat Atelier*
(MangaDex UUID `67e7453b-9ee5-4ae5-9316-215b03e4a71d`, AniList `98263`, MAL `100035`,
Kitsu `38865`, MangaUpdates base36 `c8mp52y` = numeric `26643241978`, MangaBaka `2409`,
atsu.moe id `2VgNt`, Comick hid `0FWeJR2G`).

Scratch data from the live survey: `/tmp/manga-verify-data/` (untrusted, inspected only).
Scripts: `/tmp/manga-verify-scripts/`.

---

## 1. How the current Go code does it (verified by reading)

Files read in full:

- `internal/comics/mangadex.go` — the only comic provider
- `internal/comics/provider.go` — `ComicProvider` interface + `doGet` (UA `WebFictionPoller/1.0`)
- `internal/comics/models.go` — type aliases to `internal/models/comic.go`
- `internal/models/comic.go` — `ComicSeries`, `ComicChapter`, `ComicPage`, `MangasPage`
- `internal/handlers/comic_handlers.go` — search/add/library/reader/page-serving/download/CBZ handlers
- `internal/handlers/comic_store.go` — series/chapter/page persistence, blob store, dimension decode
- `internal/download/tracker.go` — in-memory async download job tracker

### 1.1 Exact endpoints used

| Purpose | Request (as built by the code) |
|---|---|
| Search | `GET https://api.mangadex.org/manga?limit=20&offset={page-1}*20&contentRating[]=safe&contentRating[]=suggestive&includes[]=cover_art&title={urlencoded}` |
| Series info | `GET https://api.mangadex.org/manga/{uuid}?includes[]=cover_art&includes[]=author&includes[]=artist` |
| Chapter list | `GET https://api.mangadex.org/manga/{uuid}/feed?limit=100&offset={n}&translatedLanguage[]=en&order[chapter]=asc&contentRating[]=safe&contentRating[]=suggestive` — loops until `offset >= total` (i.e. **the whole feed, every refresh**) |
| At-home server | `GET https://api.mangadex.org/at-home/server/{chapterId}` → parses `baseUrl` + `chapter.hash` + `chapter.data` only |
| Page images | `{baseUrl}/data/{hash}/{file}` per element of `chapter.data` |
| Cover art | `https://uploads.mangadex.org/covers/{mangaId}/{coverFileName}.512.jpg` built from the `cover_art` relationship's `fileName` |

Parsing notes (mangadex.go):

- Search/detail: reads `result`, `data[].id`, `attributes.title/altTitles/description/status/tags`, and `relationships[]` (types `cover_art`, `author`, `artist`), building cover URL `.512.jpg`, source URL `https://mangadex.org/title/{id}`.
- Chapters: reads `id`, `volume`, `chapter`, `title`, `publishAt`, `pages`, `externalUrl`, `translatedLanguage`; **skips chapters with non-null `externalUrl`**; display title falls back to `"Ch. " + chapter`.
- At-home: ignores `chapter.dataSaver` entirely; composes `{baseUrl}/data/{hash}/{img}`.
- Status mapping: ongoing→active, completed→completed, hiatus→hiatus, cancelled→dropped.
- Rate spec declared in `Meta()`: `RequestsPerSecond: 5.0, Burst: 10, Concurrency: 2`, poll default `1h`.

### 1.2 Download path (comic_handlers.go + comic_store.go + tracker.go)

- `ComicDownloadChapterAPI` starts a tracked job keyed `comic-chapter:{id}`; inside the job it calls `PageList` (fresh at-home call), then downloads every page not already in the blob store (resume-capable), 25 MB per-page read limit, continues past per-page failures, marks the chapter downloaded only when all pages are cached.
- Page bytes go to the blob store (`blob.KindComicPage`, name `page-%06d`), metadata (url, content-type, width, height) to `comic_pages`; dims are decoded from bytes with `image.DecodeConfig` (JPEG/PNG/GIF/WebP registered; AVIF yields 0x0) and lazily backfilled on first serve if missing.
- Serving: `/comics/page/{chapter}/{index}` answers `304` on strong ETag `"cp-{chapter}-{index}"` with `Cache-Control: public, max-age=31536000, immutable` before touching blob store or upstream — one URL = one immutable entry (atsú-style). Upstream page fetch uses a pooled `httpx.NewOutboundClient(30s)`; the older handler path still uses bare `http.Get` (no custom UA).
- CBZ export streams a zip of cached pages plus a minimal `ComicInfo.xml`.
- `tracker.go` is in-memory only; progress is rebuilt from the blob store on retry.

### 1.3 Behavior deltas vs. the live API (the important part)

1. **Full-feed polling**: `ChapterList` fetches *every* chapter (paged ×100, ascending) on each refresh. For change detection you only need the newest few: `limit=5&order[readableAt]=desc` is ~0.5 KB (measured) vs. potentially hundreds of KB. The 1 h default poll with this pattern is the single biggest waste in the comic path.
2. **`externalUrl` chapters**: the Go code skips them *client-side after downloading them in the feed*, and with licensed titles (e.g. Witch Hat Atelier EN) the newest chapters are *all* external (`externalUrl: https://kmanga.kodansha.com/...`, `pages: 0`). The API has a server-side filter `includeExternalUrl` (`"0"`/`"1"`, verified live; passing `"exclude"` returns HTTP 400 `validation_exception`) plus `externalUrl`/`excludeExternalUrl` hostname filters and `includeUnavailable` — none are used by the Go code.
3. **`includeFutureUpdates=0`** is not used, so embargoed/future chapters (separate `publishAt` vs `readableAt`, observed 2-year license delays on this very title) enter the DB as if real.
4. **Conditional GET**: the code never uses it (and couldn't — see §2.1).
5. **Cover URLs are correct**: `%s.512.jpg` appended to the *full* cover filename (incl. `.jpg`) matches the docs and serves 200 today (verified). My first live test with a stem-only suffix 404'd — that was my mistake, not the code's.
6. **At-home `baseUrl` is persisted implicitly**: `comic_pages.image_url` stores fully-qualified `{baseUrl}/data/{hash}/{file}` URLs, but the docs guarantee `baseUrl` validity for only **15 minutes** and hosts churn. Stale stored URLs will 403 later; the Rust version should persist only the *inputs* (chapter id) and re-derive URLs from a fresh at-home call.
7. **Data-saver unused** — verified wise: dataSaver files 404'd on the at-home node we tested (see §2.3).
8. **UA policy**: Go sends `WebFictionPoller/1.0`; docs require a User-Agent that "must not be spoofed" and no `Via` header — compliant. (One legacy handler path uses bare `http.Get` = Go default UA; unify in Rust.)
9. **Rate spec**: 5 rps is the documented *ceiling* (per IP, load-balancer enforced; two balancers ≈ 10 rps uncontrollably). Recommend ~2–3 rps + jitter in Rust; at-home is additionally capped at **40/min** (documented).

---

## 2. MangaDex API — live findings

All numbers below measured live (HTTP/2, gzip wire size unless noted).

### 2.1 Core endpoints

| Request | Status | Wire size | Notes |
|---|---|---|---|
| `GET /ping` | 200 | 4 B | 0.13 s |
| `GET /manga?title=witch+hat+atelier&limit=2&includes[]=cover_art&contentRating[]=safe` | 200 | 3,998 B | 0.46 s |
| `GET /manga/{uuid}?includes[]=cover_art,author,artist` | 200 | 3,244 B (3,051 B re-request) | edge `x-cache: HIT (fresh)`, `x-cache-hits: 15` |
| `GET /manga/{uuid}/feed?limit=2&order[chapter]=desc&translatedLanguage[]=en&includeFutureUpdates=0&contentRating[]=safe&suggestive` | 200 | **554 B** | |
| same, `limit=1` | 200 | **451 B** | |
| `GET /chapter?limit=2&order[readableAt]=desc&includeExternalUrl=0&translatedLanguage[]=en&contentRating[]=safe&suggestive` | 200 | 580 B | newest *hosted* chapters across all MangaDex |
| `GET /at-home/server/{chapterId}` | 200 | 1,619 B | 18 pages listed |
| any, re-request with `If-None-Match`/`If-Modified-Since` | **200 again** | — | **no `ETag`, no `Last-Modified` anywhere on the API; conditional GET does not work** |

Caching headers (verified):

- `/manga` (search/detail): `cache-control: max-age=15, public, s-maxage=2592000, stale-while-revalidate=15` (edge cache holds manga detail for **30 days**; repeated detail reads are free).
- `/manga/{id}/feed`: `max-age=15, public, s-maxage=60, stale-while-revalidate=15` (60 s edge cache).
- `/at-home/server/{id}`: `cache-control: no-cache, private` (never cached).
- No `X-RateLimit-*` headers on normal endpoints; the docs promise them only on endpoint-specific-limited routes (`X-RateLimit-Limit`, `X-RateLimit-Remaining`, `X-RateLimit-Retry-After` as UNIX timestamp).

Rate limits (documented at `api.mangadex.org/docs/2-limitations/`): ~**5 req/s per IP** global on api.mangadex.org, enforced at the load balancer; violations → `429` → temporary `403` IP ban → total connection blackhole. Endpoint-specific: `GET /at-home/server/{id}` **40/min**, `GET /manga/random` 60/min, `POST /auth/login` 30/h. Collection queries with `offset + size > 10000` are rejected; `limit` caps at 100 generally, **500 for feed endpoints** (spec). UA must exist and must not be spoofed; no `Via`.

`fields[]` projection: **does not exist** — the API is JSON:API; you shape responses only via `includes[]` (reference expansion). Shrinking a feed is done with `limit`, `translatedLanguage[]`, `contentRating[]`, `includeExternalUrl=0`, `includeFutureUpdates=0`, and `order[readableAt]=desc`; measured effect: limit 1 vs 2 → 451 B vs 554 B.

### 2.2 The `links` object (verified, exact)

`GET /manga/{uuid}` attributes.links for Witch Hat Atelier:

```json
{
  "al": "98263",
  "ap": "witch-hat-atelier",
  "bl": "60005661",
  "bw": "series/122281/list",
  "kt": "38865",
  "mu": "c8mp52y",
  "amz": "https://www.amazon.co.jp/dp/B0GX34N16K",
  "cdj": "https://www.cdjapan.co.jp/product/NEOBK-3192368",
  "ebj": "https://ebookjapan.yahoo.co.jp/books/392504",
  "mal": "100035",
  "raw": "https://morning.kodansha.co.jp/c/tongariboushi",
  "engtl": "https://kodansha.us/series/witch-hat-atelier"
}
```

Key legend (all seen live): `al` AniList, `ap` Anime-Planet, `bl` NovelUpdates, `bw` BookWalker, `kt` Kitsu, `mu` MangaUpdates (base36), `amz` Amazon, `cdj` CDJapan, `ebj` eBookJapan, `mal` MyAnimeList, `raw` official raw site, `engtl` official English. Also spec'd: `jp` ( Publishers official JP). This single object is a ready-made cross-source join table — it matched atsu.moe's identity block exactly for this title.

### 2.3 At-home / pages

Verified response shape:

```json
{
  "result": "ok",
  "baseUrl": "https://cmdxd98sb0x3yprd.mangadex.network",
  "chapter": {
    "hash": "cc1b24e9a5a091e76f08c86de76c4f36",
    "data":      ["1-…(64 hex).png", …],   // original quality
    "dataSaver": ["1-…(64 hex).jpg", …]    // compressed quality
  }
}
```

- Page URLs: `{baseUrl}/data/{hash}/{data[i]}` and `{baseUrl}/data-saver/{hash}/{dataSaver[i]}` (verified: `/data/…png` → 200; `/data-saver/…jpg` → **404** on two pages of the tested node — data-saver is not guaranteed on every node).
- Docs: `baseUrl` is guaranteed valid **15 minutes**; treat it as an opaque string (it is per-request, per-node). If a later fetch 403s, call at-home again.
- No token / no Referer / no hotlink-protection observed on the page host: plain curl GET/HEAD with a Chrome or plain UA both served (200/206). But the API docs state image **hotlinking from third-party sites returns a wrong response — proxying through your server is mandatory** (the Go code already proxies via its blob store; keep that).
- Page image host headers (HEAD + ranged GET verified): `content-type: image/png`, `content-length: 1157670` (1.1 MB original), `last-modified`, `etag: "6b1c68ba-11aa26"`, `cache-control: public, max-age=604800, immutable`, `accept-ranges: bytes`, `age: 133`. **Conditional GET works**: re-request with `If-None-Match` → **304, 0 B, 0.08 s**.
- Dimensions: not in HTTP headers, but readable from the first bytes — PNG `IHDR` width/height at byte offsets 16–23, so a `Range: bytes=0-255` GET (206, 256 B) is enough (measured 1125×1600). JPEG needs a SOF-marker scan (first few KB). Go's `image.DecodeConfig` approach over downloaded bytes is equivalent; for manifest-before-download, ranged header reads are the cheap option.

### 2.4 Cover art

- `uploads.mangadex.org` rejects **HEAD** (405) and bot-challenges **browser User-Agents** (302 → `https://mangadex.org/edge/challenge?src=…`, "Redirecting to bot challenge page... (if this isn't a browser, don't send a browser UA)"). Plain/identifiable UAs are served.
- Thumbnail format (docs, and verified live): `https://uploads.mangadex.org/covers/{mangaId}/{cover-filename}.{256|512}.jpg` where `{cover-filename}` **includes its original extension** (e.g. `a9feeb2a-….jpg.512.jpg` → 200, 188,273 B, 512×728 JPEG). Stem-only `….512.jpg` → 404.
- Thumbnail headers: `cache-control: max-age=315360000` (**10 years**), `etag`, `accept-ranges: bytes`, `last-modified`; conditional re-request → **304, 0 B**.
- Original cover (`….{filename}`) → 200, **3,678,541 B** — expensive; prefer the 512 thumb for covers and keep the original only if the user wants it.

### 2.5 Legacy ID mapping

`POST /legacy/mapping` (spec: `security: []` = anonymous, JSON body `{type: "manga"|"chapter"|"cover_art"|"group"|"user", ids: [legacy numeric ids]}`, body ≤ 10 KB, response `data.attributes.newId` → UUID). **Documented in the official OpenAPI spec; not live-tested** (POST is outside this survey's GET/HEAD rule). There is no `/manga/legacy/mapping` path.

---

## 3. atsu.moe (Atsumaru) identity keys — verified from artifact

From `/home/qed/Projects/atsumaru-reverse/artifacts/api/api-manga-page-2VgNt.json` (`mangaPage` object), quoted exactly:

| Field | Value |
|---|---|
| `id` | `"2VgNt"` |
| `apId` | `"witch-hat-atelier"` |
| `anilistId` | `"98263"` |
| `kitsuId` | `"38865"` |
| `annId` | `"21181"` (Anime News Network) |
| `mangaBakaId` | `"2409"` |
| `malId` | `"100035"` |
| `mangaUpdatesId` | `"c8mp52y"` |
| `novelUpdatesId` | `null` |
| `comickHid` | `"0FWeJR2G"` |
| `torakaUrl` | `"https://toraka.com/comics/witch-hat-atelier"` |
| `kenmeiUrl` | `"https://www.kenmei.co/series/witch-hat-atelier"` |

- atsu's own manga id is a short opaque base62-ish string (`"2VgNt"`, `"XM4un"`); chapter ids too (`"prIIkU"`); scanlator ids are ULID-like (`"cmrsjj6s100002eqvm319u8nr"`).
- Chapters (both `mangaPage.chapters` and the separate all-chapters endpoint `{ "chapters": [...] }`) carry **`pageCount` directly in the listing**: `{"id":"prIIkU","scanlationMangaId":"…","title":"Chapter 99","number":99,"createdAt":1788464782000,"index":131,"pageCount":17,"progress":null}` — a good design hint: expose page counts in chapter listings, not just in the reader.
- Every identity field agreed with MangaDex's `links` object for the same work (al 98263, kt 38865, mal 100035, mu c8mp52y) — the IDs are stable across these two independent snapshots (Nov 2026 artifact vs. live today).
- MangaBaka artifacts in the same repo also verified live (§4.5): `mangaBakaId 2409` resolves to a real record whose title/native_title match.

---

## 4. Other sources — live findings

### 4.1 AniList GraphQL — `graphql.anilist.co`

- **`graphql.anilist.io` does not resolve** (DNS NXDOMAIN). Canonical host is `.co`.
- **GET with `?query=` now returns 404** `{"data":null,"errors":[{"message":"Not Found.","hint":"Use POST request to access graphql subdomain."}]}` — a behavior change vs. older tooling that used GET.
- **Anonymous POST works**: single combined query (`Media(id:)`, `Media(idMal:)`, `Page(page:1,perPage:3){pageInfo, media(search:)}`) → 200, 953 B (brotli), 0.16 s. Rate-limit headers live: `x-ratelimit-limit: 30`, `x-ratelimit-remaining: 27` — **30 requests/min currently enforced** (older docs say 90 max with degradation; the header is authoritative).
- Verified fields: `id`, `idMal` (both directions: id→MAL 100035, idMal→id 98263), `title{romaji english native}`, **`synonyms` (16 localized aliases)**, `format`, `status` (RELEASING), `chapters/volumes` (null here), `countryOfOrigin`, `genres`, `averageScore`, `siteUrl`, `coverImage{extraLarge large}` (s4.anilist.co CDN). Search page: `Page(page,perPage){pageInfo{total currentPage lastPage hasNextPage perPage} media(search,type){…}}` works anonymously.
- MAL id ↔ AniList id resolution is a first-class feature — ideal join key material.

### 4.2 MyAnimeList — `api.myanimelist.net/v2`

- Without a client ID: `GET /manga/100035?fields=…` → **403** `{"message":"","error":"forbidden"}`. Nothing works keylessly (verified).
- With a free "client ID" (registered app): read endpoints (`/manga/{id}`, fields, `/manga/{id}/reviews`, ranking) work with just the `X-MAL-Client-ID` header; anything user-scoped needs OAuth2 *(documented — not live-tested; MAL v2's manga surface is semi-documented, anime-first)*.

### 4.3 MangaUpdates — `api.mangaupdates.com` (HTTP/1.1, envoy)

- `GET /v1/series/c8mp52y` → **405** "Method not allowed. Must be one of: OPTIONS" — the base36 web id is not accepted on that path.
- `GET /v1/series/26643241978` (numeric; `c8mp52y` = base36 of it, verified) → **200, 6,233 B**. Record includes: `series_id` (20-digit numeric), `url` (uses the base36 form — so both id styles are needed: numeric for API, base36 for display/joining), **`associated` (alias titles list)**, `authors` (with ids), `publishers`/`publications`, `related_series`, `recommendations`, `categories`, `genres`, `bayesian_rating`, `latest_chapter` (68), `status` ("16 Volumes (Ongoing)"), `licensed`, `image{original,thumb}` on cdn.mangaupdates.com.
- Search is **POST-only** (`POST /v1/series/search`) — documented; not live-tested under the GET/HEAD rule. Anonymous works for GETs; search is likewise keyless *(documented)*.

### 4.4 Comick

- `GET https://api.comick.io/v1.0/search?q=witch%20hat%20atelier&limit=2` → **HTTP 522** (Cloudflare → origin timeout), twice, ~19.7 s each, `retry-after: 120`. Per the survey rules: noted and stopped. The API base drifts between `api.comick.io` / `.fun` / `.cc`; the community reports 403s unless a custom User-Agent is set. No official docs exist. *(inferred from community + outage)*: usable anonymously when up, but unofficial and fragile — treat as best-effort enrichment, never a pillar. atsu's `comickHid: "0FWeJR2G"` is the join key if ever needed.

### 4.5 Kitsu — `kitsu.io/api/edge` (JSON:API)

- `GET /manga?filter[text]=witch hat atelier&page[limit]=1` → **200**, 1,744 B, Cloudflare-fronted. Anonymous works.
- Record: id **"38865"** (string, matches MangaDex `kt` and atsu `kitsuId`), `slug`, `canonicalTitle`, **`titles{en, en_jp, ja_jp, de_de, es_es, fr_fr, id_id, it_it, pl_pl, pt_br, ru_ru, uk_ua}`** (11 locale aliases in one object — excellent for matching), `status: current`, `subtype: manga`, `posterImage` on `media.kitsu.app`.

### 4.6 MangaBaka — `api.mangabaka.org/v1`

- `GET /v1/series/2409` → **200**, 12,363 B, anonymous. Title/native title match; the `id` equals atsu's `mangaBakaId`.
- Record shape: `title`, `native_title`, `romanized_title`, **`secondary_titles`** (typed alias lists), **`links` + `links_v2`** (typed external URL list: `{id: uuidv7, url, name, name_display, type: "webplatform", language}`), `authors`/`artists`/`publishers`, `state` + **`merged_with`** (entity-dedup merge pointer), `content_rating`, `total_chapters`, `relationships_v2`. Also exposed in search (`/v1/series/search?q=…&page=N` with pagination envelope). A useful *aggregator* for linking, not a reader source.

### 4.7 Survey of candidate readers/aggregators (1 request each)

| Site | Result | Feasibility |
|---|---|---|
| WeebCentral | robots.txt 200 (CF pass-through; only `/users/*` disallowed) | Reachable; scrape-only (no API); Mihon extension exists as reference implementation |
| Bato.to | **302 → `https://coda-cj.jp/closed.html?from=bato.to`** — domain closed | bato.to itself is dead; mirrors (battwo.com etc.) are scrape-only. Skip |
| MangaFire | robots.txt 200, permissive | Reachable; scrape-only; CF present but passing. Skip for a tracker; maybe search enrichment |
| MangaPlus (Shueisha) | robots.txt 200 + sitemap | Official app API (`/apis/*`, protobuf) covers Shueisha titles only, no public contract; feasible via protobuf decode but narrow. Low priority |
| Mihon/Tachiyomi catalogue | `raw.githubusercontent.com/keiyoushi/extensions/repo/index.json` → 200 | **1,730 extensions / 2,847 sources / 595 distinct EN sources**; Kotlin scraper sources at `keiyoushi/extensions-source`; note `index.min.json` is now an "Outdated App" stub — the app consumes `index.json`/`index.pb`. Best single reference corpus for scrape-based sources, not a runtime dependency |

---

## 5. Synthesis

### 5.1 Canonical linking strategy

**Canonical entity = one local `work` row; identity = a set of `(source, source_id)` alias rows, all pointing at it.** No single external ID is complete, so pick a hub and store everything else:

1. **Primary join key: AniList id (`al`)**. Reasons (all verified): MangaDex exposes it on nearly every manga (`links.al`); AniList natively answers both `Media(id)` and `Media(idMal)` — a free bridge to MAL; atsu.moe stores `anilistId`; it covers manga + manhwa/manhua + novels better than MAL; anonymous access with a clear 30/min budget.
2. **Secondary: MAL id (`mal`)** — the most universal id in reader apps, reachable from AniList via `idMal` and from MangaDex `links.mal`; needed as a fallback for works missing from AniList and because MAL-exclusive metadata (popularity) is desirable.
3. **Tertiary: MangaUpdates id (`mu`)** — base36 form (matches atsu `mangaUpdatesId` and MU `url`) plus numeric form (matches API path; deterministic conversion `int(id,36)`). MU is the strongest hub for scanlation-only works absent from AniList/MAL (verified: alias list, authors, related series all present anonymously).
4. **Fallback chain per work**: MangaDex `links` → atsu identity block (when that app is a source) → AniList `idMal` → MangaBaka `links_v2`/id (aggregator, verified keyless) → title+author fuzzy match.
5. **Title + author fuzzy fallback** (only when no id link): pool aliases from MangaDex `altTitles`, AniList `title` + `synonyms` (16 for the test title), Kitsu `titles` (11 locales), MU `associated`, MangaBaka `secondary_titles`; normalize (casefold, strip punctuation/volume markers, NFC), match with normalized-exact first, then trigram/token Jaccard; require the author surname to agree (MangaDex author relationship, AniList staff edge, MU `authors`) and prefer candidates with matching year/format. Confidence-score matches; auto-accept only above a high threshold, park the rest as "needs review".
6. **Storage shape** *(inferred, fits the rewrite)*: `work(id)` ← `work_alias(work_id, source, source_id, kind)` (kind = `anilist|mal|mangaupdates|mangadex|kitsu|atsui|comick|mangabaka|ann|slug`) ← `title_alias(work_id, text, lang, kind)`; keep the MangaDex uuid on the `comic_series` row as today (per-source tracking row), with `work_id` FK added.

### 5.2 Fastest reliable change-detection protocol (MangaDex)

Conditional GET is **not** available on the API (no validators anywhere — verified), so detection is content-comparison based, and it is still tiny:

```
Every poll (per series, default 1 h, jittered, ≤2–3 rps across the fleet):
  GET /manga/{uuid}/feed?limit=5&order[readableAt]=desc
      &translatedLanguage[]=en&includeExternalUrl=0
      &includeFutureUpdates=0
      &contentRating[]=safe&contentRating[]=suggestive
  → ~450–550 B gzipped (measured: limit=1 → 451 B, limit=2 → 554 B)
  Compare returned chapter ids (or max readableAt) against the newest stored chapter.
  If new: upsert the ≤5 chapters (attrs carry pages, chapter, volume, title,
  publishAt/readableAt, externalUrl) and emit the "new chapter" event.
```

- Bytes when unchanged: **the same ~0.5 KB** (no 304 possible); the edge cache (`s-maxage=60`) absorbs rapid repeats.
- Optional ultra-light variant: `GET /manga/{uuid}` (~3 KB but edge-cached 30 days) and compare `latestUploadedChapter` — fewer bytes in aggregate but may count external chapters; the feed variant is cleaner.
- Never re-fetch the whole ascending feed on a poll (current Go behavior) — do the full feed only on add-series or explicit user refresh (`limit=500` allowed for feeds, `offset+limit ≤ 10000`).
- At-home and page downloads happen **event-driven** (on read/download), not during polls. At-home is capped at 40/min (documented) — one call per chapter read is fine.
- Anon pages: remember external-chapter chapters (`externalUrl` + `pages: 0`) should be stored as "link-out" chapters (the Go code silently drops them, which loses "new chapter" events for licensed titles — store the event, flag it undownloadable).

### 5.3 Page-fetch pipeline

1. **Enumerate**: `GET /at-home/server/{chapterId}` (1.6 KB measured) → `baseUrl` + `hash` + `data[]`. Use `data[]` (originals); do **not** rely on `dataSaver` (404 observed). Re-derive URLs on demand; **never persist `baseUrl`-qualified URLs** (15-min validity, docs) — persist chapter id + hash + filenames, and blob-cache the bytes.
2. **Prefetch**: when a reader opens chapter N, download pages of N+1 in the background (each page is one immutable object); dimension-probe can piggyback on the same responses.
3. **Dimensions**: capture from bytes at download time (`image.DecodeConfig`-style header decode, already in Go) or cheaply *before* download via `Range: bytes=0-255` (PNG) / `bytes=0-4095` (JPEG SOF) — host supports Range (206 verified). Store `width/height/content_type` per page; serve `aspect_ratio` in the manifest for zero-CLS placeholders (the existing `comicPageEntry` design is correct).
4. **Immutable caching**: upstream pages are `public, max-age=604800, immutable` + ETag (verified, 304 in 0.08 s) — so local blobs are permanent: store-once, serve with `ETag: "cp-{chapter}-{index}"` + `max-age=31536000, immutable` (current Go serving model is correct; keep it).
5. **Politeness**: image hosts have no documented limit; keep concurrency small (2–4), reuse connections (the Go pooled client is right), and honor the no-hotlinking policy by always proxying through the tracker.

### 5.4 Ranked sources for the metasearch

| Rank | Source | API type | Auth | Change detection / cache | Reliability | Role |
|---|---|---|---|---|---|---|
| 1 | MangaDex | REST JSON:API, keyless | none | no 304; 0.5 KB diff polls; edge 30 d/60 s | high (verified; 5 rps/IP, at-home 40/min) | Primary chapters + metadata + `links` join table |
| 2 | AniList | GraphQL, POST-only | none (30/min verified) | n/a (reference data) | high | Identity hub (al ↔ mal), aliases/synonyms, tags |
| 3 | MangaUpdates | REST BAV; GET lookups, POST search | none | `last_updated` timestamp in record | high (verified) | Scanlation-only works, aliases, ratings |
| 4 | Kitsu | JSON:API | none (verified) | reference data | medium-high | Locale alias pool |
| 5 | MangaBaka | REST v1 | none (verified) | `last_updated_at`, `merged_with` | medium (young service) | Aggregator/link enrichment, merge pointer |
| 6 | MyAnimeList | REST v2 | **client ID required (403 keyless, verified)** | n/a | high | Enrichment/popularity; requires free app registration |
| 7 | atsu.moe | Private app JSON | none observed (artifact) | chapter `createdAt`/`pageCount` in listings | unknown/unofficial | Identity-block consumer; optional reader source |
| 8 | Comick | Unofficial REST | none when up; UA-sensitive | — | **low (CF 522 twice at test; UA 403s reported)** | Best-effort enrichment only |
| 9 | MangaPlus | Protobuf app API | none | — | medium (official but no public contract) | Shueisha titles only |
| 10 | WeebCentral / MangaFire | Scrape (HTML) | none | — | low | Via Mihon extension ports; not for tracking |
| — | Bato.to | — | — | — | **dead domain (302 → parked page, verified)** | Exclude |

---

## 6. Raw survey log summary

All requests ≥1.1 s apart; full headers/bodies retained under `/tmp/manga-verify-data/`.

- api.mangadex.org: 16 GETs (incl. 2×404 wrong-UUID probes, 1×400 `includeExternalUrl=exclude` validation probe, 1×404 empty-chapter at-home) — statuses/timing/sizes recorded per §2.
- cmdxd98sb0x3yprd.mangadex.network (at-home node): HEAD 200; Range GET 206 (256 B); conditional GET 304; dataSaver 404×2.
- uploads.mangadex.org: HEAD 405; GETs: original 200 (3.6 MB), thumb `.jpg.512.jpg` 200 (188 KB), thumb-304 0 B; stem-suffix thumb 404×2; Chrome-UA GET 302 bot-challenge.
- graphql.anilist.co: 3 GET 404 (hint received), 1 POST 200 (953 B; `x-ratelimit-limit: 30`); graphql.anilist.io NXDOMAIN.
- api.myanimelist.net: 1 GET 403.
- api.mangaupdates.com: base36 405; numeric 200 (6,233 B).
- api.comick.io: 522 ×2 (stopped).
- kitsu.io: 200 (1,744 B). api.mangabaka.org: 200 (12,363 B).
- Survey: weebcentral 200; bato.to 302 (closed); mangafire 200; mangaplus 200; raw.githubusercontent (keiyoushi) 404→200 chain (stub `index.min.json`, real `index.json` 1.8 MB listing 1,730 extensions).
