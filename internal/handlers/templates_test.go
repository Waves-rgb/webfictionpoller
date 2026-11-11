package handlers

import (
	"bytes"
	"encoding/json"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/linuxnoodle/webfictionpoller/internal/models"
)

// navPages are full documents that must include the top nav partial.
var navPages = []string{
	"dashboard", "add_series", "discover", "tokens", "plugins", "sources",
	"import_opml", "version", "library", "logs", "provider_config", "comic_browse",
}

// navlessPages are full documents that intentionally omit the nav.
var navlessPages = []string{"login", "setup", "reader", "comic_reader"}

// TestTemplateNavGuard statically asserts every page that should include the
// nav uses the CORRECT template name ("nav", not "nav.html") and loads the
// shared head_assets partial (htmx + CSRF header listener). Regression guard
// for the P1a bug where {{template "nav.html"}} rendered an empty nav and the
// htmx-missing-on-nav-pages drift.
func TestTemplateNavGuard(t *testing.T) {
	for _, p := range navPages {
		b, err := os.ReadFile(filepath.Join("templates", p+".html"))
		if err != nil {
			t.Fatalf("read %s.html: %v", p, err)
		}
		if !bytes.Contains(b, []byte(`{{template "nav" .}}`)) {
			t.Errorf("%s.html: must include {{template \"nav\" .}} (nav.html is an empty template)", p)
		}
		if !bytes.Contains(b, []byte(`{{template "head_assets" .}}`)) {
			t.Errorf("%s.html: must include {{template \"head_assets\" .}} (htmx + csrf listener)", p)
		}
	}
}

// TestTemplateThemeGuard asserts every full document uses the unified theme
// class, catching drift back to hardcoded neutrals or the bare "dark" class.
func TestTemplateThemeGuard(t *testing.T) {
	for _, p := range append(append([]string{}, navPages...), navlessPages...) {
		b, err := os.ReadFile(filepath.Join("templates", p+".html"))
		if err != nil {
			continue
		}
		if bytes.Contains(b, []byte(`<html lang="en" class="bg-neutral-950`)) ||
			bytes.Contains(b, []byte(`<html lang="en" class="dark">`)) {
			t.Errorf("%s.html: non-standard <html> theme class; use bg-background text-white", p)
		}
	}
}

// TestPagesExecute renders every full page + fragment with representative
// data and asserts it executes cleanly and (where expected) includes the nav.
// Catches missing-template names and data-shape regressions at parse time.
func TestPagesExecute(t *testing.T) {
	if err := InitTemplates(); err != nil {
		t.Fatalf("InitTemplates: %v", err)
	}
	type tc struct {
		name    string
		data    map[string]interface{}
		wantNav bool
	}
	cases := []tc{
		{"dashboard", map[string]interface{}{
			"Groups":      []interface{}{},
			"AllSeries":   []interface{}{},
			"RatingDist":  []interface{}{},
			"MaxRating":   0,
			"TimeView":    []interface{}{},
			"TimeGroups":  []interface{}{},
			"Stats":       models.DashboardStats{},
			"TimePage":    0,
			"HasMoreTime": false,
			"SortBy":      "published",
			"UnreadOnly":  false,
			"SeriesSort":  "title",
		}, true},
		{"add_series", map[string]interface{}{"Providers": []interface{}{}}, true},
		{"discover", map[string]interface{}{
			"Providers": []interface{}{}, "ActiveProvider": "", "ActiveProviderName": "",
		}, true},
		{"tokens", map[string]interface{}{"Tokens": []interface{}{}}, true},
		{"plugins", map[string]interface{}{"Providers": []interface{}{}}, true},
		{"sources", map[string]interface{}{
			"Series": &models.Series{Title: "X"}, "Sources": []interface{}{},
			"TextProviders": []interface{}{},
		}, true},
		{"import_opml", map[string]interface{}{}, true},
		{"version", map[string]interface{}{}, true},
		{"library", map[string]interface{}{
			"ArchiveStats": []interface{}{}, "ArchiveAll": false, "OPDSURL": "http://example/opds",
		}, true},
		{"logs", map[string]interface{}{}, true},
		{"provider_config", map[string]interface{}{
			"Providers": []interface{}{}, "Configs": map[string]string{},
			"Usernames": map[string]string{}, "LoginTested": map[string]bool{},
		}, true},
		{"comic_browse", map[string]interface{}{}, true},
		{"login", map[string]interface{}{}, false},
		{"setup", map[string]interface{}{}, false},
		{"reader", map[string]interface{}{
			"Series":         &models.Series{Title: "X"},
			"InitChapterID":  "1",
			"ReaderSettings": `{"font":"serif","preload":"partial"}`,
		}, false},
		{"comic_reader", map[string]interface{}{"ChapterID": "1"}, false},
		// fragments (htmx partials) — render but no nav by design
		{"time_page_partial", map[string]interface{}{
			"TimeGroups": []interface{}{}, "TimePage": 1, "HasMoreTime": false,
			"SortBy": "published", "UnreadOnly": false,
		}, false},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			req := httptest.NewRequest("GET", "/", nil)
			var buf bytes.Buffer
			if err := tmpl.ExecuteTemplate(&buf, c.name+".html", withCSRF(req, c.data)); err != nil {
				t.Fatalf("execute %s.html: %v", c.name, err)
			}
			if c.wantNav && !strings.Contains(buf.String(), "<nav") {
				t.Errorf("%s.html: nav missing from rendered output", c.name)
			}
		})
	}
}

// TestHeadAssetsVersioned render-guards the shared head partial: /static/*
// assets are served with immutable caching keyed on ?v= so every URL must
// carry the build version, the comic CDN is preconnected, and the boot
// script ships the version takeover + service worker registration.
func TestHeadAssetsVersioned(t *testing.T) {
	if err := InitTemplates(); err != nil {
		t.Fatalf("InitTemplates: %v", err)
	}
	req := httptest.NewRequest("GET", "/", nil)
	var buf bytes.Buffer
	if err := tmpl.ExecuteTemplate(&buf, "head_assets", withCSRF(req, nil)); err != nil {
		t.Fatalf("execute head_assets: %v", err)
	}
	out := buf.String()
	for _, want := range []string{
		"/static/htmx.min.js?v=",
		"/static/alpine.min.js?v=",
		"/static/app.css?v=",
		`<link rel="preconnect" href="https://uploads.mangadex.org" crossorigin>`,
		`<link rel="dns-prefetch" href="https://uploads.mangadex.org">`,
		`<link rel="manifest" href="/manifest.webmanifest">`,
		"/api/v1/meta",
		"navigator.serviceWorker.register('/sw.js')",
	} {
		if !strings.Contains(out, want) {
			t.Errorf("head_assets: missing %q", want)
		}
	}
}

// TestReaderChoreographyGuard statically asserts the load-bearing markers of
// the reader choreography transplant (atsu pattern): shared preload key,
// aspect-ratio placeholders, decode warming, throttled progress, promise
// reuse, and retry backoff. Loosely-coupled guard — exact markup may evolve.
func TestReaderChoreographyGuard(t *testing.T) {
	comic, err := os.ReadFile(filepath.Join("templates", "comic_reader.html"))
	if err != nil {
		t.Fatalf("read comic_reader.html: %v", err)
	}
	for _, want := range []string{
		"wfp.reader.preload",    // shared preload preference key
		"aspectRatio",           // zero-CLS aspect-ratio placeholder
		"minHeight = '60vh'",    // fallback for pages without dimensions
		"fetchpriority",         // first image prioritized
		"decoding = 'async'",    // async decode on all pages
		".decode()",             // adjacent decode warming
		"IntersectionObserver",  // warming + lazy trigger
		"requestAnimationFrame", // rAF-throttled scroll
		"keepalive",             // progress flush on tab hide
		"fetchManifest",         // in-flight manifest promise reuse
	} {
		if !bytes.Contains(comic, []byte(want)) {
			t.Errorf("comic_reader.html: missing choreography marker %q", want)
		}
	}

	reader, err := os.ReadFile(filepath.Join("templates", "reader.html"))
	if err != nil {
		t.Fatalf("read reader.html: %v", err)
	}
	for _, want := range []string{
		"wfp.reader.preload", // shared preload preference key
		"chapterPromises",    // atsu in-flight promise reuse
		"Math.pow(2",         // exponential backoff 2s/4s/8s
		"__wfpReaderRetry",   // manual retry hook after backoff exhausts
		"reader-content",     // injected-content img hydration anchor
		"img.decoding",       // lazy + async decode for chapter images
	} {
		if !bytes.Contains(reader, []byte(want)) {
			t.Errorf("reader.html: missing choreography marker %q", want)
		}
	}
}

// TestStaticPWAGuards asserts the service worker keeps the server-side
// interpolation contract (build placeholder exactly once) and the PWA
// manifest is valid JSON with the fields installability requires.
func TestStaticPWAGuards(t *testing.T) {
	sw, err := os.ReadFile(filepath.Join("..", "static", "sw.js"))
	if err != nil {
		t.Fatalf("read ../static/sw.js: %v", err)
	}
	if n := bytes.Count(sw, []byte("__BUILD_VERSION__")); n != 1 {
		t.Errorf("sw.js: __BUILD_VERSION__ must appear exactly once, got %d", n)
	}
	for _, want := range []string{
		"'wfp-shell-' + VERSION",
		"self.skipWaiting()",
		"self.clients.claim()",
		"/api/",
		"/opds/",
		"'/sw-offline'",
		"/comics/page/",
		"SKIP_WAITING",
	} {
		if !bytes.Contains(sw, []byte(want)) {
			t.Errorf("sw.js: missing %q", want)
		}
	}

	mb, err := os.ReadFile(filepath.Join("..", "static", "manifest.webmanifest"))
	if err != nil {
		t.Fatalf("read ../static/manifest.webmanifest: %v", err)
	}
	var m struct {
		Name       string `json:"name"`
		ShortName  string `json:"short_name"`
		StartURL   string `json:"start_url"`
		Display    string `json:"display"`
		Background string `json:"background_color"`
		Theme      string `json:"theme_color"`
		Icons      []struct {
			Src     string `json:"src"`
			Sizes   string `json:"sizes"`
			Type    string `json:"type"`
			Purpose string `json:"purpose"`
		} `json:"icons"`
	}
	if err := json.Unmarshal(mb, &m); err != nil {
		t.Fatalf("manifest.webmanifest: invalid JSON: %v", err)
	}
	if m.Name != "Webfiction Poller" || m.ShortName != "WFP" {
		t.Errorf("manifest: name/short_name = %q/%q, want Webfiction Poller/WFP", m.Name, m.ShortName)
	}
	if m.StartURL != "/" || m.Display != "standalone" {
		t.Errorf("manifest: start_url/display = %q/%q, want //standalone", m.StartURL, m.Display)
	}
	if m.Background != "#2C2C2C" || m.Theme != "#F7374F" {
		t.Errorf("manifest: colors = %q/%q, want #2C2C2C/#F7374F", m.Background, m.Theme)
	}
	if len(m.Icons) == 0 || m.Icons[0].Type != "image/svg+xml" {
		t.Errorf("manifest: expected at least one svg icon, got %+v", m.Icons)
	}
}
