# webfictionpoller

One inbox for every serial you follow: webfictionpoller polls each source you
track on a polite schedule, tells you what actually arrived, keeps your place,
and serves your whole library for reading — in the browser, through OPDS, or
over the versioned JSON API your existing clients already speak.

This is the Rust rewrite: one static binary (`webfictionpoller`) backed by
SQLite (default) or Postgres 16, with filesystem blob storage and a strict-CSP
web UI. The legacy Go implementation lives on `master` and stays there until
the cutover is confirmed (see [the legacy tree](#the-legacy-go-tree)).

## Quick start (SQLite)

```bash
docker compose up -d          # app only by default; see docker-compose.yml
```

or straight on the host:

```bash
./webfictionpoller user add owner     # password on stdin, 8+ characters
./webfictionpoller serve              # listens on :8080, data in ./data
```

First visit asks you to create the account (the same `/setup` page the binary
would have shown). Data lives under `data/`: the SQLite file, chapter text,
images, covers and the HTTP cache. `data/secret.key` seals stored provider
passwords and cookies and atsu.moe tokens — put it on a volume that survives
container replacement; losing it loses every sealed secret.

## Postgres

Set `DATABASE_URL` (or `WFP_STORE__DATABASE_URL`) to a `postgres://` URL and
it wins over the SQLite path, exactly as in the legacy deployment. Migrations
run on start-up; `postgres:16` is the supported server.

## Import and cutover

Bring a legacy database along rather than starting over. The new store is a
**new, empty database**: the two schemas share table names, so the importer
will not carry anything into the legacy app's live database. Connection
strings go through the environment, so no password lands on a command line:

```bash
export WFP_LEGACY_URL=postgres://…    # the legacy database (or a path to its SQLite file)
export WFP_TARGET_URL=postgres://…    # the new one; default: this instance's own store
export WFP_BLOB_DIR=/data/blobs       # default: this instance's own blobs
./webfictionpoller import --dry-run   # counts everything it would carry
./webfictionpoller import             # works, sources, chapters, read flags,
                                      # accounts, tokens, provider passwords
./webfictionpoller import --verify-only
```

Comic page files are taken from the old blob root with `--legacy-blobs DIR`,
and `--json FILE` keeps the full report. Passwords are verified against the
legacy hashes and re-hashed on the first sign-in; tokens likewise on first
use; a provider password is sealed again with this server's key.

Cutover of the compose stack, in order:

1. Create the new database beside the legacy one (`createdb -O wfp webfictionpoller_next`).
2. Run the import from the new image, once as a dry run, then for real, then `--verify-only`.
3. Move `secret.key` onto a volume before anything else is recreated: it is the only thing that opens sealed secrets, and in the legacy image it lives in the container's writable layer.
4. Point the `app` service at the new image with `DATABASE_URL` naming the new database, and start it in place of the old one.

The import takes under a minute for a library of 32,000 chapters, most of
it the per-row bookkeeping the live updates depend on. Because the old app
keeps polling until it stops, stop it before the import that counts and run
that one last: the switch is that import plus a start.

To roll back, start the old image again: the legacy database was never
written to.

## Commands

| Command | What it does |
|---|---|
| `serve` (default) | Poll, sync and serve until stopped |
| `import` | Carry a legacy database into this one (`--dry-run`, `--verify-only`, `--json FILE`, `--legacy-blobs DIR`) |
| `check` | Poll every source once, wait for the queue to empty, exit (`--wait MINUTES`) |
| `user add NAME` / `user set-password NAME` / `user ls` | Manage accounts; passwords are read from stdin |
| `provider ls` / `provider set PROVIDER` | Cookies, login and password per provider; the password from stdin; cookies and password sealed at rest |

## Configuration

An optional TOML file (`WFP_CONFIG`, else `webfictionpoller.toml` in the
working directory) and `WFP_<SECTION>__<KEY>` environment variables
(`WFP_SERVER__ADDR=0.0.0.0:8080`, `WFP_SYNC__WORKERS=6`, …). The names the
legacy deployment already sets are still honoured, so an existing compose file
starts this binary unchanged:

| Legacy variable | Meaning |
|---|---|
| `ADDR` | Listen address (`:8080`) |
| `DATABASE_URL` | Postgres URL; wins over `DB_PATH` |
| `DB_PATH` | SQLite file (`data/wfp.db`) |
| `STORAGE_FS_ROOT` | Blob root (`data/blobs`) |
| `PROVIDERS_DIR` | Declarative TOML providers (`data/providers`) |
| `SECRET_KEY_PATH` | The key that opens sealed secrets (`data/secret.key`) |
| `LOG_DIR` | Optional daily log file beside the console output; the newest 14 are kept |
| `COOKIE_SECURE` | `false` allows cookies over plain HTTP; anything else forces `Secure` |
| `FLARESOLVERR_URL` | A FlareSolverr sidecar, `http://flaresolverr:8191` |

One setting has no legacy name and matters before a first start against real
data: `WFP_HTTP__FETCHING=false` makes the server refuse every outbound
request and log what it would have asked for, so nothing reaches any site
while a deployment is rehearsed. The line printed at startup then ends with
`fetching off`.

A source carried over by `import` starts as already listed: its first poll is
the steady-state one (a feed), never the full listing a newly tracked work
gets. FlareSolverr runs a browser; the server never gives it more than one
request at a time, and on a host of a few GB the container should have a
memory limit of its own.

Everything else (poll workers, cadences, atsu.moe, housekeeping, log format)
is documented by the structs in `crates/wf-app/src/config.rs` — the code is
the authority.

## API surfaces kept

Clients written against the Go app keep working:

- **`/api/v1`** — the legacy JSON API: `/auth/login`, `/tokens`, `/library`,
  `/chapters`, `/read`, `/unread-count`, `/poll/now`, `/discover/*`,
  `/downloads/comics/*`, `/meta` (build version for reload-on-deploy),
  `/openapi.json`. Bearer tokens (`wfp_…`) authenticate; issue one at
  `/api/v1/tokens` or through the Tokens page.
- **OPDS 1.2** — `/opds` (Basic or bearer auth), with EPUB and CBZ
  acquisition.
- **OPML** — import/export on `/api/v2` alongside a versioned JSON backup.
- **Ops** — `/healthz`, `/readyz`, `/metrics`.

The new server-rendered UI and its `/api/v2` JSON API are documented in
`docs/ARCHITECTURE.md`.

## iOS app (native SwiftUI via xtool + installable PWA)

### Native iOS app (`ios/`)

Built with Swift 6 / SwiftUI for iOS 17+ using [xtool](https://github.com/xtool-org/xtool)
(cross-compiles `arm64-apple-ios` directly from Linux without Xcode):

```bash
cd ios
swift test                             # unit tests for WebFictionCore (Linux or macOS)
xtool dev build                        # builds xtool/WebFiction.app (arm64-apple-ios)
xtool dev build -c release --ipa       # packages xtool/WebFiction.ipa
xtool dev run                          # builds, signs and installs to a connected iPhone
```

Speaks `/api/v2` (with Keychain bearer auth via `/api/v1/auth/login`), live SSE
`/api/v2/events` sync, Inbox & Library with **Quick Drop** + **Dropped** view,
Work controls & multi-source management, **Prose reader** (`WKWebView` with
offline/authenticated `/img/*` scheme handler, text-anchor progress sync,
headless Cloudflare fetch fallback + server push-cache, and background **TTS
audiobook** with Lock Screen controls), **Comic/Manga reader** (Vertical, Paged
LTR & Paged RTL with pinch zoom), **Discover** streaming SSE metasearch,
on-device offline cache & download manager, durable offline sync outbox, and
**atsu.moe** / engine / job / token controls.

### Installable Safari PWA

Open webfictionpoller in Safari on iOS (over HTTPS, e.g. via your reverse proxy
or Tailscale HTTPS) and choose **Share → Add to Home Screen**:

- Runs full-screen (`standalone`) with Home Screen PNG icons, safe-area insets
  for the Dynamic Island / Home Indicator, and a theme-matched status bar.
- Opened chapters, comic pages, inline `/img/*` assets and works saved with
  **Save to this device** stay readable offline; `/offline.html` lists every
  locally cached chapter when there is no signal.
- Scroll progress and mark-read / mark-unread actions made offline queue in a
  durable on-device outbox and sync automatically on reconnect.

Note: iOS Safari requires HTTPS (or `localhost`) to activate the service worker
and on-device Cache Storage.

## Sources

| Site | How |
|---|---|
| Royal Road | RSS + fiction page, body-hash diff |
| SpaceBattles / SufficientVelocity / QuestionableQuesting | XenForo threadmarks RSS (conditional GET) |
| FanFiction.net | chapter page + `If-Modified-Since` |
| Archive of Our Own | HTML, heavily rate-limited |
| MangaDex | API |
| atsu.moe | API |
| NovelDex, Dreamy Translations | API / HTML |
| Any simple site | declarative TOML provider in `PROVIDERS_DIR` (see `docs/provider.example.toml`) |

Everything polls through one fetch pipeline with conditional GETs, per-host
rate limits and an escalation ladder — an unchanged source costs one 304 or a
small body diff, never a re-crawl.

## The legacy Go tree

`master` still holds the Go implementation and its `Dockerfile` /
`docker-compose.yml`; this branch replaces them. The Go tree stays untouched
until the owner has run the new image against imported data and confirmed the
cutover. Until then `master` remains the branch the production server builds
from, and the rewrite lives under `rework/*` branches.

## Development

- Toolchain pinned in `rust-toolchain.toml`; build with `--locked`.
- Gates before every commit: `cargo fmt --all`, `cargo clippy -p <crate>
  --all-targets --locked -- -D warnings`, `cargo test -p <crate> --locked`.
- Store/sync/import tests run against Postgres 16 when `WFP_TEST_PG` is set to
  a URL; SQLite scratch files otherwise.
- UI assets: `cd ui && pnpm install && pnpm typecheck && node esbuild.config.mjs`.
  Commit what it writes under `crates/wf-ui/assets`: the binary embeds those.
- Every page with demonstration data, without a database:
  `cargo run -p wf-ui --example preview --locked`, then open
  <http://127.0.0.1:4300>.
- Benchmarks (hot read paths at library scale):
  `cargo run -p wf-app --example bench --release --locked`.
- CI: `.github/workflows/ci.yml` (format, lint, tests on both databases, the UI
  assets — including that what is committed under `crates/wf-ui/assets` is what
  the sources build). `.github/workflows/image.yml` publishes the image from
  `master` only.

## License

MIT
