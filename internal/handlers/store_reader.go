package handlers

import (
	"database/sql"
	"time"

	"github.com/linuxnoodle/webfictionpoller/internal/models"
)

func (s *Store) GetReaderChapters(seriesID int64) ([]models.Chapter, error) {
	// Try with word_count + premium columns (post-migration). Fall back to
	// the legacy query if the columns don't exist yet.
	rows, err := s.db.Query(`
		SELECT id, series_id, title, url, published_at, is_read,
		       CASE WHEN OCTET_LENGTH(content_html) > 0 THEN 1 ELSE 0 END as has_content,
		       COALESCE(word_count, 0), COALESCE(premium, FALSE)
		FROM chapters WHERE series_id = ?
		ORDER BY published_at ASC
	`, seriesID)
	if err != nil {
		rows, err = s.db.Query(`
			SELECT id, series_id, title, url, published_at, is_read,
			       CASE WHEN OCTET_LENGTH(content_html) > 0 THEN 1 ELSE 0 END as has_content
			FROM chapters WHERE series_id = ?
			ORDER BY published_at ASC
		`, seriesID)
		if err != nil {
			return nil, err
		}
	}
	defer rows.Close()

	var chapters []models.Chapter
	for rows.Next() {
		var ch models.Chapter
		var hasContent bool
		// Try scanning with word_count + premium; fall back to without.
		var wc int
		var prem bool
		if err := rows.Scan(&ch.ID, &ch.SeriesID, &ch.Title, &ch.URL, &ch.PublishedAt, &ch.IsRead, &hasContent, &wc, &prem); err != nil {
			// Re-seek this row isn't possible; if scan fails it's likely
			// because the SELECT had fewer columns (fallback query). Re-query.
			break
		}
		if hasContent {
			ch.ContentHTML = "archived"
		}
		chapters = append(chapters, ch)
	}
	// If we broke out of the scan loop (column count mismatch from
	// fallback query), re-run with the simpler SELECT + Scan.
	if chapters == nil {
		return s.getReaderChaptersLegacy(seriesID)
	}
	return chapters, nil
}

// getReaderChaptersLegacy queries without word_count/premium columns.
func (s *Store) getReaderChaptersLegacy(seriesID int64) ([]models.Chapter, error) {
	rows, err := s.db.Query(`
		SELECT id, series_id, title, url, published_at, is_read,
		       CASE WHEN OCTET_LENGTH(content_html) > 0 THEN 1 ELSE 0 END as has_content
		FROM chapters WHERE series_id = ?
		ORDER BY published_at ASC
	`, seriesID)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	var chapters []models.Chapter
	for rows.Next() {
		var ch models.Chapter
		var hasContent bool
		if err := rows.Scan(&ch.ID, &ch.SeriesID, &ch.Title, &ch.URL, &ch.PublishedAt, &ch.IsRead, &hasContent); err != nil {
			return nil, err
		}
		if hasContent {
			ch.ContentHTML = "archived"
		}
		chapters = append(chapters, ch)
	}
	return chapters, nil
}

func (s *Store) GetReaderChapterContent(id int64) (string, int64, error) {
	var contentBytes []byte
	var compressed bool
	var seriesID int64
	err := s.db.QueryRow(`
		SELECT content_html, COALESCE(content_compressed, FALSE), series_id FROM chapters WHERE id = ?
	`, id).Scan(&contentBytes, &compressed, &seriesID)
	if err == sql.ErrNoRows {
		return "", 0, nil
	}
	if err != nil {
		return "", 0, err
	}
	if len(contentBytes) == 0 {
		return "", seriesID, nil
	}
	if compressed {
		return decompressGzip(contentBytes), seriesID, nil
	}
	return string(contentBytes), seriesID, nil
}

// ChapterContentMeta is the metadata surfaced alongside the body HTML
// when the reader or API requests a chapter.
type ChapterContentMeta struct {
	HTML       string
	WordCount  int
	Premium    bool
	Title      string
	SeriesID   int64
	HasContent bool // true when HTML is cached locally
}

// GetChapterForReader returns the chapter body + metadata in a single query.
// When the chapter isn't cached locally, HasContent is false and HTML is
// empty; the caller (reader handler or API) can then decide to live-fetch
// via the provider's ContentFetcher.
func (s *Store) GetChapterForReader(id int64) (*ChapterContentMeta, error) {
	var m ChapterContentMeta
	var contentBytes []byte
	var compressed bool
	// Try the full query (includes word_count + premium from the new
	// migrations). If those columns don't exist yet (migration hasn't run
	// on an upgraded DB), fall back to the legacy query without them.
	err := s.db.QueryRow(`
		SELECT content_html, COALESCE(content_compressed, FALSE),
		       COALESCE(word_count, 0), COALESCE(premium, FALSE),
		       title, series_id
		FROM chapters WHERE id = ?
	`, id).Scan(&contentBytes, &compressed, &m.WordCount, &m.Premium, &m.Title, &m.SeriesID)
	if err != nil {
		// Fallback: query without word_count/premium (for pre-migration DBs).
		m.WordCount = 0
		m.Premium = false
		err = s.db.QueryRow(`
			SELECT content_html, COALESCE(content_compressed, FALSE),
			       title, series_id
			FROM chapters WHERE id = ?
		`, id).Scan(&contentBytes, &compressed, &m.Title, &m.SeriesID)
	}
	if err == sql.ErrNoRows {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	if len(contentBytes) > 0 {
		m.HasContent = true
		if compressed {
			m.HTML = decompressGzip(contentBytes)
		} else {
			m.HTML = string(contentBytes)
		}
	}
	return &m, nil
}

func (s *Store) GetReadingProgress(seriesID int64) (int64, float64, error) {
	var chapterID int64
	var scrollPos float64
	err := s.db.QueryRow(`
		SELECT chapter_id, scroll_position FROM reading_progress WHERE series_id = ?
	`, seriesID).Scan(&chapterID, &scrollPos)
	if err == sql.ErrNoRows {
		return 0, 0, nil
	}
	if err != nil {
		return 0, 0, err
	}
	return chapterID, scrollPos, nil
}

func (s *Store) SaveReadingProgress(seriesID, chapterID int64, scrollPos float64) error {
	_, err := s.db.Exec(`
		INSERT INTO reading_progress (series_id, chapter_id, scroll_position, updated_at)
		VALUES (?, ?, ?, ?)
		ON CONFLICT (series_id) DO UPDATE SET chapter_id = EXCLUDED.chapter_id, scroll_position = EXCLUDED.scroll_position, updated_at = EXCLUDED.updated_at
	`, seriesID, chapterID, scrollPos, time.Now())
	return err
}

// GetAdjacentChapterIDs resolves the neighboring chapter ids (same series,
// published just before/after the given chapter) in a single round trip —
// previously three queries per reader page load. Missing neighbors scan as 0.
func (s *Store) GetAdjacentChapterIDs(chapterID int64) (prev, next int64, err error) {
	var prevID, nextID sql.NullInt64
	err = s.db.QueryRow(`
		SELECT
			(SELECT p.id FROM chapters p
			 WHERE p.series_id = c.series_id AND p.published_at < c.published_at
			 ORDER BY p.published_at DESC, p.id DESC LIMIT 1) AS prev_id,
			(SELECT n.id FROM chapters n
			 WHERE n.series_id = c.series_id AND n.published_at > c.published_at
			 ORDER BY n.published_at ASC, n.id ASC LIMIT 1) AS next_id
		FROM chapters c WHERE c.id = ?
	`, chapterID).Scan(&prevID, &nextID)
	if err != nil {
		return 0, 0, err
	}
	return prevID.Int64, nextID.Int64, nil
}

func (s *Store) GetReaderSettings() (string, error) {
	var val string
	err := s.db.QueryRow("SELECT value FROM settings WHERE key = 'reader_settings'").Scan(&val)
	if err == sql.ErrNoRows {
		return "{}", nil
	}
	return val, err
}

func (s *Store) SaveReaderSettings(jsonStr string) error {
	_, err := s.db.Exec("INSERT INTO settings (key, value) VALUES ('reader_settings', ?) ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value", jsonStr)
	return err
}
