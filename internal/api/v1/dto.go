package v1

import (
	"strconv"
	"strings"
	"time"

	"github.com/linuxnoodle/webfictionpoller/internal/models"
)

// DTOs decouple the v1 wire format from internal model types. Adding a column
// to models.Series doesn't break mobile clients unless we explicitly add the
// field here.

// --- Text series ---

type seriesSummary struct {
	ID           int64     `json:"id"`
	Title        string    `json:"title"`
	Author       string    `json:"author,omitempty"`
	SourceURL    string    `json:"source_url"`
	ProviderName string    `json:"provider_name"`
	Rating       float64   `json:"rating"`
	Status       string    `json:"status"`
	Summary      string    `json:"summary,omitempty"`
	ImageURL     string    `json:"image_url,omitempty"`
	Archive      bool      `json:"archive"`
	CreatedAt    time.Time `json:"created_at"`
}

func toSeriesSummary(s models.Series) seriesSummary {
	return seriesSummary{
		ID:           s.ID,
		Title:        s.Title,
		Author:       s.Author,
		SourceURL:    s.SourceURL,
		ProviderName: s.ProviderName,
		Rating:       s.Rating,
		Status:       s.Status,
		Summary:      s.Summary,
		ImageURL:     s.ImageURL,
		Archive:      s.Archive,
		CreatedAt:    s.CreatedAt,
	}
}

// --- Comic series ---

type comicSeriesSummary struct {
	ID           int64   `json:"id"`
	SourceID     string  `json:"source_id"`
	Title        string  `json:"title"`
	Author       string  `json:"author,omitempty"`
	Artist       string  `json:"artist,omitempty"`
	Description  string  `json:"description,omitempty"`
	CoverURL     string  `json:"cover_url,omitempty"`
	SourceURL    string  `json:"source_url"`
	ProviderName string  `json:"provider_name"`
	Status       string  `json:"status"`
	Genres       string  `json:"genres,omitempty"`
	Rating       float64 `json:"rating"`
	CreatedAt    string  `json:"created_at,omitempty"`
}

func toComicSeriesSummary(s models.ComicSeries) comicSeriesSummary {
	return comicSeriesSummary{
		ID:           s.ID,
		SourceID:     s.SourceID,
		Title:        s.Title,
		Author:       s.Author,
		Artist:       s.Artist,
		Description:  s.Description,
		CoverURL:     s.CoverURL,
		SourceURL:    s.SourceURL,
		ProviderName: s.ProviderName,
		Status:       s.Status,
		Genres:       s.Genres,
		Rating:       s.Rating,
		CreatedAt:    s.CreatedAt,
	}
}

// --- Chapters (text) ---

type chapterFeedItem struct {
	ID          int64     `json:"id"`
	SeriesID    int64     `json:"series_id"`
	Title       string    `json:"title"`
	URL         string    `json:"url"`
	PublishedAt time.Time `json:"published_at"`
	IsRead      bool      `json:"is_read"`
	SeriesTitle string    `json:"series_title,omitempty"`
	Provider    string    `json:"provider,omitempty"`
	// Server-side humanized labels (atsu-style): the client renders these
	// directly instead of recomputing formatting. Empty when the underlying
	// value is unknown (e.g. word_count on the legacy page path).
	WordCountLabel string `json:"word_count_label,omitempty"`
	PublishedLabel string `json:"published_label,omitempty"`
}

type readerChapter struct {
	ID          int64     `json:"id"`
	Title       string    `json:"title"`
	PublishedAt time.Time `json:"published_at"`
	IsRead      bool      `json:"is_read"`
	WordCount   int       `json:"word_count,omitempty"`
	Premium     bool      `json:"premium,omitempty"`
	HasContent  bool      `json:"has_content"`
	URL         string    `json:"url,omitempty"`
}

func toReaderChapters(in []models.Chapter) []readerChapter {
	out := make([]readerChapter, 0, len(in))
	for _, c := range in {
		out = append(out, readerChapter{
			ID:          c.ID,
			Title:       c.Title,
			PublishedAt: c.PublishedAt,
			IsRead:      c.IsRead,
			HasContent:  c.ContentHTML != "",
			URL:         c.URL,
		})
	}
	return out
}

// --- Comic chapters ---

type comicChapter struct {
	ID          int64  `json:"id"`
	SeriesID    int64  `json:"series_id"`
	Title       string `json:"title"`
	ChapterNum  string `json:"chapter_num,omitempty"`
	VolumeNum   string `json:"volume_num,omitempty"`
	SourceURL   string `json:"source_url,omitempty"`
	Pages       int    `json:"pages"`
	IsRead      bool   `json:"is_read"`
	Downloaded  bool   `json:"downloaded"`
	PublishedAt string `json:"published_at,omitempty"`
}

func toComicChapters(in []models.ComicChapter) []comicChapter {
	out := make([]comicChapter, 0, len(in))
	for _, c := range in {
		out = append(out, comicChapter{
			ID:          c.ID,
			SeriesID:    c.SeriesID,
			Title:       c.Title,
			ChapterNum:  c.ChapterNum,
			VolumeNum:   c.VolumeNum,
			SourceURL:   c.SourceURL,
			Pages:       c.Pages,
			IsRead:      c.IsRead,
			Downloaded:  c.Downloaded,
			PublishedAt: c.PublishedAt,
		})
	}
	return out
}

// --- Discovery (text-series search) ---

type discoverResult struct {
	Title     string   `json:"title"`
	SourceURL string   `json:"source_url"`
	Author    string   `json:"author"`
	Summary   string   `json:"summary"`
	ImageURL  string   `json:"image_url"`
	Rating    float64  `json:"rating"`
	Status    string   `json:"status"`
	Tags      []string `json:"tags"`
	UpdatedAt string   `json:"updated_at"`
}

type discoverSearchResponse struct {
	Results  []discoverResult `json:"results"`
	HasNext  bool             `json:"has_next"`
	Provider string           `json:"provider"`
	Query    string           `json:"query"`
	Page     int              `json:"page"`
}

// providerInfo is the wire representation of plugin.Meta. Exposed via the
// /providers endpoint so mobile clients can render provider pickers and
// capability/auth badges without hardcoding the catalog.
type providerInfo struct {
	Name                string   `json:"name"`
	DisplayName         string   `json:"display_name"`
	Kind                string   `json:"kind"`
	Homepage            string   `json:"homepage,omitempty"`
	AuthModes           []string `json:"auth_modes"`
	PollIntervalDefault string   `json:"poll_interval_default,omitempty"`
}

// --- Server-side humanized labels (atsu.moe "views: 17.4M" pattern) ---
//
// The client renders these strings verbatim, so list screens never need to
// ship formatting logic (or a locale table for relative dates).

// wordCountLabel renders a chapter word count for list rows: "812 words",
// "3.4k words", "1.2M words". Empty when the count is unknown (0).
func wordCountLabel(n int) string {
	switch {
	case n <= 0:
		return ""
	case n >= 1_000_000:
		return scaledLabel(float64(n)/1_000_000, "M") + " words"
	case n >= 1000:
		return scaledLabel(float64(n)/1000, "k") + " words"
	default:
		return strconv.Itoa(n) + " words"
	}
}

// scaledLabel formats a scaled magnitude with one decimal place, dropping a
// trailing ".0" ("3.4k", "12k" — never "12.0k").
func scaledLabel(v float64, suffix string) string {
	s := strconv.FormatFloat(v, 'f', 1, 64)
	if strings.HasSuffix(s, ".0") {
		s = s[:len(s)-2]
	}
	return s + suffix
}

// publishedLabel renders a timestamp relative to now: "just now", "5m ago",
// "2h ago", "3d ago", then falls back to a calendar date "Jan 5".
func publishedLabel(t time.Time) string {
	if t.IsZero() {
		return ""
	}
	d := time.Since(t)
	switch {
	case d < 0:
		return "just now"
	case d < time.Minute:
		return "just now"
	case d < time.Hour:
		return strconv.Itoa(int(d.Minutes())) + "m ago"
	case d < 24*time.Hour:
		return strconv.Itoa(int(d.Hours())) + "h ago"
	case d < 7*24*time.Hour:
		return strconv.Itoa(int(d.Hours()/24)) + "d ago"
	default:
		return t.Format("Jan 2")
	}
}

// --- Keyset cursor helpers ---
//
// Cursors are opaque "<unix-nanos>__<chapterID>" tokens. Nanoseconds (rather
// than the coarser seconds) keep the tie-break correct when several chapters
// land inside the same second; the double-underscore separator can never
// appear in either integer, so parsing is unambiguous.

func encodeCursor(t time.Time, id int64) string {
	return strconv.FormatInt(t.UnixNano(), 10) + "__" + strconv.FormatInt(id, 10)
}

// decodeCursor parses a cursor produced by encodeCursor. ok is false when the
// token is malformed; callers answer 400 invalid_cursor.
func decodeCursor(s string) (t time.Time, id int64, ok bool) {
	secs, idStr, found := strings.Cut(s, "__")
	if !found {
		return time.Time{}, 0, false
	}
	nanos, err := strconv.ParseInt(secs, 10, 64)
	if err != nil || nanos <= 0 {
		return time.Time{}, 0, false
	}
	id, err = strconv.ParseInt(idStr, 10, 64)
	if err != nil || id <= 0 {
		return time.Time{}, 0, false
	}
	return time.Unix(0, nanos).UTC(), id, true
}

// --- Library page aggregate (atsu /api/manga/page pattern) ---

// textSeriesPageSeries is a seriesSummary fattened with progress counters for
// the series page: everything a list header needs in one round trip.
type textSeriesPageSeries struct {
	seriesSummary
	ChapterCount      int   `json:"chapter_count"`
	UnreadCount       int   `json:"unread_count"`
	LastReadChapterID int64 `json:"last_read_chapter_id"` // 0 = nothing read yet
}

// textChapterRow is the minimal chapter row for the full-list payload. Labels
// are precomputed server-side.
type textChapterRow struct {
	ID             int64     `json:"id"`
	Title          string    `json:"title"`
	PublishedAt    time.Time `json:"published_at"`
	IsRead         bool      `json:"is_read"`
	HasContent     bool      `json:"has_content"`
	WordCount      int       `json:"word_count"`
	Premium        bool      `json:"premium"`
	URL            string    `json:"url"`
	WordCountLabel string    `json:"word_count_label,omitempty"`
	PublishedLabel string    `json:"published_label,omitempty"`
}

// comicSeriesPageSeries is a comicSeriesSummary plus progress counters.
type comicSeriesPageSeries struct {
	comicSeriesSummary
	ChapterCount int `json:"chapter_count"`
	UnreadCount  int `json:"unread_count"`
}

// --- Comic reading manifest (atsu /api/read/chapter pattern) ---

// readChapterChapter is the minimal chapter header for the reader manifest.
type readChapterChapter struct {
	ID         int64  `json:"id"`
	SeriesID   int64  `json:"series_id"`
	Title      string `json:"title"`
	ChapterNum string `json:"chapter_num,omitempty"`
	VolumeNum  string `json:"volume_num,omitempty"`
}

// readChapterPage is one manifest page row. URL points at the local
// /comics/page/{chapterID}/{index} image endpoint (ETag + immutable), and
// the dimensions power aspect-ratio placeholders before images arrive.
type readChapterPage struct {
	Index       int     `json:"index"`
	URL         string  `json:"url"`
	Width       int     `json:"width"`
	Height      int     `json:"height"`
	AspectRatio float64 `json:"aspect_ratio"`
	ContentType string  `json:"content_type,omitempty"`
}

// readChapterResponse is the whole reader screen in one payload. The
// adjacent-chapter ids are omitted entirely when there is no such chapter.
type readChapterResponse struct {
	Chapter       readChapterChapter `json:"chapter"`
	Pages         []readChapterPage  `json:"pages"`
	PrevChapterID int64              `json:"prev_chapter_id,omitempty"`
	NextChapterID int64              `json:"next_chapter_id,omitempty"`
	Downloaded    bool               `json:"downloaded"`
}

// aspectRatio returns width/height, or 0 when the height is unknown so the
// client falls back to a default placeholder shape.
func aspectRatio(w, h int) float64 {
	if h <= 0 {
		return 0
	}
	return float64(w) / float64(h)
}

// --- Parsing helpers (kept here so the server file imports stay minimal) ---

func parseID(s string) (int64, error) {
	return strconv.ParseInt(s, 10, 64)
}

func parseIntParam(s string) (int, error) {
	return strconv.Atoi(s)
}
