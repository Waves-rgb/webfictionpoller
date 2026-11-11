package v1_test

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/linuxnoodle/webfictionpoller/internal/api"
	database2 "github.com/linuxnoodle/webfictionpoller/internal/db"
	"github.com/linuxnoodle/webfictionpoller/internal/handlers"
	"github.com/linuxnoodle/webfictionpoller/internal/models"
)

// ---------------------------------------------------------------------------
// GET /api/v1/meta
// ---------------------------------------------------------------------------

func TestMetaEndpoint(t *testing.T) {
	srv, _, db, _, _ := setupServer(t)
	mux := newAuthenticatedMux(t, srv, db)

	// /meta is public next to /openapi.json: version-takeover polls run from
	// any page state, before a token exists.
	resp := do(t, mux, "GET", "/api/v1/meta", "", nil)
	if resp.Code != http.StatusOK {
		t.Fatalf("meta without token: %d (want 200 public), body=%s", resp.Code, resp.Body.String())
	}
	if cc := resp.Header().Get("Cache-Control"); cc != "no-store" {
		t.Errorf("meta Cache-Control = %q, want no-store", cc)
	}

	tok := issueTestToken(t, db)
	resp = do(t, mux, "GET", "/api/v1/meta", tok, nil)
	if resp.Code != http.StatusOK {
		t.Fatalf("meta: %d, body=%s", resp.Code, resp.Body.String())
	}
	var meta struct {
		BuildVersion string `json:"build_version"`
		Commit       string `json:"commit"`
		StartedAt    string `json:"started_at"`
		GoVersion    string `json:"go_version"`
	}
	if err := json.Unmarshal(resp.Body.Bytes(), &meta); err != nil {
		t.Fatal(err)
	}
	if meta.BuildVersion == "" || meta.Commit == "" {
		t.Errorf("build_version/commit empty: %+v", meta)
	}
	if meta.GoVersion == "" {
		t.Error("go_version empty")
	}
	if _, err := time.Parse(time.RFC3339, meta.StartedAt); err != nil {
		t.Errorf("started_at %q is not RFC3339: %v", meta.StartedAt, err)
	}
}

// ---------------------------------------------------------------------------
// GET /api/v1/library/{id}/page — text aggregate
// ---------------------------------------------------------------------------

type textPageChapter struct {
	ID             int64     `json:"id"`
	Title          string    `json:"title"`
	PublishedAt    time.Time `json:"published_at"`
	IsRead         bool      `json:"is_read"`
	HasContent     bool      `json:"has_content"`
	WordCount      int       `json:"word_count"`
	Premium        bool      `json:"premium"`
	URL            string    `json:"url"`
	WordCountLabel string    `json:"word_count_label"`
	PublishedLabel string    `json:"published_label"`
}

type textPageSeries struct {
	ID                int64  `json:"id"`
	Title             string `json:"title"`
	ChapterCount      int    `json:"chapter_count"`
	UnreadCount       int    `json:"unread_count"`
	LastReadChapterID int64  `json:"last_read_chapter_id"`
}

type textPageResponse struct {
	Kind          string            `json:"kind"`
	Series        textPageSeries    `json:"series"`
	Chapters      []textPageChapter `json:"chapters"`
	NextChapterID int64             `json:"next_chapter_id"`
	Sources       []json.RawMessage `json:"sources"`
}

// seedTextSeries creates an active series with n chapters published an hour
// apart (oldest first by insert order) and returns the series id + chapter
// rows in published (ASC) order.
func seedTextSeries(t *testing.T, st *handlers.Store, n int) (int64, []models.Chapter) {
	t.Helper()
	sid, err := st.AddSeries(models.Series{
		Title:        "Keyset Fiction",
		Author:       "Author",
		SourceURL:    "https://example.com/fiction/keyset",
		ProviderName: "royalroad",
		Rating:       4.5,
		Status:       "active",
	})
	if err != nil {
		t.Fatal(err)
	}
	base := time.Date(2026, 1, 2, 8, 0, 0, 0, time.UTC)
	toInsert := make([]models.Chapter, n)
	for i := 0; i < n; i++ {
		toInsert[i] = models.Chapter{
			Title:       fmt.Sprintf("Chapter %d", i+1),
			URL:         fmt.Sprintf("https://example.com/fiction/keyset/%d", i+1),
			PublishedAt: base.Add(time.Duration(i) * time.Hour),
		}
	}
	if _, err := st.InsertChapters(sid, toInsert); err != nil {
		t.Fatal(err)
	}
	chapters, err := st.GetReaderChapters(sid)
	if err != nil {
		t.Fatal(err)
	}
	if len(chapters) != n {
		t.Fatalf("seeded %d chapters, got %d", n, len(chapters))
	}
	return sid, chapters
}

func TestLibraryPageTextAggregate(t *testing.T) {
	srv, _, db, store, _, _ := setupServerWithStore(t)
	mux := newAuthenticatedMux(t, srv, db)
	tok := issueTestToken(t, db)

	sid, chapters := seedTextSeries(t, store, 4)
	// Chapters 2 and 3 read (index 1, 2); chapters 1 + 4 unread.
	if _, err := store.MarkChapterRead(chapters[1].ID); err != nil {
		t.Fatal(err)
	}
	if _, err := store.MarkChapterRead(chapters[2].ID); err != nil {
		t.Fatal(err)
	}
	// Word counts + cached content + premium for label/flag coverage.
	if err := store.SetChapterWordCount(chapters[0].ID, 812); err != nil {
		t.Fatal(err)
	}
	if err := store.SetChapterWordCount(chapters[1].ID, 3400); err != nil {
		t.Fatal(err)
	}
	if err := store.SaveChapterContent(chapters[0].ID, "<p>cached body</p>"); err != nil {
		t.Fatal(err)
	}
	if _, err := db.Exec("UPDATE chapters SET premium = TRUE WHERE id = ?", chapters[3].ID); err != nil {
		t.Fatal(err)
	}

	resp := do(t, mux, "GET", "/api/v1/library/"+itoa(sid)+"/page", tok, nil)
	if resp.Code != http.StatusOK {
		t.Fatalf("page: %d, body=%s", resp.Code, resp.Body.String())
	}
	var page textPageResponse
	if err := json.Unmarshal(resp.Body.Bytes(), &page); err != nil {
		t.Fatal(err)
	}

	if page.Kind != "text" {
		t.Errorf("kind = %q, want text", page.Kind)
	}
	if page.Series.ID != sid || page.Series.Title != "Keyset Fiction" {
		t.Errorf("series header wrong: %+v", page.Series)
	}
	if page.Series.ChapterCount != 4 {
		t.Errorf("chapter_count = %d, want 4", page.Series.ChapterCount)
	}
	if page.Series.UnreadCount != 2 {
		t.Errorf("unread_count = %d, want 2", page.Series.UnreadCount)
	}
	if page.Series.LastReadChapterID != chapters[2].ID {
		t.Errorf("last_read_chapter_id = %d, want %d", page.Series.LastReadChapterID, chapters[2].ID)
	}
	if page.NextChapterID != chapters[3].ID {
		t.Errorf("next_chapter_id = %d, want %d (first unread after last read)", page.NextChapterID, chapters[3].ID)
	}
	if len(page.Chapters) != 4 {
		t.Fatalf("chapters len = %d, want full list of 4", len(page.Chapters))
	}
	// Reader order: oldest first.
	for i, c := range page.Chapters {
		if c.ID != chapters[i].ID {
			t.Errorf("chapters[%d].ID = %d, want %d (ASC order)", i, c.ID, chapters[i].ID)
		}
	}
	c0 := page.Chapters[0]
	if !c0.HasContent {
		t.Error("chapters[0].has_content = false, want true (content cached)")
	}
	if c0.WordCount != 812 || c0.WordCountLabel != "812 words" {
		t.Errorf("chapters[0] word_count/label = %d/%q", c0.WordCount, c0.WordCountLabel)
	}
	if page.Chapters[1].WordCountLabel != "3.4k words" {
		t.Errorf("chapters[1].word_count_label = %q, want \"3.4k words\"", page.Chapters[1].WordCountLabel)
	}
	if !page.Chapters[3].Premium {
		t.Error("chapters[3].premium = false, want true")
	}
	if page.Chapters[0].URL == "" {
		t.Error("chapters[0].url empty")
	}
	// published_at Jan 2026 vs test-time Nov 2026: falls through the
	// relative buckets to the calendar form.
	if c0.PublishedLabel != "Jan 2" {
		t.Errorf("chapters[0].published_label = %q, want \"Jan 2\"", c0.PublishedLabel)
	}
	// AddSeries auto-creates the primary source.
	if len(page.Sources) == 0 {
		t.Error("sources empty, want the auto-created primary source")
	}

	// Missing series -> 404; bad kind -> 400.
	resp = do(t, mux, "GET", "/api/v1/library/99999/page", tok, nil)
	if resp.Code != http.StatusNotFound {
		t.Errorf("missing series: %d (want 404)", resp.Code)
	}
	resp = do(t, mux, "GET", "/api/v1/library/"+itoa(sid)+"/page?kind=audio", tok, nil)
	if resp.Code != http.StatusBadRequest {
		t.Errorf("invalid kind: %d (want 400)", resp.Code)
	}
}

func TestLibraryPageNothingReadNextIsFirst(t *testing.T) {
	srv, _, db, store, _, _ := setupServerWithStore(t)
	mux := newAuthenticatedMux(t, srv, db)
	tok := issueTestToken(t, db)

	sid, chapters := seedTextSeries(t, store, 3)
	resp := do(t, mux, "GET", "/api/v1/library/"+itoa(sid)+"/page", tok, nil)
	if resp.Code != http.StatusOK {
		t.Fatalf("page: %d", resp.Code)
	}
	var page textPageResponse
	if err := json.Unmarshal(resp.Body.Bytes(), &page); err != nil {
		t.Fatal(err)
	}
	if page.Series.LastReadChapterID != 0 {
		t.Errorf("last_read_chapter_id = %d, want 0", page.Series.LastReadChapterID)
	}
	if page.NextChapterID != chapters[0].ID {
		t.Errorf("next_chapter_id = %d, want first chapter %d", page.NextChapterID, chapters[0].ID)
	}
}

// ---------------------------------------------------------------------------
// GET /api/v1/library/{id}/page — comic aggregate
// ---------------------------------------------------------------------------

func TestLibraryPageComicAggregate(t *testing.T) {
	srv, _, db, store, _, _ := setupServerWithStore(t)
	mux := newAuthenticatedMux(t, srv, db)
	tok := issueTestToken(t, db)

	sid, err := store.AddComicSeries(models.ComicSeries{
		SourceID:     "c-1",
		Title:        "Comic Page Test",
		SourceURL:    "https://mangadex.org/title/c-1",
		ProviderName: "mangadex",
	})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := store.UpsertComicChapters(sid, []models.ComicChapter{
		{SourceID: "cc-1", Title: "Ch 1", ChapterNum: "1", Pages: 10},
		{SourceID: "cc-2", Title: "Ch 2", ChapterNum: "2", Pages: 12},
		{SourceID: "cc-3", Title: "Ch 3", ChapterNum: "3", Pages: 8},
	}); err != nil {
		t.Fatal(err)
	}
	comics, err := store.GetComicChapters(sid)
	if err != nil || len(comics) != 3 {
		t.Fatalf("comic chapters: %v %d", err, len(comics))
	}
	if err := store.MarkComicChapterRead(comics[0].ID); err != nil {
		t.Fatal(err)
	}

	resp := do(t, mux, "GET", "/api/v1/library/"+itoa(sid)+"/page?kind=comic", tok, nil)
	if resp.Code != http.StatusOK {
		t.Fatalf("comic page: %d, body=%s", resp.Code, resp.Body.String())
	}
	var page struct {
		Kind   string `json:"kind"`
		Series struct {
			ID           int64  `json:"id"`
			Title        string `json:"title"`
			ChapterCount int    `json:"chapter_count"`
			UnreadCount  int    `json:"unread_count"`
		} `json:"series"`
		Chapters []struct {
			ID     int64  `json:"id"`
			Title  string `json:"title"`
			Pages  int    `json:"pages"`
			IsRead bool   `json:"is_read"`
		} `json:"chapters"`
	}
	if err := json.Unmarshal(resp.Body.Bytes(), &page); err != nil {
		t.Fatal(err)
	}
	if page.Kind != "comic" {
		t.Errorf("kind = %q, want comic", page.Kind)
	}
	if page.Series.ID != sid || page.Series.Title != "Comic Page Test" {
		t.Errorf("comic series header wrong: %+v", page.Series)
	}
	if page.Series.ChapterCount != 3 {
		t.Errorf("chapter_count = %d, want 3", page.Series.ChapterCount)
	}
	if page.Series.UnreadCount != 2 {
		t.Errorf("unread_count = %d, want 2", page.Series.UnreadCount)
	}
	if len(page.Chapters) != 3 {
		t.Fatalf("chapters len = %d, want 3", len(page.Chapters))
	}
	if !page.Chapters[0].IsRead || page.Chapters[1].IsRead || page.Chapters[2].IsRead {
		t.Errorf("read flags wrong: %+v", page.Chapters)
	}
	if page.Chapters[0].Pages != 10 {
		t.Errorf("chapters[0].pages = %d, want 10", page.Chapters[0].Pages)
	}
}

// ---------------------------------------------------------------------------
// GET /api/v1/read/chapter/{id} — comic reader manifest
// ---------------------------------------------------------------------------

type manifestPage struct {
	Index       int     `json:"index"`
	URL         string  `json:"url"`
	Width       int     `json:"width"`
	Height      int     `json:"height"`
	AspectRatio float64 `json:"aspect_ratio"`
	ContentType string  `json:"content_type"`
}

type manifestResponse struct {
	Chapter struct {
		ID         int64  `json:"id"`
		SeriesID   int64  `json:"series_id"`
		Title      string `json:"title"`
		ChapterNum string `json:"chapter_num"`
	} `json:"chapter"`
	Pages         []manifestPage `json:"pages"`
	PrevChapterID int64          `json:"prev_chapter_id"`
	NextChapterID int64          `json:"next_chapter_id"`
	Downloaded    bool           `json:"downloaded"`
}

func TestReadChapterManifest(t *testing.T) {
	srv, _, db, store, _, _ := setupServerWithStore(t)
	mux := newAuthenticatedMux(t, srv, db)

	// Requires auth like every reader endpoint.
	resp := do(t, mux, "GET", "/api/v1/read/chapter/1", "", nil)
	if resp.Code != http.StatusUnauthorized {
		t.Fatalf("read/chapter without token: %d (want 401)", resp.Code)
	}

	sid, err := store.AddComicSeries(models.ComicSeries{
		SourceID:     "rc-1",
		Title:        "Manifest Test",
		SourceURL:    "https://mangadex.org/title/rc-1",
		ProviderName: "mangadex",
	})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := store.UpsertComicChapters(sid, []models.ComicChapter{
		{SourceID: "rcc-1", Title: "Ch 1", ChapterNum: "1"},
		{SourceID: "rcc-2", Title: "Ch 2", ChapterNum: "2"},
		{SourceID: "rcc-3", Title: "Ch 3", ChapterNum: "3"},
	}); err != nil {
		t.Fatal(err)
	}
	chapters, err := store.GetComicChapters(sid)
	if err != nil || len(chapters) != 3 {
		t.Fatalf("comic chapters: %v %d", err, len(chapters))
	}
	mid := chapters[1].ID
	// Page 0 with dimensions, page 1 without (aspect_ratio must fall back
	// to 0), plus a distinct content type per page.
	if err := store.SaveComicPageWithDims(mid, 0, "https://img.example/p0", []byte("fake0"), "image/webp", 800, 1200); err != nil {
		t.Fatal(err)
	}
	if err := store.SaveComicPageWithDims(mid, 1, "https://img.example/p1", []byte("fake1"), "image/jpeg", 0, 0); err != nil {
		t.Fatal(err)
	}

	tok := issueTestToken(t, db)
	resp = do(t, mux, "GET", "/api/v1/read/chapter/"+itoa(mid), tok, nil)
	if resp.Code != http.StatusOK {
		t.Fatalf("read/chapter: %d, body=%s", resp.Code, resp.Body.String())
	}
	var m manifestResponse
	if err := json.Unmarshal(resp.Body.Bytes(), &m); err != nil {
		t.Fatal(err)
	}
	if m.Chapter.ID != mid || m.Chapter.SeriesID != sid {
		t.Errorf("chapter header wrong: %+v", m.Chapter)
	}
	if m.Chapter.Title != "Ch 2" || m.Chapter.ChapterNum != "2" {
		t.Errorf("chapter title/num = %q/%q", m.Chapter.Title, m.Chapter.ChapterNum)
	}
	if len(m.Pages) != 2 {
		t.Fatalf("pages len = %d, want 2", len(m.Pages))
	}
	if got := m.Pages[0].URL; got != "/comics/page/"+itoa(mid)+"/0" {
		t.Errorf("pages[0].url = %q", got)
	}
	if m.Pages[0].Width != 800 || m.Pages[0].Height != 1200 {
		t.Errorf("pages[0] dims = %dx%d, want 800x1200", m.Pages[0].Width, m.Pages[0].Height)
	}
	if want := 800.0 / 1200.0; m.Pages[0].AspectRatio != want {
		t.Errorf("pages[0].aspect_ratio = %v, want %v", m.Pages[0].AspectRatio, want)
	}
	if m.Pages[0].ContentType != "image/webp" {
		t.Errorf("pages[0].content_type = %q, want image/webp", m.Pages[0].ContentType)
	}
	if m.Pages[1].AspectRatio != 0 {
		t.Errorf("pages[1].aspect_ratio = %v, want 0 for unknown height", m.Pages[1].AspectRatio)
	}
	if m.PrevChapterID != chapters[0].ID {
		t.Errorf("prev_chapter_id = %d, want %d", m.PrevChapterID, chapters[0].ID)
	}
	if m.NextChapterID != chapters[2].ID {
		t.Errorf("next_chapter_id = %d, want %d", m.NextChapterID, chapters[2].ID)
	}
	if m.Downloaded {
		t.Error("downloaded = true, want false")
	}

	// Served via WriteJSONCached: weak ETag present and a matching
	// If-None-Match short-circuits to an empty 304.
	etag := resp.Header().Get("Etag")
	if etag == "" {
		t.Fatal("Etag header missing on read/chapter response")
	}
	req := httptest.NewRequest(http.MethodGet, "/api/v1/read/chapter/"+itoa(mid), nil)
	req.Header.Set("Authorization", "Bearer "+tok)
	req.Header.Set("If-None-Match", etag)
	w := httptest.NewRecorder()
	mux.ServeHTTP(w, req)
	if w.Code != http.StatusNotModified {
		t.Fatalf("If-None-Match round trip: %d (want 304)", w.Code)
	}
	if w.Body.Len() != 0 {
		t.Errorf("304 body = %q, want empty", w.Body.String())
	}

	// First chapter omits prev_chapter_id entirely (omitempty on 0).
	resp = do(t, mux, "GET", "/api/v1/read/chapter/"+itoa(chapters[0].ID), tok, nil)
	if resp.Code != http.StatusOK {
		t.Fatalf("first chapter: %d, body=%s", resp.Code, resp.Body.String())
	}
	if strings.Contains(resp.Body.String(), "prev_chapter_id") {
		t.Errorf("first chapter body contains prev_chapter_id: %s", resp.Body.String())
	}
	if !strings.Contains(resp.Body.String(), "next_chapter_id") {
		t.Error("first chapter body missing next_chapter_id")
	}

	// Unknown chapter -> 404.
	resp = do(t, mux, "GET", "/api/v1/read/chapter/99999", tok, nil)
	if resp.Code != http.StatusNotFound {
		t.Errorf("unknown chapter: %d (want 404)", resp.Code)
	}
}

// ---------------------------------------------------------------------------
// GET /api/v1/chapters — keyset pagination
// ---------------------------------------------------------------------------

type feedChapter struct {
	ID             int64     `json:"id"`
	PublishedAt    time.Time `json:"published_at"`
	IsRead         bool      `json:"is_read"`
	SeriesTitle    string    `json:"series_title"`
	WordCountLabel string    `json:"word_count_label"`
	PublishedLabel string    `json:"published_label"`
}

type feedResponse struct {
	Chapters   []feedChapter `json:"chapters"`
	NextCursor string        `json:"next_cursor"`
	HasMore    bool          `json:"has_more"`
}

// pageAll walks the feed with cursor pagination until has_more flips false,
// asserting no overlap between pages, and returns every chapter id in the
// order the feed served them.
func pageAll(t *testing.T, mux *http.ServeMux, tok, path string) []int64 {
	t.Helper()
	var ids []int64
	seen := map[int64]bool{}
	cursor := ""
	for {
		p := path
		if cursor != "" {
			p += "&cursor=" + cursor
		}
		resp := do(t, mux, "GET", p, tok, nil)
		if resp.Code != http.StatusOK {
			t.Fatalf("feed %q: %d, body=%s", p, resp.Code, resp.Body.String())
		}
		var feed feedResponse
		if err := json.Unmarshal(resp.Body.Bytes(), &feed); err != nil {
			t.Fatal(err)
		}
		if len(feed.Chapters) == 0 {
			t.Fatalf("feed %q returned an empty page mid-walk", p)
		}
		for _, c := range feed.Chapters {
			if seen[c.ID] {
				t.Fatalf("chapter %d served twice (overlap between cursor pages)", c.ID)
			}
			seen[c.ID] = true
			ids = append(ids, c.ID)
		}
		if !feed.HasMore {
			if feed.NextCursor != "" {
				t.Errorf("next_cursor %q present when has_more=false", feed.NextCursor)
			}
			return ids
		}
		if feed.NextCursor == "" {
			t.Fatal("has_more=true but next_cursor missing")
		}
		cursor = feed.NextCursor
	}
}

func TestChapterFeedKeysetPagination(t *testing.T) {
	srv, _, db, store, _, _ := setupServerWithStore(t)
	mux := newAuthenticatedMux(t, srv, db)
	tok := issueTestToken(t, db)

	_, chapters := seedTextSeries(t, store, 7)

	// sort=newest: published_at DESC. Walk with limit=3 -> pages of 3/3/1.
	ids := pageAll(t, mux, tok, "/api/v1/chapters?sort=newest&limit=3")
	if len(ids) != 7 {
		t.Fatalf("walked %d chapters, want 7", len(ids))
	}
	// Expect reverse published order (seedChapters is ASC by published).
	for i, id := range ids {
		want := chapters[len(chapters)-1-i].ID
		if id != want {
			t.Fatalf("ids[%d] = %d, want %d (stable published DESC order)", i, id, want)
		}
	}

	// sort=oldest: published_at ASC.
	ids = pageAll(t, mux, tok, "/api/v1/chapters?sort=oldest&limit=2")
	if len(ids) != 7 {
		t.Fatalf("oldest walk: %d chapters, want 7", len(ids))
	}
	for i, id := range ids {
		if id != chapters[i].ID {
			t.Fatalf("oldest ids[%d] = %d, want %d", i, id, chapters[i].ID)
		}
	}

	// Default sort (received): arrival order; ties broken by id DESC.
	ids = pageAll(t, mux, tok, "/api/v1/chapters?limit=4")
	if len(ids) != 7 {
		t.Fatalf("default walk: %d chapters, want 7", len(ids))
	}

	// Malformed cursor -> 400.
	resp := do(t, mux, "GET", "/api/v1/chapters?cursor=not-a-cursor", tok, nil)
	if resp.Code != http.StatusBadRequest {
		t.Errorf("invalid cursor: %d (want 400)", resp.Code)
	}
}

func TestChapterFeedKeysetUnreadFilter(t *testing.T) {
	srv, _, db, store, _, _ := setupServerWithStore(t)
	mux := newAuthenticatedMux(t, srv, db)
	tok := issueTestToken(t, db)

	_, chapters := seedTextSeries(t, store, 5)
	// Read the two newest.
	if _, err := store.MarkChapterRead(chapters[4].ID); err != nil {
		t.Fatal(err)
	}
	if _, err := store.MarkChapterRead(chapters[3].ID); err != nil {
		t.Fatal(err)
	}

	ids := pageAll(t, mux, tok, "/api/v1/chapters?sort=newest&limit=2&unread=true")
	if len(ids) != 3 {
		t.Fatalf("unread walk: %d chapters, want 3", len(ids))
	}
	for _, id := range ids {
		if id == chapters[3].ID || id == chapters[4].ID {
			t.Errorf("read chapter %d leaked into unread=true feed", id)
		}
	}
}

func TestChapterFeedLimitClamp(t *testing.T) {
	srv, _, db, store, _, _ := setupServerWithStore(t)
	mux := newAuthenticatedMux(t, srv, db)
	tok := issueTestToken(t, db)

	seedTextSeries(t, store, 3)

	// limit=0 clamps to 1.
	resp := do(t, mux, "GET", "/api/v1/chapters?sort=newest&limit=0", tok, nil)
	if resp.Code != http.StatusOK {
		t.Fatalf("limit=0: %d", resp.Code)
	}
	var feed feedResponse
	if err := json.Unmarshal(resp.Body.Bytes(), &feed); err != nil {
		t.Fatal(err)
	}
	if len(feed.Chapters) != 1 {
		t.Errorf("limit=0 returned %d chapters, want clamp to 1", len(feed.Chapters))
	}
	if !feed.HasMore || feed.NextCursor == "" {
		t.Error("limit=0: has_more/next_cursor should be set")
	}

	// limit=999 clamps to 100 (only 3 exist, all returned, has_more false).
	resp = do(t, mux, "GET", "/api/v1/chapters?sort=newest&limit=999", tok, nil)
	if err := json.Unmarshal(resp.Body.Bytes(), &feed); err != nil {
		t.Fatal(err)
	}
	if len(feed.Chapters) != 3 || feed.HasMore {
		t.Errorf("limit=999: %d chapters, has_more=%v; want 3/false", len(feed.Chapters), feed.HasMore)
	}

	// Non-numeric limit falls back to the default of 50.
	resp = do(t, mux, "GET", "/api/v1/chapters?sort=newest&limit=banana", tok, nil)
	if err := json.Unmarshal(resp.Body.Bytes(), &feed); err != nil {
		t.Fatal(err)
	}
	if len(feed.Chapters) != 3 || feed.HasMore {
		t.Errorf("limit=banana: %d chapters, has_more=%v; want 3/false", len(feed.Chapters), feed.HasMore)
	}
}

func TestChapterFeedLegacyPageStillWorks(t *testing.T) {
	srv, _, db, store, _, _ := setupServerWithStore(t)
	mux := newAuthenticatedMux(t, srv, db)
	tok := issueTestToken(t, db)

	_, chapters := seedTextSeries(t, store, 7)
	// Word count on one chapter so the batched IN lookup gets exercised.
	if err := store.SetChapterWordCount(chapters[0].ID, 2500); err != nil {
		t.Fatal(err)
	}

	get := func(path string) feedResponse {
		resp := do(t, mux, "GET", path, tok, nil)
		if resp.Code != http.StatusOK {
			t.Fatalf("%s: %d, body=%s", path, resp.Code, resp.Body.String())
		}
		var feed feedResponse
		if err := json.Unmarshal(resp.Body.Bytes(), &feed); err != nil {
			t.Fatal(err)
		}
		return feed
	}

	// page is 1-indexed; limit applies to the legacy path too.
	first := get("/api/v1/chapters?sort=oldest&page=1&limit=4")
	if len(first.Chapters) != 4 || !first.HasMore || first.NextCursor == "" {
		t.Fatalf("page 1: len=%d has_more=%v next_cursor=%q", len(first.Chapters), first.HasMore, first.NextCursor)
	}
	second := get("/api/v1/chapters?sort=oldest&page=2&limit=4")
	if len(second.Chapters) != 3 || second.HasMore {
		t.Fatalf("page 2: len=%d has_more=%v", len(second.Chapters), second.HasMore)
	}
	seen := map[int64]bool{}
	all := append(append([]feedChapter{}, first.Chapters...), second.Chapters...)
	for _, c := range all {
		if seen[c.ID] {
			t.Fatalf("chapter %d served on both pages", c.ID)
		}
		seen[c.ID] = true
	}
	if len(seen) != 7 {
		t.Fatalf("legacy pages covered %d unique chapters, want 7", len(seen))
	}

	// Labels are populated on the legacy path (batched word-count lookup).
	if first.Chapters[0].WordCountLabel != "2.5k words" {
		t.Errorf("page1 chapters[0].word_count_label = %q, want \"2.5k words\"", first.Chapters[0].WordCountLabel)
	}
	if first.Chapters[0].PublishedLabel == "" {
		t.Error("page1 chapters[0].published_label empty")
	}
	if first.Chapters[0].SeriesTitle != "Keyset Fiction" {
		t.Errorf("series_title = %q", first.Chapters[0].SeriesTitle)
	}

	// The legacy page's next_cursor must continue seamlessly in cursor mode:
	// following it yields exactly the rows page 2 showed — no overlap with
	// page 1, same set as page 2.
	page1IDs := make(map[int64]bool, len(first.Chapters))
	for _, c := range first.Chapters {
		page1IDs[c.ID] = true
	}
	page2IDs := make(map[int64]bool, len(second.Chapters))
	for _, c := range second.Chapters {
		page2IDs[c.ID] = true
	}
	rest := pageAll(t, mux, tok, "/api/v1/chapters?sort=oldest&limit=100&cursor="+first.NextCursor)
	if len(rest) != 3 {
		t.Fatalf("cursor continuation after page 1: %d chapters, want 3", len(rest))
	}
	for _, id := range rest {
		if page1IDs[id] {
			t.Errorf("cursor continuation re-served page-1 chapter %d", id)
		}
		if !page2IDs[id] {
			t.Errorf("cursor continuation served chapter %d, which page 2 did not", id)
		}
	}
}

// ---------------------------------------------------------------------------
// Store-level checks for the reworked queries
// ---------------------------------------------------------------------------

// newStoreFixture returns a *handlers.Store backed by a fresh temp DB.
func newStoreFixture(t *testing.T) *handlers.Store {
	t.Helper()
	_, _, _, store, _, _ := setupServerWithStore(t)
	return store
}

func TestGetSeriesViewExcludesChapterless(t *testing.T) {
	store := newStoreFixture(t)
	for i := 0; i < 3; i++ {
		sid, err := store.AddSeries(models.Series{
			Title:        fmt.Sprintf("S%d", i),
			SourceURL:    fmt.Sprintf("https://example.com/s%d", i),
			ProviderName: "test",
			Status:       "active",
		})
		if err != nil {
			t.Fatal(err)
		}
		if _, err := store.InsertChapters(sid, []models.Chapter{{Title: "c1", URL: fmt.Sprintf("https://example.com/s%d/c1", i)}}); err != nil {
			t.Fatal(err)
		}
	}
	// A series without chapters must stay excluded (emptiness semantics the
	// dashboard template relies on).
	emptyID, err := store.AddSeries(models.Series{
		Title: "Empty", SourceURL: "https://example.com/empty", ProviderName: "test", Status: "active",
	})
	if err != nil {
		t.Fatal(err)
	}

	view, err := store.GetSeriesView()
	if err != nil {
		t.Fatal(err)
	}
	if len(view) != 3 {
		t.Fatalf("GetSeriesView returned %d series, want 3 (chapterless series excluded)", len(view))
	}
	for _, swc := range view {
		if swc.Series.ID == emptyID {
			t.Error("chapterless series leaked into the view")
		}
	}
}

func TestGetAdjacentChapterIDsSingleQuery(t *testing.T) {
	store := newStoreFixture(t)
	_, chapters := seedTextSeries(t, store, 3)

	prev, next, err := store.GetAdjacentChapterIDs(chapters[1].ID)
	if err != nil {
		t.Fatal(err)
	}
	if prev != chapters[0].ID {
		t.Errorf("prev = %d, want %d", prev, chapters[0].ID)
	}
	if next != chapters[2].ID {
		t.Errorf("next = %d, want %d", next, chapters[2].ID)
	}

	// Edges: first chapter has no prev, last has no next.
	prev, next, _ = store.GetAdjacentChapterIDs(chapters[0].ID)
	if prev != 0 || next != chapters[1].ID {
		t.Errorf("first chapter prev/next = %d/%d, want 0/%d", prev, next, chapters[1].ID)
	}
	prev, next, _ = store.GetAdjacentChapterIDs(chapters[2].ID)
	if prev != chapters[1].ID || next != 0 {
		t.Errorf("last chapter prev/next = %d/%d, want %d/0", prev, next, chapters[1].ID)
	}

	// Missing chapter: error surfaces (callers ignore it, but keep semantics).
	if _, _, err := store.GetAdjacentChapterIDs(99999); err == nil {
		t.Error("missing chapter should return an error")
	}
}

func TestGetUnreadChapterCount(t *testing.T) {
	store := newStoreFixture(t)
	_, chapters := seedTextSeries(t, store, 4)

	n, err := store.GetUnreadChapterCount()
	if err != nil {
		t.Fatal(err)
	}
	if n != 4 {
		t.Fatalf("unread = %d, want 4", n)
	}
	if _, err := store.MarkChapterRead(chapters[0].ID); err != nil {
		t.Fatal(err)
	}
	n, _ = store.GetUnreadChapterCount()
	if n != 3 {
		t.Fatalf("unread after read = %d, want 3", n)
	}
}

// issueTestToken mints a bearer token for user 1, mirroring the pattern in
// downloads_test.go.
func issueTestToken(t *testing.T, database *database2.DB) string {
	t.Helper()
	tokens := api.NewTokenStore(database)
	plaintext, _, err := tokens.IssueToken(context.Background(), 1, "test", "")
	if err != nil {
		t.Fatal(err)
	}
	return plaintext
}
