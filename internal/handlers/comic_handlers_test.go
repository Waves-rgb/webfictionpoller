package handlers

import (
	"bytes"
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/go-chi/chi/v5"
)

// chiRequest builds a request whose chi route context carries the given URL
// params, so handlers can be exercised without mounting a router.
func chiRequest(method, path string, params map[string]string) *http.Request {
	rctx := chi.NewRouteContext()
	for k, v := range params {
		rctx.URLParams.Add(k, v)
	}
	req := httptest.NewRequest(method, path, nil)
	return req.WithContext(context.WithValue(req.Context(), chi.RouteCtxKey, rctx))
}

// waitFor polls fn until it returns true or the timeout elapses (used for the
// lazy dimension backfill, which persists in a background goroutine).
func waitFor(t *testing.T, timeout time.Duration, fn func() bool) {
	t.Helper()
	deadline := time.Now().Add(timeout)
	for time.Now().Before(deadline) {
		if fn() {
			return
		}
		time.Sleep(2 * time.Millisecond)
	}
	t.Fatal("condition not met within timeout")
}

func TestComicServePageETagAnd304(t *testing.T) {
	s, _ := newTestStoreWithBlob(t)
	_, chapterID := addComicSeriesForTest(t, s, "ETag")
	payload := testPNGBytes(t, 3, 2)
	if err := s.SaveComicPage(chapterID, 0, "https://up/img/0.png", payload, "image/png"); err != nil {
		t.Fatal(err)
	}

	h := &Handler{store: s}
	req := chiRequest("GET", "/comics/page/1/0", map[string]string{
		"chapterId": chapterIDStr(chapterID),
		"pageIndex": "0",
	})
	rr := httptest.NewRecorder()
	h.ComicServePage(rr, req)

	if rr.Code != 200 {
		t.Fatalf("first request: status %d, want 200", rr.Code)
	}
	etag := rr.Header().Get("ETag")
	if etag != `"cp-`+chapterIDStr(chapterID)+`-0"` {
		t.Errorf("ETag = %q, want strong cp tag", etag)
	}
	if cc := rr.Header().Get("Cache-Control"); cc != "public, max-age=31536000, immutable" {
		t.Errorf("Cache-Control = %q, want immutable year-long", cc)
	}
	if !bytes.Equal(rr.Body.Bytes(), payload) {
		t.Errorf("body mismatch: %d bytes, want %d", rr.Body.Len(), len(payload))
	}

	// Revalidation with If-None-Match must 304 with an empty body, keeping
	// ETag + Cache-Control so the client refreshes its cache entry.
	req2 := chiRequest("GET", "/comics/page/1/0", map[string]string{
		"chapterId": chapterIDStr(chapterID),
		"pageIndex": "0",
	})
	req2.Header.Set("If-None-Match", etag)
	rr2 := httptest.NewRecorder()
	h.ComicServePage(rr2, req2)

	if rr2.Code != 304 {
		t.Fatalf("revalidation: status %d, want 304", rr2.Code)
	}
	if rr2.Body.Len() != 0 {
		t.Errorf("304 body = %d bytes, want empty", rr2.Body.Len())
	}
	if rr2.Header().Get("ETag") != etag {
		t.Errorf("304 ETag = %q, want %q", rr2.Header().Get("ETag"), etag)
	}
	if rr2.Header().Get("Cache-Control") != "public, max-age=31536000, immutable" {
		t.Errorf("304 Cache-Control = %q", rr2.Header().Get("Cache-Control"))
	}

	// A non-matching If-None-Match must still serve the full body.
	req3 := chiRequest("GET", "/comics/page/1/0", map[string]string{
		"chapterId": chapterIDStr(chapterID),
		"pageIndex": "0",
	})
	req3.Header.Set("If-None-Match", `"cp-999-9"`)
	rr3 := httptest.NewRecorder()
	h.ComicServePage(rr3, req3)
	if rr3.Code != 200 || rr3.Body.Len() != len(payload) {
		t.Errorf("non-matching If-None-Match: status %d body %d, want 200/%d", rr3.Code, rr3.Body.Len(), len(payload))
	}
}

func TestComicServePageLazyBackfillDims(t *testing.T) {
	// Blob-store path: page cached with unknown dims (as if before the
	// width/height migration); serving it must backfill dims in background.
	s, _ := newTestStoreWithBlob(t)
	_, chapterID := addComicSeriesForTest(t, s, "LazyBlob")
	if err := s.SaveComicPageWithDims(chapterID, 0, "u", testPNGBytes(t, 3, 2), "image/png", 0, 0); err != nil {
		t.Fatal(err)
	}

	h := &Handler{store: s}
	rr := httptest.NewRecorder()
	h.ComicServePage(rr, chiRequest("GET", "/comics/page/1/0", map[string]string{
		"chapterId": chapterIDStr(chapterID),
		"pageIndex": "0",
	}))
	if rr.Code != 200 {
		t.Fatalf("status %d, want 200", rr.Code)
	}
	waitFor(t, 2*time.Second, func() bool {
		_, w, hh := s.GetComicPageMeta(chapterID, 0)
		return w == 3 && hh == 2
	})

	// Legacy DB-BLOB path (no blob store wired) gets the same treatment.
	db := openTestDB(t)
	legacy := &Store{db: db, blob: nil}
	_, legacyChapterID := addComicSeriesForTest(t, legacy, "LazyLegacy")
	if err := legacy.SaveComicPageWithDims(legacyChapterID, 1, "u", testPNGBytes(t, 6, 4), "image/png", 0, 0); err != nil {
		t.Fatal(err)
	}
	h2 := &Handler{store: legacy}
	rr2 := httptest.NewRecorder()
	h2.ComicServePage(rr2, chiRequest("GET", "/comics/page/1/1", map[string]string{
		"chapterId": chapterIDStr(legacyChapterID),
		"pageIndex": "1",
	}))
	if rr2.Code != 200 {
		t.Fatalf("legacy path: status %d, want 200", rr2.Code)
	}
	waitFor(t, 2*time.Second, func() bool {
		_, w, hh := legacy.GetComicPageMeta(legacyChapterID, 1)
		return w == 6 && hh == 4
	})
}

func TestComicChapterPagesAPIAspectRatio(t *testing.T) {
	s, _ := newTestStoreWithBlob(t)
	_, chapterID := addComicSeriesForTest(t, s, "Aspect")
	if err := s.SaveComicPageWithDims(chapterID, 0, "https://up/0.png", testPNGBytes(t, 3, 2), "image/png", 3, 2); err != nil {
		t.Fatal(err)
	}
	if err := s.SaveComicPageWithDims(chapterID, 1, "https://up/1.jpg", []byte("j"), "image/jpeg", 100, 50); err != nil {
		t.Fatal(err)
	}
	if err := s.SaveComicPageWithDims(chapterID, 2, "https://up/2.avif", []byte("a"), "image/avif", 0, 0); err != nil {
		t.Fatal(err)
	}

	h := &Handler{store: s}
	rr := httptest.NewRecorder()
	h.ComicChapterPagesAPI(rr, chiRequest("GET", "/api/comics/chapter/1/pages", map[string]string{
		"id": chapterIDStr(chapterID),
	}))
	if rr.Code != 200 {
		t.Fatalf("status %d, want 200", rr.Code)
	}

	var resp struct {
		Pages []struct {
			Index       int     `json:"index"`
			URL         string  `json:"url"`
			Width       int     `json:"width"`
			Height      int     `json:"height"`
			AspectRatio float64 `json:"aspect_ratio"`
			ContentType string  `json:"content_type"`
		} `json:"pages"`
	}
	if err := json.Unmarshal(rr.Body.Bytes(), &resp); err != nil {
		t.Fatalf("decode response: %v", err)
	}
	if len(resp.Pages) != 3 {
		t.Fatalf("pages = %d, want 3", len(resp.Pages))
	}

	p0 := resp.Pages[0]
	if p0.Width != 3 || p0.Height != 2 {
		t.Errorf("page 0 dims = %dx%d, want 3x2", p0.Width, p0.Height)
	}
	if p0.AspectRatio != 1.5 {
		t.Errorf("page 0 aspect_ratio = %v, want 1.5", p0.AspectRatio)
	}
	if p0.ContentType != "image/png" {
		t.Errorf("page 0 content_type = %q, want image/png", p0.ContentType)
	}
	if !strings.HasSuffix(p0.URL, "/comics/page/"+chapterIDStr(chapterID)+"/0") {
		t.Errorf("page 0 url = %q", p0.URL)
	}

	if resp.Pages[1].AspectRatio != 2 {
		t.Errorf("page 1 aspect_ratio = %v, want 2", resp.Pages[1].AspectRatio)
	}
	if resp.Pages[2].AspectRatio != 0 || resp.Pages[2].Width != 0 {
		t.Errorf("unknown-dims page: aspect_ratio = %v, width = %d, want zeros", resp.Pages[2].AspectRatio, resp.Pages[2].Width)
	}
}

func TestEtagMatches(t *testing.T) {
	const etag = `"cp-1-0"`
	cases := []struct {
		header string
		want   bool
	}{
		{"", false},
		{etag, true},
		{`W/` + etag, true}, // weak candidate matches strong validator
		{`"cp-9-9", ` + etag, true},
		{`"cp-9-9", W/` + etag, true},
		{`*`, true},
		{`"cp-1-1"`, false},
		{`"cp-1-00"`, false},
		{`"cp-9-9", "cp-8-8"`, false},
	}
	for _, c := range cases {
		if got := etagMatches(c.header, etag); got != c.want {
			t.Errorf("etagMatches(%q) = %v, want %v", c.header, got, c.want)
		}
	}
}

func TestExtensionForContentType(t *testing.T) {
	cases := map[string]string{
		"image/webp":                 "webp",
		"image/png":                  "png",
		"image/gif":                  "gif",
		"image/jpeg":                 "jpg",
		"image/jpg":                  "jpg",
		"image/jpeg; charset=binary": "jpg",
		"application/octet-stream":   "jpg", // unknown defaults to jpg
		"":                           "jpg",
	}
	for ct, want := range cases {
		if got := extensionForContentType(ct); got != want {
			t.Errorf("extensionForContentType(%q) = %q, want %q", ct, got, want)
		}
	}
}

// chapterIDStr keeps test params building terse.
func chapterIDStr(id int64) string {
	return strconv.FormatInt(id, 10)
}
