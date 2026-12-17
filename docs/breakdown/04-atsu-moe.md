# 04 — atsu.moe: sync integration breakdown

**Target:** https://atsu.moe/ — manga/manhwa/novel reader + community platform (React 19 + Vite SPA behind Cloudflare; Hono + Zod backend; same-origin `/api/*` typed RPC; Typesense search proxy; images on cdn.atsu.moe).
**Date:** 2026-12-11.
**Sources:** (a) existing reverse-engineering repo `~/Projects/atsumaru-reverse/` (REPORT.md, findings/00–06, artifacts: rpc-routes.txt, 20 captured API payloads, 40+ header dumps, 16 JS bundles captured 2026-11-10/11) — all of it read/greped for this report; (b) fresh bundle mining of those same captures; (c) **13 fresh anonymous live GET requests** on 2026-12-11 (12 planned + 1 static asset), spaced ≥1.3 s, desktop Chrome UA, `curl --compressed -m 20`. No POST/PUT/DELETE was ever sent. No login attempted. Scratch files under `/tmp/atsu-research/`.

**Provenance legend used throughout:**
- **[LIVE]** — verified by the 2026-12-11 probes (or by the Nov-10 header artifacts).
- **[BUNDLE]** — recovered from static analysis of captured JS/HTML (inferred, not executed).
- **[UNKNOWN]** — not determinable without an authenticated session or non-GET request; explicitly flagged.

---

## 0. Executive summary / feasibility verdicts

| Sync meaning | Verdict | Mechanism |
|---|---|---|
| (1) Import user's library / bookmarks / lists / reading history / progress | **Feasible, two supported paths** | (a) Official **developer API** `GET /api/v1/me/library` + `GET /api/v1/me/history` with OAuth2 PKCE user tokens (scopes `library:read`, `history:read`) — designed exactly for this. (b) Internal RPC with a browser session cookie: `user.bookmarksPage`, `user.bookmarkIds`, `user.userMangaLists.getLists`, chapter rows carry `progress`. |
| (2) Track atsu manga for new chapters | **Feasible anonymously** | Per title: `GET /api/manga/chapters?id=&page=1` (**1.2 KB wire**, newest first, 50 rows) or `allChapters` (5.6 KB wire, all sources, has `createdAt`). Site-wide wake-up: `GET /api/home2/recentlyUpdated?offset=0&limit=12` (1.1 KB, `updatedAt` epoch-ms per series). No batch endpoint. No conditional/304 support on the dynamic API — every poll is a full origin round-trip. |
| (3) atsu as readable content source in the tracker's reader | **Feasible anonymously (internal API only)** | `GET /api/read/chapter?mangaId=&chapterId=` → page manifest; images on `cdn.atsu.moe/static/pages/...` — no hotlink protection, no signed URLs, immutable cache. **Not available via the official developer API** (docs: "Chapter pages and cover images aren't available"). |
| (4) Write reading progress back to atsu | **Feasible-with-user-credentials, unofficial** | `POST /api/read/syncProgress` (JSON batch upsert) with a browser session cookie. Not in the developer API (`history:read` only, no write scope). Shape fully recovered from the bundle's outbox mutation. |

The single most important structural finding: **atsu.moe runs a real OAuth2 developer API** (`https://atsu.moe/api/v1`, client secrets `atsu_sk_...`, access tokens `atsu_at_...` rotating with `atsu_rt_...` refresh tokens, PKCE consent, sandbox→review approval, documented rate limits with `Retry-After`), embedded as UI documentation inside the `developersLayout` chunk of the SPA. That is the sanctioned integration path for (1) and for read-only tracking metadata; everything else is the unversioned internal RPC.

---

## 1. Transport & infra (context, from Nov artifacts + Nov [LIVE])

- All hosts on Cloudflare (AS13335); `cdn.atsu.moe` is the same zone/IPs, hostname-alias only. HTTP/1.1, h2, h3 all live; TLS 1.3 with X25519MLKEM768.
- Origin app: Hono + Zod (plaintext `404 Not Found` / `Unauthorized` bodies, `ZodError` JSON, hono client chunk, `traceparent` + `server-timing: cfOrigin;dur` on every dynamic response). nginx in front (weak nginx-style ETags on static). [LIVE 2026-12-11: cdn HEAD leaked `x-static-origin: 195.201.194.92:80` + `x-cache-status: MISS` — nginx static origin on Hetzner behind CF.]
- Dynamic `/api/*`: **never edge-cached** (`cf-cache-status: DYNAMIC`), **no `cache-control`, no `etag`, no `age`**, no conditional support (see §6). Compression: gzip/br/**zstd** all honored (zstd now the default seen).
- Blue/green deploys: `x-deployment-slot` header (`green` in Nov → **`blue`** [LIVE Dec]), `GET /api` → `{"ok":true,"upSince":"2026-12-10T15:09:46.584Z","deploymentSlot":"blue","buildVersion":"1796914546"}` [LIVE]. Clients poll this 101-B endpoint and force-reload on `buildVersion` change — meaning **the unversioned RPC surface can churn under you at any deploy**.
- Anonymous traffic is completely cookie-free; no rate-limit headers observed on any GET (policy unknown; 429 behavior undocumented for the internal API).

---

## 2. Q1 — User-data routes (complete lists with method)

Base: `https://atsu.moe` + `/api/...` (hono RPC chains map 1:1 to path segments). Source: `artifacts/rpc-routes.txt` (regex-extracted) **plus** this session's deeper extraction which recovered the `:param` routes the original regex missed (`imports.jobs[':id'].*`, `auth.connectedApps[':id'].$delete`, `developers.apps[':id'].$get`).

### 2.1 `api.auth.*`
| Route | Method | Notes |
|---|---|---|
| auth.login | POST | form-encoded; see §3 |
| auth.login.totp | POST | JSON `{ticket, code}` → `{status:'success', me}` [BUNDLE] |
| auth.signup | POST | form-encoded; → `{status:'success', me}` [BUNDLE] |
| auth.me | GET | → `{me: {...}\|null}`; **anon returns 200 `{"me":null}`**, not 401 [LIVE] |
| auth.myPreferences | GET / PUT | GET anon → 401 plaintext (Nov) |
| auth.usernameAvailable | GET | |
| auth.sendVerification, auth.verify | POST / GET | `?token=` |
| auth.sendPasswordReset.sendPasswordReset | POST | |
| auth.resetPassword.getToken | GET | `?token=` |
| auth.resetPassword.reset | POST | `{token, newPassword, confirmPassword}` [BUNDLE] |
| auth.totp.setup / enable / disable | POST | |
| auth.oauth.{anilist,mal,comick,mangabaka,toraka}.url | GET | outbound link URL |
| auth.oauth.{anilist,mal,comick,discord,mangabaka,toraka}.callback | POST | |
| auth.oauth.{anilist,mal,comick,mangabaka,toraka}.sync | GET + POST | pull remote library |
| auth.oauth.{...}.unlink | POST | |
| auth.oauth.toraka.comments | POST | |
| auth.connectedApps | GET | → `{grants:[{app:{logo,...}}]}` — apps the user authorized [BUNDLE] |
| auth.connectedApps[':id'] | DELETE | "Revoke access" [BUNDLE] |

### 2.2 `api.user.*` (55 routes)
GET routes: `user.me`-ish via auth.me; `accountStanding`(+`appeal` POST), `badgeProgress`, `blocks`, `bookmark?mangaId=` (single), `bookmarkedLists`, `bookmarkedPosts`, **`bookmarkIds`**, **`bookmarksPage?adult=&includeAdult=`**, `byIds?ids=`, `exportBookmarks` (→ CSV/XML/JSON/MAL-format download), `followers`, `following`, `friends`, `mentions`, `notificationPreferences` (GET/PUT), `privateProfile?statuses=&adult=&includeAdult=` (the library view), `privateProfile.activity`, `privateProfile.comments`(+`stats`), `privateProfile.posts`, **`privateProfile.readTime`**, `publicProfile`, `publicProfile.activity/comments/posts/reputation`, `publicProfileLists`, `savedMedia`, `search`, `staff`.
POST/PUT/PATCH/DELETE: `accentColors`, `badgeDisplay`, `changelogPopups`, `cosmetics`, `block`, `clearHistory` (`{mangaId}` — per-title history clear), `follow`, `markAllAsRead`, `publicProfile.bio`, `publicProfile.socials`, `publicProfile.view`, **`savedMedia.sync`**, `settings.changeAvatar/changeEmail/changePassword/changeProfilePicture/changeUsername/deleteAccount/locale/removeProfilePicture`, **`syncBookmarks`** (JSON array of local bookmark rows), **`syncRatings`**, `userBanner.*`, and **`userMangaLists.*`**: `create`, `getList?listId=`, `getLists`, `membership`, `specialMembership`, `addManga`, `addMangas` (`{listId, mangaIds[]}`), `removeManga`, `updateList` (PUT+PATCH), `deleteList`, `setPinned`, `setMarinatingTarget`, `setSpecialMembership`.

### 2.3 `api.read.*`
| Route | Method | Params / body |
|---|---|---|
| read.chapter | GET | `?mangaId=&chapterId=` → `{readChapter:{id,number,title,scanlationMangaId,pages:[...]}}` [LIVE Nov payload] |
| read.novelChapter | GET | `?mangaId=&chapterId=` → novel text (resume hash uses `#rs=p:`) [BUNDLE] |
| **read.syncProgress** | **POST** | JSON `{progress:[{mangaScanlationId, mangaId, chapterId, page, frac, pages, ts, strip, nextChapterId, readMs?, day?}], clearedMangaIds?: string[], deletedChapters?: [{mangaId, chapterId}]}` [BUNDLE] — see §4 |
| read.chapterLikes | GET | `?chapterId=` → like state |
| read.chapterLikes | POST | `{chapterId, liked}` |
| read.chapterLikes.mine | GET | `?cursor=&sort=&order=` — paginated list of chapters I liked |
| read.chapterLikes.mine | DELETE | unlike |

### 2.4 `api.infinite.*`
- `infinite.continueReading` GET — `?page=0&perPage=20&statuses=&adult=1` → `{items:[...]}` (auth-gated; anon → 401) [BUNDLE + Nov LIVE 401].
- `infinite.mangaRecommendations` GET, `infinite.mangaSimilar` GET (auth-gated per Nov tests).

### 2.5 `api.imports.*` (account import pipeline)
- `imports.mal` / `imports.anilist` / `imports.comick` POST — no body; uses the linked OAuth account; → `{jobId}` [BUNDLE].
- `imports.upload` POST — multipart form `{file}` (e.g. MAL XML export); → `{jobId}` [BUNDLE].
- **Hidden param routes** (missing from rpc-routes.txt): `imports.jobs[':id']` GET (job status: `{job, sample, statusCounts, ratedItems, progressItems}`), `imports.jobs[':id'].items` GET, `imports.jobs[':id'].resolve` POST, `imports.jobs[':id'].start` POST [BUNDLE].
- Admin side: `mod.imports` GET, `mod.imports.demand` GET, `mod.imports.demand.dismiss` POST.

### 2.6 `api.downloads.*` (offline packs)
- `downloads.create` POST `{scanlationMangaId, chapterIds[], includeComments}` → job; `downloads.cancel` POST `{jobId}`; `downloads.delete` POST; `downloads.list` GET. Server-side zip generation jobs (mod view: `mod.downloadJobs`).

### 2.7 `api.push.*`
- `push.config` GET, `push.status` GET, `push.subscriptions` POST, `push.subscriptions.current` DELETE (both called from the service worker), `push.preferences` PUT, `push.test` POST. (Web-push VAPID stack; irrelevant to a third-party tracker.)

### 2.8 `api.admin.apiApps.*` and `api.developers.apps.*`
- `admin.apiApps` GET `?status=` — the **admin review queue** for developer API applications [BUNDLE].
- `developers.apps` GET — my applications; **`developers.apps[':id']` GET** — one application [BUNDLE]. Create/update/secret-regeneration mutations live in lazy chunks (`developersLayout-C_urSVOg.js` [LIVE-fetched] contains the UI: "Create app", client secret display, "Request review", "Request increase"); the mutation route names were not in any captured chunk [UNKNOWN but certain to exist].
- `auth.connectedApps` GET / `[':id']` DELETE — user-side grant list (see §3).

---

## 3. Q2 — Auth model

### 3.1 Browser session (internal RPC)
- **Cookie-based, same-origin.** No `Authorization`/`Bearer` header anywhere in the app bundles; `credentials: 'include'` on cross-context fetches (version poll, uploads); the hono client maintains a cookie jar and sends a `Cookie` header (`__Secure-`/`__Host-` prefix validation present in its cookie-store code). **Cookie name/attributes are not visible client-side** — presumably an HttpOnly `Set-Cookie` issued by `POST /api/auth/login`; anonymous responses set zero cookies (verified Nov: `set-cookie` absent from every response). [Session cookie attrs = UNKNOWN without logging in.]
- **Login:** `POST /api/auth/login` with **form-encoded** body + `turnstileToken` + `behaviorSignals` (JSON of interaction signals) + `clientFingerprint` (JSON) [BUNDLE]. Response: `{status:'success'}` | `{status:'error', error}` | **`{status:'totp', ticket, enrol}`** → `POST /api/auth/login/totp` `{ticket, code}` → `{status:'success', me}`.
- **Signup:** `POST /api/auth/signup` form-encoded, same protections → `{status:'success', me}`.
- **Turnstile:** sitekey `0x4AAAAAADI9snPMxZrSgLF6`, widget rendered `render=explicit` with per-form `action`. **Confirmed wired into the login form** (the only `turnstileToken` occurrence in the captured entry chunk) [BUNDLE]. findings/03 reports Turnstile-protected comment posting with `behaviorSignals`+`clientFingerprint`; those mutations are in lazy chunks not captured, so **the exact per-route Turnstile coverage is UNKNOWN** — assume every public write (login, signup, comments, reports) may require a fresh token; token is obtained from `https://challenges.cloudflare.com/turnstile/v0/api.js` in a browser context, which a headless Rust client cannot solve (that's the point).
- `/api/auth/me` returns **200 `{"me":null}` (11 B) when anonymous** [LIVE Dec]; `auth.myPreferences` returns 401 plaintext (Nov). So 401 is not a uniform anon signature — check `me == null`.

### 3.2 Developer API (official, third-party client path) — **[BUNDLE], high confidence, verbatim from `developersLayout` chunk**
- Base URL: **`https://atsu.moe/api/v1`**. Auth for app-level calls: `Authorization: Bearer atsu_sk_...` (the **client secret itself** is the bearer: `curl "https://atsu.moe/api/v1/search?q=solo" -H "Authorization: Bearer atsu_sk_..."`). "Create an application and send its client secret as a bearer token from your server. Never ship it in a browser or an app."
- **OAuth2 + PKCE user authorization** (for user-data scopes):
  - Consent: `https://atsu.moe/oauth/authorize?client_id=...&redirect_uri=...&response_type=code&scope=library:read%20history:read&state=RANDOM&code_challenge=BASE64URL_SHA256_OF_VERIFIER&code_challenge_method=S256`.
  - Callback returns `code` + `state`, or `error=access_denied`. **"Exchange the code within 5 minutes. It works once."**
  - Token: `POST https://atsu.moe/api/oauth/token` with `grant_type=authorization_code, client_id, client_secret=atsu_sk_..., code=atsu_ac_..., redirect_uri, code_verifier` → `{access_token:'atsu_at_...', token_type:'Bearer', expires_in:3600, refresh_token:'atsu_rt_...', scope:'library:read history:read'}`.
  - Refresh: same endpoint, `grant_type=refresh_token` + client credentials + refresh token → **new pair; the old access token stops working** (rotation).
- **Scopes** (seen in docs/examples; full catalog in `apiScopes-*.js` chunk, not captured): `profile:read`, `avatar:read`, `banner:read`, `library:read`, `history:read`.
- **Scope of data**: "Series and chapter metadata, plus a user's own profile, avatar, banner, bookmarks and history once they authorize your app. **Chapter pages and cover images aren't available**, and **adult series return 404** and stay out of every list."
- **Endpoints** (all GET, cursor/`hasMore` pagination, dates ISO 8601 UTC):
  - `GET /search` — `q` (req, ≤200 chars), `page` (≤100), `perPage` (≤50) → `{data:[{id,title,englishTitle,type,medium,status,year,url}],page,hasMore}`.
  - `GET /series/:id` — merged series answer as the series they merged into (keep the returned `id`).
  - `GET /series/:id/chapters` — "Chapters from every source, latest first"; `page` (≤1000), `perPage` (default 50, ≤100) → `{data:[{id,title,number,createdAt,sourceId}],page,hasMore}`.
  - `GET /tags` — all tags, one response ("cache it").
  - `GET /me` (`profile:read`) → `{data:{id:cuid2, username, url}}`.
  - `GET /me/avatar` / `GET /me/banner` — URL or null; changes on user change.
  - `GET /me/library` (`library:read`) — bookmarks latest first → `{data:[{series:{id,title,englishTitle,url}, status, addedAt}],page,hasMore}`; status ∈ `Reading, ReReading, PlanToRead, Completed, OnHold, Dropped`.
  - `GET /me/history` (`history:read`) — **last chapter read per series**, latest first → `{data:[{series:{...}, chapter:{id,title,number}, completed:false, readAt}],page,hasMore}`.
- **Errors**: 400 invalid query; 401 missing/invalid/expired token; 403 suspended/in-review/missing scope; 404 not found; **429 over limit → `Retry-After` seconds**.
- **Limits**: sandbox apps share **30 requests/minute** and a shared daily cap across everything you own; approved apps each get their own limit shown on the application page; a "Request increase" button exists. Sandbox: only the owner can authorize; after review approval anyone can. Any OAuth/name/logo/homepage/redirect change → back to review, and **other users' tokens stop working until re-approved**.
- Governance: applications go through the `admin.apiApps` review queue; a support Discord exists (`https://discord.gg/Tj4QmEF4uV`, linked from the developers page).
- **No write scopes exist** in the documented set — progress write-back is not part of the official API.

---

## 4. Q3 — Reading progress semantics

**Storage model** [BUNDLE, fully recovered]:
- Per (manga, chapter, scanlation-variant) row: `{mangaScanlationId, mangaId, chapterId, page, pages, frac, ts, strip, nextChapterId, readMs?, day?, synced?}`.
  - `page` — 0-based page index the reader is on. For novels: `page:0, pages:1, strip:true`.
  - `pages` — total pages of that chapter.
  - `frac` — scroll fraction within the current page/strip (long-strip mode scrolls fractional pages: `mode:'frac'`).
  - `ts` — epoch-ms last-read timestamp (`Date.now()`).
  - `strip` — boolean long-strip vs paged (novels and `forceStrip` series are strip).
  - `nextChapterId` — where the reader would go next.
  - `readMs` — accumulated reading time (optional); `day` — `day(ts)` bucket, used by `user.privateProfile.readTime`.
- **Completion**: marking a chapter read sets `page = pageCount-1, frac = 1` (comics) or `frac:1` (novels). A chapter counts as "read" iff a non-null progress row exists ("unread" filter = `chapters.every(c => c.progress == null)`).
- **Read-position resume**: URL hash `#rs=c:<chapterId>;p:<page>;f:<fraction>;o:<offset>;c:<0|1 comments>`; the inline head script and the reader use it for deep-link resume.
- **Server-side `progress` on chapter rows** (in `/api/manga/page` and `allChapters`): `null` for anonymous [LIVE Nov + Dec]. For the owning user it is the stored progress row (client code reads `e.progress.page` / `e.progress.frac` and falls back to local overrides). Exact server-serialized field set for authed users = [UNKNOWN] (needs a session).
- `mangaPage.startReading` (earliest read marker) and `mangaPage.hasReadHistory` also ride along on the manga page payload.
- **Write path**: `POST /api/read/syncProgress` — batch JSON described in §2.3. The client maintains a **mutation outbox** (zustand store, `queue` + `sent` watermark, flushed on `online` events and on an interval; a sync query runs with `refetchInterval: 20000` while dirty): progress is written continuously while reading and reconciled later. `clearedMangaIds` = "clear history for these series", `deletedChapters` = per-chapter un-read. There is no per-page-px position — position is `(page, frac)` only.

---

## 5. Q4 — Cheap change detection

Measured 2026-12-11 [LIVE], manga `2VgNt` (Witch Hat Atelier, 242 chapter rows across 4 scanlation sources):

| Endpoint | Wire | Raw | Rows | Order | Has createdAt | Notes |
|---|---|---|---|---|---|---|
| `/api/manga/chapters?id=2VgNt&page=1` | **1,198 B** | 5,795 B | 50 (page 1 of 5) | index desc | yes (ISO string) | appears **source-scoped** (row0 idx 95 ≠ global max 132) — pages count = ceil(rows-of-that-source/50) |
| `/api/manga/allChapters?mangaId=2VgNt` | 5,569 B | 41,573 B | **all 242** | **index desc** | yes (epoch-ms) | all sources; rows `{id, scanlationMangaId, title, number, createdAt, index, pageCount, progress, official?}` |
| `/api/manga/info?mangaId=2VgNt` | 3,874 B | 27,708 B | all 242 | **grouped per source** (neither asc nor desc) | **no** | `{id,title,type,medium,isAdult,forceStrip,stripOverrides,chapters:[{id,title,number,index,pageCount,scanId}]}` |
| `/api/manga/page?id=2VgNt` | 22,328 B | 104,150 B | latest 60 | index desc | epoch-ms | full aggregate (recs, reviews, external ids); `hasMoreChapters`, `totalChapterCount` |
| `/api/home2/recentlyUpdated?offset=0&limit=12` | **1,147 B** | 4,563 B | 12 site-wide | recency | `updatedAt` epoch-ms per item | **feed-level wake-up signal**; item = poster card `{id,title,posters...,isAdult,type,medium,mbRating,views,updatedAt}`; no chapter info; semantics of `updatedAt` (chapter vs metadata change) [UNKNOWN] |

- **Chapter identity:** `id` (5-char base62) is the unique key. `index` (position in series, 0-based) is **NOT unique** — scanlation variants share it; `number` also repeats across sources. Public API exposes `sourceId` (the cuid2 scanlation id = internal `scanlationMangaId`).
- **No batch endpoint** exists anywhere (internal or public) for several manga ids per request. The site-wide `home2/*` feeds (`recentlyUpdated`, `hotUpdates`, `rising`, `hotArrivals`, ...) with `offset/limit=12` are the only cheap multi-title signal.
- **Conditional requests: not supported on the dynamic API.** `GET /api/manga/allChapters` with `If-None-Match` + `If-Modified-Since` → **200 with full body** (no etag is ever issued) [LIVE]. CDN images by contrast return clean **304** even with a 7-month-old etag [LIVE].
- **Recommended polling design:** N tracked titles → every cycle, 1 request/title to `chapters?page=1` (1.2 KB, ~170 ms TTFB from US-East) and compare `chapters[0].id` (+ `index`/`createdAt`) against stored state; optionally gate full polls behind `home2/recentlyUpdated` scans (only ids whose `updatedAt` advanced get a per-title check — note the 12-item window and unknown updatedAt semantics make this a heuristic, not a guarantee). Minimum cadence is bounded only by politeness; see §10. All polls are origin round-trips (~110–140 ms `cfOrigin;dur`) — there is no edge cache to be gentle on.

---

## 6. Q5 — Live verification (2026-12-11, anonymous, ATL edge, h2)

13 GETs total (2 initial arg-parse failures sent nothing). `curl --compressed -m 20`, Chrome 131 UA.

| # | Request | Status | TTFB | Wire | content-encoding | Key headers |
|---|---|---|---|---|---|---|
| 1 | `GET /api` | 200 | 186 ms | 102 B | zstd | `x-deployment-slot: blue`, `buildVersion 1796914546`, `upSince 2026-12-10` |
| 2 | `GET /api/auth/me` | **200** | 196 ms | **11 B** | none | body `{"me":null}`; `server-timing: cfOrigin;dur=109`; no set-cookie |
| 3 | `GET /api/manga/page?id=2VgNt` | 200 | 172 ms | 22,328 B | zstd | `cfOrigin;dur=107`, DYNAMIC, no cache-control/etag |
| 4 | `GET /api/manga/allChapters?mangaId=2VgNt` | 200 | 184 ms | 5,569 B | zstd | 242 rows; DYNAMIC |
| 5 | #4 + `If-None-Match`/`If-Modified-Since` | **200 (full body)** | 177 ms | 5,632 B | zstd | **no 304 support on dynamic API** |
| 6 | `GET /api/manga/chapters?id=2VgNt&page=1` | 200 | 177 ms | **1,198 B** | zstd | 50 rows, `pages:5`, index-desc |
| 7 | `GET /api/manga/info?mangaId=2VgNt` | 200 | 163 ms | 3,874 B | zstd | compact rows, source-grouped |
| 8 | `GET /api/home2/recentlyUpdated?offset=0&limit=12` | 200 | 171 ms | 1,147 B | zstd | 12 items + `updatedAt` |
| 9 | `GET /collections/manga/documents/search?q=witch&query_by=title&per_page=3` | 200 | 166 ms | 7,019 B | gzip | raw Typesense envelope |
| 10 | `GET /sw.js` | 200 | 193 ms | 16,198 B | — | current precache manifest (current chunk hashes) |
| 11 | `GET cdn.atsu.moe/static/pages/Y1kCDT/0.webp` + `If-None-Match: "6a270db5-2b50c"` (etag from 2026-06-08) + `Range: bytes=0-1023` | **304** | 189 ms | **0 B** | — | `cf-cache-status: HIT`, `cache-control: public, max-age=31536000, immutable`, `vary: Origin`, `cross-origin-resource-policy: same-site` |
| 12 | `HEAD cdn.atsu.moe/static/posters/N3HO30V76uWZV9iG-small.avif` | 200 | 117 ms | — | — | `content-length: 17448`, `age: 11399192` (~132 d), cf HIT, `etag: "6a6e7e00-4428"`, `accept-ranges: bytes`, **`x-cache-status: MISS` + `x-static-origin: 195.201.194.92:80` (origin leak)**, no Referer requirement |
| 13 | `GET /assets/developersLayout-C_urSVOg.js` | 200 | — | 3,924 B | — | the developer-API documentation chunk (§3.2) |

`server-timing` on every API response: `cfOrigin;dur≈107–118, cfEdge;dur≈2–11, cfTcpRtt;dur≈14–15`. `x-deployment-slot: blue` (Nov: `green`). No request got 403/429; no Cloudflare challenge was ever served to a plain-curl desktop-UA client on either host.

---

## 7. Q6 — Cross-source identity

**[LIVE + artifact]** — from `artifacts/api/api-manga-page-2VgNt.json`, these are **flat fields on `mangaPage`** (not a nested `externalIds` object), quoted exactly:

```json
{
  "id": "2VgNt",
  "anilistId": "98263",
  "apId": "witch-hat-atelier",
  "kitsuId": "38865",
  "annId": "21181",
  "mangaBakaId": "2409",
  "malId": "100035",
  "mangaUpdatesId": "c8mp52y",
  "novelUpdatesId": null,
  "comickHid": "0FWeJR2G",
  "torakaUrl": "https://toraka.com/comics/witch-hat-atelier",
  "kenmeiUrl": "https://www.kenmei.co/series/witch-hat-atelier",
  "creditLinks": []
}
```

Key set: `anilistId` (AniList), `malId` (MyAnimeList), `kitsuId` (Kitsu), `apId` (Anime-Planet slug), `annId` (Anime News Network), `mangaBakaId` (MangaBaka), `mangaUpdatesId` (MangaUpdates), `novelUpdatesId` (NovelUpdates, null for comics), `comickHid` (**Comick `hid` — the direct MangaDex-adjacent link path**; Comick itself mirrors MD ids), `torakaUrl`, `kenmeiUrl`, `creditLinks` (array, empty here). **No direct `mangaDexId` field** — link via `comickHid` (Comick's API exposes the underlying MD uuid) or by title match through AniList/MAL. Note `anime-planet` and `ann` ids are extras most aggregators don't carry — useful for disambiguation. Whether `/api/v1/series/:id` (public API) includes these external ids is [UNKNOWN] — the documented example shows only `{id,title,englishTitle,otherNames,synopsis,type,medium,status,year,authors,tags,url}`.

---

## 8. Q7 — Content pipeline (for using atsu as a reader source)

- **Chapter manifest** `GET /api/read/chapter?mangaId=&chapterId=` (anon OK [LIVE Nov], 560 B→3.2 KB gzipped): `{readChapter:{id, number, title, scanlationMangaId, pages:[{id:"<chapterId>-<n>", number (0-based), image (path), width, height, aspectRatio, spreadStart}]}}`. Zod 400 if params missing.
- **Image URL format**: `https://cdn.atsu.moe` + manifest path. Two generations coexist:
  - legacy: `/static/pages/{chapterId}/{n}.webp` — uniform 800 px-wide strips;
  - current: `/static/pages/{scanlationCuid}/{chapterId}/{contentHash}.avif|.webp|.jpeg` — natural panel heights, per-page dims in the manifest.
- **Formats/sizes**: single baked representation per URL (no `Vary: Accept`, no resize params, `?w=` ignored, ext-swap 404s). Strips ~130–240 KB (legacy) / ~440 KB AVIF (new, taller); covers: `posters/{id}[-small|-medium|-large].{avif|webp|jpg}` (small AVIF ≈ 10–17 KB).
- **Hotlink protection: none.** [LIVE] Fetched with `curl` (no Referer, no cookies) → 200; no signed URLs, no TTL; `cache-control: public, max-age=31536000, immutable` + strong nginx etag + `accept-ranges: bytes` (206 verified Nov) + clean **304** (verified Dec with a months-old etag). `cross-origin-resource-policy: same-site` is the only cross-origin-adjacent header (it does not block direct fetches; only embeds from foreign origins in some browsers — a tracker server-side fetch is unaffected).
- **Not in the official API**: the developer API docs explicitly exclude chapter pages and cover images. An in-reader integration must use the internal RPC (anonymous GETs) and accept that it is unofficial.
- Site-internal readers additionally use blob-mode and a `RangeStrip` progressive loader; both optional.

---

## 9. Q8 — Terms / robots / politeness

From `artifacts/html/robots.txt` (captured 2026-11-10; not re-fetched live to stay in budget):

- `User-agent: *` → `Allow: /`, with `Content-Signal: search=yes, ai-train=no, use=reference` (Cloudflare content-signals preamble; explicit reservation of rights under EU 2019/790 art. 4).
- **All AI/training crawlers explicitly `Disallow: /`** (GPTBot, ClaudeBot, CCBot, Claude-Web, anthropic-ai, Google-Extended, Bytespider, MistralAI, meta-externalagent, and ~25 more).
- `Disallow: /admin`, `Disallow: /mod`. Sitemap: `https://atsu.moe/sitemap.xml` (5 sitemaps; 31,694 `/manga/<id>` URLs — a legal way to enumerate ids).
- No `/terms` or API-policy route exists in the SPA router (only `privacy-policy`). **The developer API page (§3.2) is the de-facto API policy**: server-side bearer use only, per-app rate limits with `Retry-After`, sandbox→review governance, Discord for developers.
- Polite-client guidance derived from all of the above: identify honestly, stay far below the documented sandbox budget (30 req/min is a reasonable self-imposed ceiling for anonymous internal-API polling too), honor `Retry-After` if a 429 ever appears, cache images forever (immutable), use conditional requests only against cdn.atsu.moe, and treat the internal RPC as undocumented (expect breakage; pin behavior to `buildVersion` from `GET /api`).

---

## 10. Q9 — Design input for the tracker's sync integration

### (1) Import library/bookmarks/lists/history/progress — **Feasible (two paths)**
- **Preferred (official):** OAuth2 PKCE against `atsu.moe/oauth/authorize` with scopes `library:read history:read profile:read`; poll `GET /api/v1/me/library` (page/perPage ≤100; `Reading/ReReading/PlanToRead/Completed/OnHold/Dropped` + `addedAt`) and `GET /api/v1/me/history` (last-read chapter per series + `completed` + `readAt`). Caveats: **history is only the latest chapter per series** (no per-chapter read set), no granular `(page,frac)` position, chapter pages/images excluded, **adult series invisible (404)**, requires an approved (non-sandbox) app for anyone other than the app owner.
- **Rich (unofficial, browser-session):** with a session cookie (obtainable only by automating login behind Turnstile — or by importing a cookie from the user's browser): `user.bookmarksPage` (library rows incl. `rating`, `lastRead`, `updatedAt`, `bookmarkStatus`), `user.userMangaLists.getLists` + `getList`, chapter-row `progress` in `allChapters` (full per-chapter read set), `user.privateProfile.readTime`. Risk: automating login means solving Turnstile (`behaviorSignals`/`clientFingerprint` payloads suggest bot-behavior scoring) — do not do this headlessly; the realistic path is "paste your session cookie" or a browser-extension bridge.
- One-shot bulk import without any account link: `user.exportBookmarks` produces CSV/JSON/XML/MAL-XML — but requires the session anyway.

### (2) Track atsu manga for new chapters — **Feasible now, anonymous**
- Lightest per-title check: `GET /api/manga/chapters?id=&page=1` = **1.2 KB wire, ~170 ms**, newest-first 50 rows → compare top `id`/`index`/`createdAt`. Caveat: it appears source-scoped; if a *different* scanlation group updates, use `allChapters` (5.6 KB, all sources, epoch-ms createdAt) as the authoritative check.
- Wake-up optimization: scan `home2/recentlyUpdated` (1.1 KB) each cycle and only per-title-poll ids whose `updatedAt` advanced — but the 12-item window and unknown `updatedAt` semantics mean you still need periodic full per-title polls as a backstop (e.g. recentlyUpdated every 5 min + per-title sweep every 6–24 h).
- Minimum cadence math: at 1 req/title/hour for N=100 titles that's 100 req/h ≈ 1.7 req/min — comfortably under any sane limit and under the documented 30 req/min sandbox ceiling; the cost is ~120 KB/h of origin load. No conditional/304 exists to make this cheaper; every poll costs a full origin hit.
- Public API alternative: `GET /api/v1/series/:id/chapters` (needs only the app secret bearer; documented; latest-first) — use if you want a sanctioned surface, accepting the 30 req/min sandbox cap and the adult-404 behavior.

### (3) atsu as readable content source in the tracker's reader — **Feasible now, anonymous, unofficial**
- `GET /api/read/chapter?mangaId=&chapterId=` → manifest; images: plain GETs to `cdn.atsu.moe` (no referer/cookie/signature needed, immutable, ranged requests supported). Next-chapter prefetch pattern is exactly what the site itself does. Build the chapter link from `/read/{mangaId}/{chapterId}` for attribution/deep-linking. Not covered by the developer API — ToS-risk is low but real; keep request rates human-like and cache images permanently.

### (4) Write reading progress back to atsu — **Feasible-with-user-credentials, unofficial, lowest priority**
- Only mechanism: `POST /api/read/syncProgress` with session cookie; batch rows `{mangaScanlationId, mangaId, chapterId, page, frac, pages, ts, strip, nextChapterId}` + optional `clearedMangaIds`/`deletedChapters`. No developer-API write scope exists. Writes appear not to be per-route Turnstile-gated (the reader fires them continuously, including from the SW outbox), but the session itself is login-Turnstile-protected. Risk of schema churn is real; keep the payload construction isolated.

### Cross-cutting risks
1. **Unversioned internal RPC**: no contract, no OpenAPI; Zod validation is server-side only. The public `/api/v1` is versioned and documented — prefer it wherever it suffices. Watch `GET /api` `buildVersion` (deploy telemetry) to detect churn; route chunks are content-hashed so a route-regex re-extraction from a fresh entry bundle is the migration tool.
2. **Cloudflare**: no challenge hit in ~70+ anonymous requests across two sessions, but bot-management can be tightened any time; keep a realistic UA, low rate, and back off on 403/429.
3. **Session expiry / rotation**: session cookie TTL unknown; the developer API rotates tokens on refresh (old access token dies) — design the tracker's credential store around 1-hour access tokens + refresh.
4. **Turnstile** on login/signup (confirmed) and likely other public writes — makes headless account automation impractical; use the official OAuth for account-linked features.
5. **Adult content**: invisible (404) through the official API; available via internal RPC but only for logged-in users with prefs.
6. **Rate limits**: undocumented for the internal API; 429 headers absent so far. `Retry-After` is documented for the public API.
7. **`updatedAt` semantics** on `home2/*` feeds unknown — treat as a hint, not a guarantee.

---

## Appendix A — Route list corrections vs `rpc-routes.txt`
Param routes missed by the original extraction regex (found in bundles): `imports.jobs[':id']{$get,items.$get,resolve.$post,start.$post}`, `auth.connectedApps[':id'].$delete`, `developers.apps[':id'].$get`, plus `auth.me` (present) and any other `:param` chains in lazy chunks (uploads, mod detail views) not captured.

## Appendix B — Raw evidence locations
- Live probes (2026-12-11): `/tmp/atsu-research/` — `NN-*.hdr` / `NN-*.body` files (untrusted; inspect only).
- Nov 2026 captures: `/home/qed/Projects/atsumaru-reverse/artifacts/` — `api/` payloads, `headers/` dumps, `js/` bundles, `html/robots.txt`.
- Developer API text: `/tmp/atsu-research/developersLayout.body` (verbatim UI strings quoted in §3.2).
