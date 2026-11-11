package handlers

import (
	"database/sql"
	"strings"
	"time"

	"github.com/linuxnoodle/webfictionpoller/internal/models"
)

// Fat aggregates backing GET /api/v1/library/{id}/page — the atsu.moe
// "/api/manga/page" pattern: one API round trip returns everything a series
// screen needs (series header + full chapter list + sources). Each aggregate
// runs a fixed number of batched queries — never one query per chapter.

// TextSeriesPage is the kind=text aggregate.
type TextSeriesPage struct {
	Series   models.Series
	Chapters []TextChapterRow // published ASC (reader order)
	Sources  []models.SeriesSource
}

// TextChapterRow is the minimal chapter projection for the full-list payload:
// identity, progress, cache/premium flags and stats — no HTML blobs.
type TextChapterRow struct {
	ID          int64
	Title       string
	PublishedAt time.Time
	IsRead      bool
	HasContent  bool
	WordCount   int
	Premium     bool
	URL         string
}

// GetTextSeriesPage loads the full text-series page in three batched queries
// (series row, chapter rows, sources). Returns (nil, nil) when the series
// doesn't exist.
func (s *Store) GetTextSeriesPage(seriesID int64) (*TextSeriesPage, error) {
	var ser models.Series
	err := s.db.QueryRow(`
		SELECT id, title, author, source_url, provider_name, rating, status, summary, image_url, archive, created_at
		FROM series WHERE id = ?
	`, seriesID).Scan(&ser.ID, &ser.Title, &ser.Author, &ser.SourceURL, &ser.ProviderName,
		&ser.Rating, &ser.Status, &ser.Summary, &ser.ImageURL, &ser.Archive, &ser.CreatedAt)
	if err == sql.ErrNoRows {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}

	chapters, err := s.getTextSeriesChapterRows(seriesID)
	if err != nil {
		return nil, err
	}
	sources, err := s.ListSources(seriesID)
	if err != nil {
		return nil, err
	}
	return &TextSeriesPage{Series: ser, Chapters: chapters, Sources: sources}, nil
}

// getTextSeriesChapterRows fetches every chapter row for a series in one
// query, ordered oldest-first (reader order). has_content uses the same
// OCTET_LENGTH semantics as GetReaderChapters. word_count/premium are recent
// columns; on pre-migration DBs where they're missing we retry without them.
func (s *Store) getTextSeriesChapterRows(seriesID int64) ([]TextChapterRow, error) {
	rows, err := s.db.Query(`
		SELECT id, title, published_at, is_read,
		       CASE WHEN OCTET_LENGTH(content_html) > 0 THEN 1 ELSE 0 END as has_content,
		       COALESCE(word_count, 0), COALESCE(premium, FALSE), url
		FROM chapters WHERE series_id = ?
		ORDER BY published_at ASC, id ASC
	`, seriesID)
	if err != nil {
		rows, err = s.db.Query(`
			SELECT id, title, published_at, is_read,
			       CASE WHEN OCTET_LENGTH(content_html) > 0 THEN 1 ELSE 0 END as has_content,
			       0, FALSE, url
			FROM chapters WHERE series_id = ?
			ORDER BY published_at ASC, id ASC
		`, seriesID)
		if err != nil {
			return nil, err
		}
	}
	defer rows.Close()

	out := make([]TextChapterRow, 0, 64)
	for rows.Next() {
		var r TextChapterRow
		if err := rows.Scan(&r.ID, &r.Title, &r.PublishedAt, &r.IsRead, &r.HasContent, &r.WordCount, &r.Premium, &r.URL); err != nil {
			return nil, err
		}
		out = append(out, r)
	}
	return out, rows.Err()
}

// ComicSeriesPage is the kind=comic aggregate.
type ComicSeriesPage struct {
	Series       models.ComicSeries
	Chapters     []models.ComicChapter // chapter_num ASC
	TotalChapter int
	ReadChapter  int
}

// GetComicSeriesPage composes the comic aggregate from the existing batched
// comic queries (series row, chapter counts, full chapter list). Returns
// (nil, nil) when the series doesn't exist.
func (s *Store) GetComicSeriesPage(seriesID int64) (*ComicSeriesPage, error) {
	ser, err := s.GetComicSeriesByID(seriesID)
	if err != nil {
		return nil, err
	}
	if ser == nil {
		return nil, nil
	}
	total, read, _, err := s.GetComicChapterCounts(seriesID)
	if err != nil {
		return nil, err
	}
	chapters, err := s.GetComicChapters(seriesID)
	if err != nil {
		return nil, err
	}
	return &ComicSeriesPage{Series: *ser, Chapters: chapters, TotalChapter: total, ReadChapter: read}, nil
}

// GetChapterWordCounts batch-resolves word counts for a set of chapter IDs in
// one query. Used to humanize feed rows on the legacy offset path, where the
// time-view projection doesn't carry word_count. Missing IDs are simply
// absent from the map.
func (s *Store) GetChapterWordCounts(ids []int64) (map[int64]int, error) {
	if len(ids) == 0 {
		return map[int64]int{}, nil
	}
	placeholders := strings.Repeat("?,", len(ids))
	placeholders = placeholders[:len(placeholders)-1]
	args := make([]interface{}, len(ids))
	for i, id := range ids {
		args[i] = id
	}
	rows, err := s.db.Query(`
		SELECT id, COALESCE(word_count, 0) FROM chapters WHERE id IN (`+placeholders+`)
	`, args...)
	if err != nil {
		// Pre-migration DB without the word_count column: no labels.
		if strings.Contains(err.Error(), "word_count") {
			return map[int64]int{}, nil
		}
		return nil, err
	}
	defer rows.Close()

	out := make(map[int64]int, len(ids))
	for rows.Next() {
		var id int64
		var wc int
		if err := rows.Scan(&id, &wc); err != nil {
			return nil, err
		}
		out[id] = wc
	}
	return out, rows.Err()
}
