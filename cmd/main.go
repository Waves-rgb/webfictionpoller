package main

import (
	"bytes"
	"compress/gzip"
	"context"
	"crypto/sha256"
	"fmt"
	"log"
	"net/http"
	"os"
	"os/signal"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"time"

	"github.com/andybalholm/brotli"

	"github.com/alexedwards/scs/postgresstore"
	"github.com/alexedwards/scs/sqlite3store"
	"github.com/alexedwards/scs/v2"
	"github.com/go-chi/chi/v5"
	"github.com/go-chi/chi/v5/middleware"
	"github.com/justinas/nosurf"

	"github.com/linuxnoodle/webfictionpoller/internal/api"
	apiv1 "github.com/linuxnoodle/webfictionpoller/internal/api/v1"
	"github.com/linuxnoodle/webfictionpoller/internal/auth"
	"github.com/linuxnoodle/webfictionpoller/internal/blob"
	"github.com/linuxnoodle/webfictionpoller/internal/comics"
	"github.com/linuxnoodle/webfictionpoller/internal/crypto"
	"github.com/linuxnoodle/webfictionpoller/internal/database"
	"github.com/linuxnoodle/webfictionpoller/internal/db"
	"github.com/linuxnoodle/webfictionpoller/internal/handlers"
	"github.com/linuxnoodle/webfictionpoller/internal/httpx"
	"github.com/linuxnoodle/webfictionpoller/internal/logging"
	"github.com/linuxnoodle/webfictionpoller/internal/models"
	"github.com/linuxnoodle/webfictionpoller/internal/plugin"
	_ "github.com/linuxnoodle/webfictionpoller/internal/provider/text/dreamy"
	_ "github.com/linuxnoodle/webfictionpoller/internal/provider/text/noveldex"
	"github.com/linuxnoodle/webfictionpoller/internal/providers"
	"github.com/linuxnoodle/webfictionpoller/internal/static"
	"github.com/linuxnoodle/webfictionpoller/internal/version"
	"github.com/linuxnoodle/webfictionpoller/internal/worker"
)

func main() {
	dbPath := envOrDefault("DB_PATH", "data.db")
	addr := envOrDefault("ADDR", ":8080")
	pollInterval := envOrDefault("POLL_INTERVAL", "15m")
	logDir := envOrDefault("LOG_DIR", "data/logs")

	if err := logging.Init(logDir); err != nil {
		log.Fatalf("failed to init logging: %v", err)
	}
	defer logging.Close()
	logging.Info("starting webfiction_poller")

	// DATABASE_URL overrides DB_PATH when set. Postgres URLs route through
	// pgx; SQLite paths use mattn/go-sqlite3. Both return the dialect-aware
	// wrapper so query code stays portable.
	dbConnStr := dbPath
	if env := os.Getenv("DATABASE_URL"); env != "" {
		dbConnStr = env
	}
	db, err := database.Open(dbConnStr)
	if err != nil {
		logging.Error("failed to init database: %v", err)
		log.Fatalf("failed to init database: %v", err)
	}
	defer db.Close()
	logging.Info("[main] database dialect: %s", db.Dialect())

	vault, err := crypto.OpenVault(envOrDefault("SECRET_KEY_PATH", "data/secret.key"))
	if err != nil {
		logging.Error("failed to init encryption vault: %v", err)
		log.Fatalf("failed to init encryption vault: %v", err)
	}

	sessionManager := scs.New()
	if db.IsPostgres() {
		sessionManager.Store = postgresstore.New(db.SQL())
	} else {
		sessionManager.Store = sqlite3store.New(db.SQL())
	}
	sessionManager.Lifetime = 30 * 24 * time.Hour
	sessionManager.Cookie.HttpOnly = true
	sessionManager.Cookie.SameSite = http.SameSiteLaxMode
	sessionManager.Cookie.Secure = os.Getenv("COOKIE_SECURE") != "false"

	// Providers self-register via init() in internal/providers and internal/comics.
	// Declarative TOML providers are loaded next so they coexist with the
	// compiled-in set.
	declDir := envOrDefault("PROVIDERS_DIR", "data/providers")
	declCount, declErrs := plugin.LoadDeclarativeProviders(declDir, plugin.Default)
	if declCount > 0 {
		logging.Info("[main] loaded %d declarative provider(s) from %s", declCount, declDir)
	}
	for _, e := range declErrs {
		logging.Error("[main] declarative provider load error: %v", e)
	}

	// Derive the runtime list from the global plugin registry.
	providerList := registryTextProviders()
	for _, p := range plugin.Default.ByKind(plugin.KindComic) {
		if cp, ok := p.(comics.ComicProvider); ok {
			handlers.RegisterComicProvider(cp)
		}
	}

	blobStore, err := blob.FromConfig(context.Background(), blob.FromEnv())
	if err != nil {
		logging.Error("failed to init blob store: %v", err)
		log.Fatalf("failed to init blob store: %v", err)
	}
	handlers.SetBlobStore(blobStore)
	logging.Info("blob store initialized: backend=%s", blob.FromEnv().Backend)

	store := handlers.NewStore(db)

	pool := worker.NewWorkerPool(4, providerList, func(seriesID int64, chapters []models.Chapter) {
		_, err := store.InsertChapters(seriesID, chapters)
		if err != nil {
			logging.Error("error inserting chapters for series %d: %v", seriesID, err)
		}
	})

	loadProviderCredentials(store, pool, vault)

	if err := handlers.InitTemplates(); err != nil {
		log.Fatalf("failed to load templates: %v", err)
	}

	faviconCache := handlers.NewFaviconCache()

	h := handlers.NewHandler(store, pool, logDir, vault)

	archiver := worker.NewArchiver(store, providerList, envOrDefault("ARCHIVE_ALL", "false") == "true")
	h.SetArchiver(archiver)

	// v1 API (mobile / iOS). Authenticator falls back to browser sessions so
	// the web UI can call /api/v1/* during the transition.
	apiTokens := api.NewTokenStore(db)
	apiAuth := api.NewAuthenticator(apiTokens, sessionManager)
	v1Server := apiv1.NewServer(db, apiTokens, store)
	v1Server.SetPool(pool)
	v1Server.SetBlobStore(blobStore)

	// Wire worker metrics into the plugins page adapter.
	h.SetPoolMetricsFn(func() map[string]handlers.MetricsView {
		out := make(map[string]handlers.MetricsView, 16)
		for _, m := range pool.MetricsSnapshots() {
			out[m.Name] = handlers.MetricsView{
				LastPollAt:       m.LastPollAt,
				LastErrorAt:      m.LastErrorAt,
				LastError:        m.LastError,
				LastChapterCount: m.LastChapterCount,
				TotalPolls:       m.TotalPolls,
				TotalErrors:      m.TotalErrors,
				TotalChapters:    m.TotalChapters,
			}
		}
		return out
	})
	h.SetTokenStore(apiTokens)
	v1Server.SetPool(pool)

	// Multi-source failover: pool records per-source polling outcomes and
	// auto-promotes the healthiest alternate after AUTO_PROMOTE_THRESHOLD
	// consecutive failures on the primary (default 10; 0 disables).
	pool.SetSourceHealthRecorder(store)
	if n := envOrDefault("AUTO_PROMOTE_THRESHOLD", "10"); n != "" {
		if parsed, err := strconv.Atoi(n); err == nil && parsed >= 0 {
			pool.SetAutoPromoteThreshold(parsed)
		}
	}
	h.SetUserIDResolver(func(r *http.Request) (int64, bool) {
		v := sessionManager.Get(r.Context(), "userID")
		if v == nil {
			return 0, false
		}
		switch t := v.(type) {
		case int64:
			return t, true
		case int:
			return int64(t), true
		}
		return 0, false
	})

	r := chi.NewRouter()
	r.Use(middleware.Logger)
	r.Use(middleware.Recoverer)

	r.Mount("/api/v1", v1Server.Routes(apiAuth.Middleware(true), apiAuth.HasUsersGate(db)))

	r.Group(func(r chi.Router) {
		r.Use(opdsAuth(db, apiTokens))
		r.Get("/opds", h.OPDSRoot)
		r.Get("/opds/cover/{id}", h.OPDSCover)
		r.Get("/opds/epub/{id}", h.OPDSEpub)
		r.Get("/opds/images/{chapterId}/{url}", h.OPDSImage)
		r.Get("/opds/comic/{id}/cbz", h.OPDSComicCBZ)
	})

	r.Group(func(r chi.Router) {
		r.Use(sessionManager.LoadAndSave)
		r.Use(securityHeaders)
		// Web-UI documents revalidate on every navigation so deploys are
		// picked up immediately; JSON partials and static assets are gated by
		// content type and left untouched.
		r.Use(htmlCachePolicy)

		r.Get("/favicon.ico", func(w http.ResponseWriter, r *http.Request) {
			http.Redirect(w, r, "/static/favicons/royalroad.ico", http.StatusFound)
		})
		r.Get("/login", loginPage)
		r.Post("/login", loginBanMiddleware(loginHandler(db, sessionManager)))
		r.Get("/setup", setupPage(db))
		r.Post("/setup", setupHandler(db, sessionManager))

		r.Get("/static/app.css", serveStaticAsset("text/css; charset=utf-8", static.CSS))
		r.Get("/static/htmx.min.js", serveStaticAsset("application/javascript; charset=utf-8", static.HTMX))
		r.Get("/static/alpine.min.js", serveStaticAsset("application/javascript; charset=utf-8", static.Alpine))

		// The service worker and PWA manifest are revalidated on every fetch
		// (no-cache): a new build swaps the interpolated VERSION, and the new
		// SW's activation deletes every older precache in one sweep.
		r.Get("/sw.js", func(w http.ResponseWriter, r *http.Request) {
			w.Header().Set("Content-Type", "application/javascript; charset=utf-8")
			w.Header().Set("Cache-Control", "no-cache")
			w.Header().Set("X-Content-Type-Options", "nosniff")
			w.Write(bytes.ReplaceAll(static.SW, []byte("__BUILD_VERSION__"), []byte(version.Commit())))
		})
		r.Get("/manifest.webmanifest", func(w http.ResponseWriter, r *http.Request) {
			w.Header().Set("Content-Type", "application/manifest+json")
			w.Header().Set("Cache-Control", "no-cache")
			w.Write(static.Manifest)
		})

		r.Get("/static/favicons/{provider}", faviconCache.ServeHTTP)

		r.Post("/logout", logoutHandler(sessionManager))

		r.Group(func(r chi.Router) {
			r.Use(authMiddleware(sessionManager, db))

			r.Get("/", h.Dashboard)
			r.Get("/series/add", h.AddSeriesPage)
			r.Post("/series/add", h.AddSeries)
			r.Get("/series/import", h.ImportOPMLPage)
			r.Post("/series/import", h.ImportOPML)
			r.Get("/series/export", h.ExportOPML)
			r.Get("/series/backup", h.ExportBackup)
			r.Post("/series/backup", h.ImportBackup)
			r.Get("/admin/plugins", h.PluginsPage)
			r.Post("/admin/plugins/poll-interval", h.SavePluginPollInterval)

			// Multi-source management per series.
			r.Get("/admin/series/{id}/sources", h.SourcesPage)
			r.Post("/admin/series/{id}/sources", h.AddSourceForm)
			r.Post("/admin/series/{id}/sources/{sourceID}/promote", h.PromoteSourceForm)
			r.Post("/admin/series/{id}/sources/{sourceID}/toggle", h.ToggleSourceForm)
			r.Post("/admin/series/{id}/sources/{sourceID}/delete", h.DeleteSourceForm)
			r.Get("/admin/providers", h.ProviderConfigPage)
			r.Post("/admin/providers", h.SaveProviderConfig)
			r.Get("/admin/logs", h.LogsPage)
			r.Get("/admin/library", h.LibraryPage)

			r.Get("/api/chapters/time", h.TimePagePartial)
			r.Get("/api/chapters/{id}/preview", h.ChapterPreview)
			r.Post("/api/chapters/{id}/read", h.MarkChapterRead)
			r.Get("/api/logs", h.LogsData)
			r.Post("/api/series/{id}/status", h.UpdateSeriesStatus)
			r.Post("/api/series/{id}/rating", h.UpdateSeriesRating)
			r.Post("/api/series/{id}/read-all", h.MarkAllRead)
			r.Post("/api/read-all", h.MarkAllChaptersRead)
			r.Get("/api/unread-count", h.UnreadCountAPI)
			r.Post("/api/series/{id}/delete", h.DeleteSeries)
			r.Post("/api/series/{id}/sync", h.SyncSeriesNow)
			r.Post("/api/poll", h.PollNow)
			r.Get("/api/poll/progress", h.PollProgress)
			r.Post("/api/providers/check-auth", h.CheckAuthProvider)
			r.Get("/api/providers/password", h.GetProviderPassword)
			r.Post("/api/series/{id}/archive", h.UpdateSeriesArchive)
			r.Post("/api/series/{id}/archive/delete", h.DeleteSeriesArchive)
			r.Post("/api/series/{id}/archive/re-archive", h.ReArchiveSeries)
			r.Get("/api/archive/status", h.ArchiverStatusAPI)
			r.Get("/api/archive/all", h.ArchiveAllAPI)
			r.Post("/api/archive/all", h.ArchiveAllAPI)
			r.Post("/api/archive/run", h.TriggerArchiveNow)
			r.Get("/api/archive/storage", h.StorageInfoAPI)
			r.Delete("/api/reader/chapter/{id}/archive", h.DeleteChapterArchive)
			r.Get("/api/search", h.SearchSeries)
			r.Get("/api/version", h.VersionAPI)
			r.Post("/api/version/check", h.VersionCheckNow)
			r.Post("/api/version/update", h.SelfUpdate)
			r.Get("/admin/version", h.VersionPage)

			r.Get("/admin/tokens", h.TokensPage)
			r.Post("/admin/tokens", h.CreateTokenForm)
			r.Post("/admin/tokens/revoke", h.RevokeTokenForm)

			r.Get("/reader/{id}", h.ReaderPage)
			r.Get("/api/reader/{id}/chapters", h.ReaderChaptersAPI)
			r.Get("/api/reader/chapter/{id}", h.ReaderChapterContentAPI)
			r.Get("/api/reader/chapter/{id}/comments", h.ReaderChapterCommentsAPI)
			r.Post("/api/reader/progress", h.ReaderSaveProgressAPI)
			r.Get("/api/reader/settings", h.ReaderSettingsAPI)
			r.Put("/api/reader/settings", h.ReaderSettingsAPI)

			r.Get("/comics", h.ComicBrowsePage)
			r.Get("/discover", h.DiscoverPage)
			r.Get("/api/discover/search", h.DiscoverSearchAPI)
			r.Get("/comics/read/{id}", h.ComicReaderPage)
			r.Get("/api/comics/search", h.ComicSearchAPI)
			r.Post("/api/comics/series", h.ComicAddSeriesAPI)
			r.Get("/api/comics/library", h.ComicLibraryAPI)
			r.Get("/api/comics/series/{id}", h.ComicSeriesDetailAPI)
			r.Delete("/api/comics/series/{id}", h.ComicDeleteSeriesAPI)
			r.Post("/api/comics/series/{id}/refresh", h.ComicRefreshChaptersAPI)
			r.Post("/api/comics/series/{id}/read-all", h.ComicMarkAllReadAPI)
			r.Post("/api/comics/series/{id}/rating", h.ComicUpdateRatingAPI)
			r.Post("/api/comics/series/{id}/status", h.ComicUpdateStatusAPI)
			r.Get("/api/comics/chapter/{id}/pages", h.ComicChapterPagesAPI)
			r.Post("/api/comics/chapter/{id}/read", h.ComicMarkReadAPI)
			r.Post("/api/comics/chapter/{id}/download", h.ComicDownloadChapterAPI)
			r.Get("/api/comics/chapter/{id}/download/status", h.ComicDownloadStatusAPI)
			r.Post("/api/comics/chapter/{id}/download/cancel", h.ComicDownloadCancelAPI)
			r.Get("/api/comics/chapter/{id}/cbz", h.ComicChapterCBZAPI)
			r.Get("/comics/page/{chapterId}/{pageIndex}", h.ComicServePage)
			r.Post("/api/comics/progress", h.ComicSaveProgressAPI)
		})
	})

	// Middleware chain, outermost first:
	//   nosurf → httpx.Compress → httpx.ServerTiming → Logger → Recoverer → routes
	// nosurf only inspects requests, so compression/timing wrapping is safe.
	// Compress buffers small bodies and skips binary types, so nosurf's
	// cookie-setting responses pass through untouched.
	csrfHandler := nosurf.New(httpx.Compress(httpx.ServerTiming(r)))
	csrfHandler.SetBaseCookie(http.Cookie{
		Path:     "/",
		MaxAge:   31536000,
		HttpOnly: true,
		Secure:   os.Getenv("COOKIE_SECURE") != "false",
		SameSite: http.SameSiteLaxMode,
	})
	csrfHandler.ExemptFunc(func(r *http.Request) bool {
		if strings.HasPrefix(r.URL.Path, "/api/v1/") {
			return true // bearer-token API; CSRF does not apply
		}
		return r.Method == "GET" || r.Method == "HEAD" || r.Method == "OPTIONS"
	})

	interval, err := time.ParseDuration(pollInterval)
	if err != nil {
		log.Fatalf("invalid POLL_INTERVAL: %v", err)
	}

	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()

	scheduler := newScheduler(interval, store, pool, logDir)
	go scheduler.start(ctx)

	// Comic polling runs on its own interval (default 1h) — manga update
	// cadence is much slower than text fiction. Per-provider interval overrides
	// arrive in Phase 4; for now one global interval governs all comic providers.
	comicInterval := envOrDefault("COMIC_POLL_INTERVAL", "1h")
	comicDur, err := time.ParseDuration(comicInterval)
	if err != nil || comicDur == 0 {
		logging.Error("[main] invalid COMIC_POLL_INTERVAL %q, falling back to 1h: %v", comicInterval, err)
		comicDur = time.Hour
	}
	comicSched := newComicScheduler(comicDur, store)
	go comicSched.start(ctx)

	archiveInterval := envOrDefault("ARCHIVE_INTERVAL", "1h")
	archiveDur, _ := time.ParseDuration(archiveInterval)
	if archiveDur == 0 {
		archiveDur = time.Hour
	}
	go archiver.Run(ctx, archiveDur)

	logging.Info("starting server on %s (poll interval: %s)", addr, interval)
	server := &http.Server{Addr: addr, Handler: csrfHandler}

	go func() {
		sigCh := make(chan os.Signal, 1)
		signal.Notify(sigCh, syscall.SIGINT, syscall.SIGTERM)
		sig := <-sigCh
		logging.Info("received signal %s, shutting down...", sig)
		cancel()
		shutdownCtx, shutdownCancel := context.WithTimeout(context.Background(), 10*time.Second)
		defer shutdownCancel()
		if err := server.Shutdown(shutdownCtx); err != nil {
			logging.Error("server shutdown error: %v", err)
		}
	}()

	if err := server.ListenAndServe(); err != nil && err != http.ErrServerClosed {
		log.Fatalf("server error: %v", err)
	}

	pool.Stop()
	logging.Info("shutdown complete")
}

func envOrDefault(key, def string) string {
	if v := os.Getenv(key); v != "" {
		return v
	}
	return def
}

// registryTextProviders returns every registered text provider that implements
// the legacy providers.Provider interface. This is the bridge between the new
// plugin.Registry and the existing worker pool / handlers, which still consume
// providers.Provider. As those consumers migrate to plugin capability
// interfaces directly, this helper goes away.
func registryTextProviders() []providers.Provider {
	var out []providers.Provider
	for _, p := range plugin.Default.ByKind(plugin.KindText) {
		if lp, ok := p.(providers.Provider); ok {
			out = append(out, lp)
		} else {
			logging.Error("[main] text provider %q does not implement legacy providers.Provider interface; skipping", p.Meta().Name)
		}
	}
	if len(out) == 0 {
		logging.Error("[main] no text providers registered; check that internal/providers is imported")
	}
	return out
}

func securityHeaders(next http.Handler) http.Handler {
	csp := "default-src 'self'; " +
		"script-src 'self' 'unsafe-inline' 'unsafe-eval' https://static.cloudflareinsights.com; " +
		"style-src 'self' 'unsafe-inline' https://fonts.googleapis.com; " +
		"img-src 'self' data: https:; " +
		"font-src 'self' https://fonts.gstatic.com data:; " +
		"connect-src 'self' https://api.mangadex.org https://*.mangadex.network; " +
		"frame-ancestors 'none'"
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Security-Policy", csp)
		w.Header().Set("X-Content-Type-Options", "nosniff")
		w.Header().Set("X-Frame-Options", "DENY")
		w.Header().Set("Referrer-Policy", "strict-origin-when-cross-origin")
		if r.TLS != nil || r.Header.Get("X-Forwarded-Proto") == "https" {
			w.Header().Set("Strict-Transport-Security", "max-age=31536000; includeSubDomains")
		}
		next.ServeHTTP(w, r)
	})
}

// serveStaticAsset returns a handler for one embedded asset. The ETag is the
// strong sha256 of the bytes (first 16 hex digits), computed once at startup;
// matching If-None-Match requests get an empty 304 that keeps the ETag and
// cache policy. Assets are referenced with ?v=<commit> query strings, so a
// year of immutable caching is safe: the URL changes whenever the content
// does across builds.
// serveStaticAsset returns a handler for one embedded asset. The assets are
// fixed bytes, so the brotli/gzip variants are rendered once at startup
// (atsu.moe pre-renders at upload; same principle) instead of paying encoder
// CPU on every cold request. The ETag is the strong sha256 of the identity
// bytes; all variants share it, which is safe because it is only a validator,
// never a content descriptor.
func serveStaticAsset(contentType string, body []byte) http.HandlerFunc {
	etag := strongAssetETag(body)
	br := brotliBytes(body)
	gz := gzipBytes(body)
	return func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", contentType)
		w.Header().Set("Etag", etag)
		w.Header().Set("Cache-Control", httpx.CacheImmutable)
		w.Header().Set("Vary", "Accept-Encoding")
		if etagMatches(r.Header.Get("If-None-Match"), etag) {
			w.WriteHeader(http.StatusNotModified)
			return
		}
		switch negotiateEncoding(r.Header.Get("Accept-Encoding")) {
		case "br":
			w.Header().Set("Content-Encoding", "br")
			w.WriteHeader(http.StatusOK)
			w.Write(br)
		case "gzip":
			w.Header().Set("Content-Encoding", "gzip")
			w.WriteHeader(http.StatusOK)
			w.Write(gz)
		default:
			w.WriteHeader(http.StatusOK)
			w.Write(body)
		}
	}
}

// negotiateEncoding picks the best pre-rendered representation: brotli, then
// gzip, then identity. q=0 disables an encoding.
func negotiateEncoding(header string) string {
	best, bestQ := "", -1.0
	for _, part := range strings.Split(header, ",") {
		part = strings.TrimSpace(part)
		if part == "" {
			continue
		}
		token, q := part, 1.0
		if i := strings.IndexByte(part, ';'); i >= 0 {
			token = strings.TrimSpace(part[:i])
			for _, param := range strings.Split(part[i+1:], ";") {
				param = strings.TrimSpace(param)
				if strings.HasPrefix(param, "q=") {
					if v, err := strconv.ParseFloat(param[2:], 64); err == nil {
						q = v
					}
				}
			}
		}
		if token != "br" && token != "gzip" {
			continue
		}
		if q > bestQ || (q == bestQ && token == "br" && best != "br") {
			best, bestQ = token, q
		}
	}
	if bestQ <= 0 {
		return ""
	}
	return best
}

func brotliBytes(body []byte) []byte {
	var buf bytes.Buffer
	w := brotli.NewWriterOptions(&buf, brotli.WriterOptions{Quality: 5})
	w.Write(body)
	w.Close()
	return buf.Bytes()
}

func gzipBytes(body []byte) []byte {
	var buf bytes.Buffer
	w := gzip.NewWriter(&buf)
	w.Write(body)
	w.Close()
	return buf.Bytes()
}

// strongAssetETag returns a strong validator holding the first 16 hex digits
// of the SHA-256 of body.
func strongAssetETag(body []byte) string {
	sum := sha256.Sum256(body)
	return fmt.Sprintf(`"%x"`, sum[:8])
}

// etagMatches reports whether an If-None-Match header value matches etag:
// comma-separated lists are honoured, weak markers ignored, "*" matches all.
func etagMatches(ifNoneMatch, etag string) bool {
	for _, entry := range strings.Split(ifNoneMatch, ",") {
		entry = strings.TrimPrefix(strings.TrimSpace(entry), "W/")
		if entry == "*" || entry == etag {
			return true
		}
	}
	return false
}

// htmlCacheWriter stamps the document cache policy on text/html responses
// just before they commit. Handlers keep control: an explicit Cache-Control
// already set downstream is never overridden, and non-HTML content types
// (JSON partials, favicons) pass through untouched.
type htmlCacheWriter struct {
	w       http.ResponseWriter
	stamped bool
}

func (h *htmlCacheWriter) Header() http.Header { return h.w.Header() }

func (h *htmlCacheWriter) WriteHeader(code int) {
	h.stamp()
	h.w.WriteHeader(code)
}

func (h *htmlCacheWriter) Write(p []byte) (int, error) {
	h.stamp()
	return h.w.Write(p)
}

// Flush implements http.Flusher, stamping first so the header rides along
// with the first committed bytes.
func (h *htmlCacheWriter) Flush() {
	h.stamp()
	if f, ok := h.w.(http.Flusher); ok {
		f.Flush()
	}
}

// Unwrap lets http.ResponseController reach the wrapped writer.
func (h *htmlCacheWriter) Unwrap() http.ResponseWriter { return h.w }

func (h *htmlCacheWriter) stamp() {
	if h.stamped {
		return
	}
	h.stamped = true
	ct := h.w.Header().Get("Content-Type")
	if strings.HasPrefix(ct, "text/html") && h.w.Header().Get("Cache-Control") == "" {
		h.w.Header().Set("Cache-Control", httpx.CacheHTML)
	}
}

// htmlCachePolicy wraps the web-UI route group: documents render fresh on
// every navigation (no-cache, must-revalidate) while the API and OPDS mounts
// — outside this group — and static assets (non-HTML types) are unaffected.
func htmlCachePolicy(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		next.ServeHTTP(&htmlCacheWriter{w: w}, r)
	})
}

type loginBan struct {
	mu    sync.Mutex
	fails map[string]int
	bans  map[string]time.Time
}

var loginBans = &loginBan{
	fails: make(map[string]int),
	bans:  make(map[string]time.Time),
}

func init() {
	go func() {
		for range time.Tick(5 * time.Minute) {
			loginBans.mu.Lock()
			loginBans.fails = make(map[string]int)
			now := time.Now()
			for ip, t := range loginBans.bans {
				if now.Sub(t) > 15*time.Minute {
					delete(loginBans.bans, ip)
				}
			}
			loginBans.mu.Unlock()
		}
	}()
}

func clientIP(r *http.Request) string {
	if fwd := r.Header.Get("X-Forwarded-For"); fwd != "" {
		return fwd
	}
	return r.RemoteAddr
}

func (lb *loginBan) isBanned(ip string) bool {
	lb.mu.Lock()
	defer lb.mu.Unlock()
	if t, ok := lb.bans[ip]; ok {
		if time.Since(t) < 15*time.Minute {
			return true
		}
		delete(lb.bans, ip)
	}
	return false
}

func (lb *loginBan) recordFail(ip string) {
	lb.mu.Lock()
	defer lb.mu.Unlock()
	lb.fails[ip]++
	if lb.fails[ip] >= 5 {
		lb.bans[ip] = time.Now()
		delete(lb.fails, ip)
		logging.Info("[auth] banned %s for 15m after %d failed logins", ip, 5)
	}
}

func loginBanMiddleware(next http.HandlerFunc) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		ip := clientIP(r)
		if loginBans.isBanned(ip) {
			http.Error(w, "forbidden", http.StatusForbidden)
			return
		}
		next(w, r)
	}
}

func loadProviderCredentials(store *handlers.Store, pool *worker.WorkerPool, vault *crypto.Vault) {
	for name, p := range pool.AllProviders() {
		if !p.RequiresAuth() {
			continue
		}
		pc, err := store.GetProviderConfig(name)
		if err != nil || pc == nil {
			continue
		}

		if lr, ok := p.(providers.LoginRefresher); ok {
			providerName := name
			lr.SetCredentialSource(func() (string, string, bool) {
				fresh, err := store.GetProviderConfig(providerName)
				if err != nil || fresh == nil {
					return "", "", false
				}
				if fresh.Username == "" || fresh.EncryptedPassword == "" {
					return "", "", false
				}
				plainPass, err := vault.Decrypt(fresh.EncryptedPassword)
				if err != nil {
					logging.Error("failed to decrypt password for %s during re-login: %v", providerName, err)
					return "", "", false
				}
				return fresh.Username, plainPass, true
			})
		}

		if pc.Username != "" && pc.EncryptedPassword != "" && p.SupportsLogin() {
			plainPass, err := vault.Decrypt(pc.EncryptedPassword)
			if err != nil {
				logging.Error("warning: failed to decrypt password for %s: %v", name, err)
			} else if err := p.Login(pc.Username, plainPass); err != nil {
				logging.Error("warning: login failed for %s: %v", name, err)
			} else {
				continue
			}
		}

		if pc.CookieData != "" {
			if err := p.SetCookies(pc.CookieData); err != nil {
				logging.Error("warning: failed to set cookies for %s: %v", name, err)
			}
		}
	}
}

func authMiddleware(sm *scs.SessionManager, db *db.DB) func(http.Handler) http.Handler {
	return func(next http.Handler) http.Handler {
		return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			hasUsers, err := auth.HasUsers(db)
			if err == nil && !hasUsers {
				http.Redirect(w, r, "/setup", http.StatusSeeOther)
				return
			}
			if sm.Get(r.Context(), "userID") == nil {
				http.Redirect(w, r, "/login", http.StatusSeeOther)
				return
			}
			next.ServeHTTP(w, r)
		})
	}
}

// opdsAuth gates /opds/* behind either HTTP Basic (for traditional OPDS
// readers likemarvin, Booky) or a bearer token (for the iOS app and any
// /api/v1 client). Basic auth checks the users table directly; bearer
// auth consults the api.TokenStore. Both forms return 401 with a Basic
// challenge on failure so OPDS readers that only speak Basic still work.
func opdsAuth(db *db.DB, tokens *api.TokenStore) func(http.Handler) http.Handler {
	return func(next http.Handler) http.Handler {
		return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			hasUsers, err := auth.HasUsers(db)
			if err == nil && !hasUsers {
				next.ServeHTTP(w, r)
				return
			}
			// Bearer token path.
			if h := r.Header.Get("Authorization"); strings.HasPrefix(h, "Bearer ") {
				tok := strings.TrimSpace(strings.TrimPrefix(h, "Bearer "))
				if t, lerr := tokens.LookupToken(r.Context(), tok); lerr == nil && t != nil {
					next.ServeHTTP(w, r)
					return
				}
			}
			// Basic auth path.
			username, password, ok := r.BasicAuth()
			if ok {
				if _, aerr := auth.Authenticate(db, username, password); aerr == nil {
					next.ServeHTTP(w, r)
					return
				}
			}
			w.Header().Set("WWW-Authenticate", `Basic realm="WebFiction Poller OPDS"`)
			http.Error(w, "Unauthorized", http.StatusUnauthorized)
		})
	}
}

func loginPage(w http.ResponseWriter, r *http.Request) {
	handlers.RenderLoginPage(w, r, nil)
}

func loginHandler(db *db.DB, sm *scs.SessionManager) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		username := r.FormValue("username")
		password := r.FormValue("password")
		id, err := auth.Authenticate(db, username, password)
		if err != nil {
			loginBans.recordFail(clientIP(r))
			handlers.RenderLoginPage(w, r, map[string]interface{}{"Error": "Invalid username or password"})
			return
		}
		sm.Put(r.Context(), "userID", id)
		sm.Put(r.Context(), "username", username)
		http.Redirect(w, r, "/", http.StatusSeeOther)
	}
}

func setupPage(db *db.DB) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		hasUsers, err := auth.HasUsers(db)
		if err == nil && hasUsers {
			http.Redirect(w, r, "/login", http.StatusSeeOther)
			return
		}
		handlers.RenderSetupPage(w, r, nil)
	}
}

func setupHandler(db *db.DB, sm *scs.SessionManager) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		hasUsers, err := auth.HasUsers(db)
		if err == nil && hasUsers {
			http.Redirect(w, r, "/login", http.StatusSeeOther)
			return
		}
		username := r.FormValue("username")
		password := r.FormValue("password")
		confirm := r.FormValue("confirm_password")
		if username == "" || password == "" {
			handlers.RenderSetupPage(w, r, map[string]interface{}{"Error": "Username and password are required"})
			return
		}
		if password != confirm {
			handlers.RenderSetupPage(w, r, map[string]interface{}{"Error": "Passwords do not match"})
			return
		}
		if err := auth.CreateUser(db, username, password); err != nil {
			handlers.RenderSetupPage(w, r, map[string]interface{}{"Error": "Failed to create account"})
			return
		}
		id, err := auth.Authenticate(db, username, password)
		if err != nil {
			http.Redirect(w, r, "/login", http.StatusSeeOther)
			return
		}
		sm.Put(r.Context(), "userID", id)
		sm.Put(r.Context(), "username", username)
		logging.Info("initial account %q created", username)
		http.Redirect(w, r, "/", http.StatusSeeOther)
	}
}

func logoutHandler(sm *scs.SessionManager) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		sm.Destroy(r.Context())
		http.Redirect(w, r, "/login", http.StatusSeeOther)
	}
}

// scheduler periodically polls every active text series. Each provider's
// polling interval is resolved independently: settings override
// `poll_interval:<name>` → provider Meta.PollIntervalDefault → global
// POLL_INTERVAL. A wake ticker fires frequently enough that the shortest
// interval is honored (default every 1m), and providers whose interval has
// not elapsed are skipped on a given wake.
type scheduler struct {
	globalInterval time.Duration
	wakeInterval   time.Duration
	store          *handlers.Store
	pool           *worker.WorkerPool
	logDir         string

	mu       sync.Mutex
	lastPoll map[string]time.Time
}

func newScheduler(interval time.Duration, store *handlers.Store, pool *worker.WorkerPool, logDir string) *scheduler {
	return &scheduler{
		globalInterval: interval,
		wakeInterval:   wakeIntervalFor(interval),
		store:          store,
		pool:           pool,
		logDir:         logDir,
		lastPoll:       make(map[string]time.Time),
	}
}

// wakeIntervalFor picks the scheduler wake cadence: the smaller of the global
// interval and 1 minute. Capped at 1m so a long global interval (e.g. 1h)
// still lets per-provider overrides like "30m" fire close to on time.
func wakeIntervalFor(global time.Duration) time.Duration {
	const floor = time.Minute
	if global <= 0 || global < floor {
		return floor
	}
	return floor
}

func (s *scheduler) start(ctx context.Context) {
	s.runPoll(ctx, true)

	ticker := time.NewTicker(s.wakeInterval)
	defer ticker.Stop()

	for {
		select {
		case <-ctx.Done():
			logging.Info("[scheduler] stopping")
			return
		case <-ticker.C:
			s.runPoll(ctx, false)
		}
	}
}

// intervalFor resolves the per-provider polling interval using the precedence:
// settings > Meta.PollIntervalDefault > global.
func (s *scheduler) intervalFor(providerName string) time.Duration {
	if key := "poll_interval:" + providerName; key != "" {
		if v := s.store.GetSetting(key); v != "" {
			if d, err := time.ParseDuration(v); err == nil && d > 0 {
				return d
			}
		}
	}
	if p, ok := s.pool.GetProvider(providerName); ok {
		if pp, ok := p.(plugin.Provider); ok {
			if d := pp.Meta().PollIntervalDefault; d != "" {
				if parsed, err := time.ParseDuration(d); err == nil && parsed > 0 {
					return parsed
				}
			}
		}
	}
	return s.globalInterval
}

// providerDue reports whether providerName should be polled now, and records
// the poll time if so. force=true bypasses the interval check (used for the
// initial boot poll and manual triggers).
func (s *scheduler) providerDue(providerName string, force bool) bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	last := s.lastPoll[providerName]
	if !force && time.Since(last) < s.intervalFor(providerName) {
		return false
	}
	s.lastPoll[providerName] = time.Now()
	return true
}

func (s *scheduler) runPoll(ctx context.Context, force bool) {
	logging.RotateIfNeeded(s.logDir)
	select {
	case <-ctx.Done():
		return
	default:
	}

	all, err := s.store.GetAllActiveSeries()
	if err != nil {
		logging.Error("[scheduler] error fetching series: %v", err)
		return
	}

	// Bucket series by provider so we can skip whole providers at once when
	// their interval hasn't elapsed.
	byProvider := make(map[string][]models.Series)
	for _, ser := range all {
		byProvider[ser.ProviderName] = append(byProvider[ser.ProviderName], ser)
	}

	queued := 0
	for providerName, series := range byProvider {
		select {
		case <-ctx.Done():
			return
		default:
		}
		p, ok := s.pool.GetProvider(providerName)
		if !ok {
			continue
		}
		if !s.providerDue(providerName, force) {
			continue
		}
		for _, ser := range series {
			// Look up the series' source list for multi-source failover.
			// When the series has only one source (the common case), we
			// still attach it so processJob records per-source health.
			sources, err := s.store.ActiveSourcesForPoll(ser.ID)
			if err != nil {
				logging.Error("[scheduler] load sources for series %d: %v", ser.ID, err)
			}
			s.pool.Submit(worker.Job{Series: ser, Provider: p, Sources: sources})
			queued++
		}
	}
	if queued > 0 {
		logging.Info("[scheduler] queued %d series across %d providers", queued, len(byProvider))
	}
}

// comicScheduler periodically refreshes the chapter list for every tracked
// comic series. It does not fetch page images — that's the archiver / explicit
// download flow. Discovered chapters land in comic_chapters for the library
// view to surface as "new".
type comicScheduler struct {
	interval time.Duration
	store    *handlers.Store
}

func newComicScheduler(interval time.Duration, store *handlers.Store) *comicScheduler {
	return &comicScheduler{interval: interval, store: store}
}

func (s *comicScheduler) start(ctx context.Context) {
	s.runPoll(ctx)
	ticker := time.NewTicker(s.interval)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			logging.Info("[comic-scheduler] stopping")
			return
		case <-ticker.C:
			s.runPoll(ctx)
		}
	}
}

func (s *comicScheduler) runPoll(ctx context.Context) {
	select {
	case <-ctx.Done():
		return
	default:
	}
	all, err := s.store.ListComicSeries()
	if err != nil {
		logging.Error("[comic-scheduler] list series: %v", err)
		return
	}
	logging.Info("[comic-scheduler] refreshing %d comic series", len(all))
	for _, cs := range all {
		select {
		case <-ctx.Done():
			return
		default:
		}
		p, ok := handlers.LookupComicProvider(cs.ProviderName)
		if !ok {
			logging.Error("[comic-scheduler] provider %q not registered for %q", cs.ProviderName, cs.Title)
			continue
		}
		n, err := s.store.RefreshComicChapters(cs.ID, p, cs.SourceID)
		if err != nil {
			logging.Error("[comic-scheduler] refresh %q: %v", cs.Title, err)
			continue
		}
		if n > 0 {
			logging.Info("[comic-scheduler] %q: %d new chapter(s)", cs.Title, n)
		}
	}
}
