package handlers

import (
	"database/sql"
	"fmt"
	"strings"

	"github.com/linuxnoodle/webfictionpoller/internal/models"
)

// GetSeriesView returns the active/binge series that have at least one
// chapter, in dashboard order, each with its 30 most recent chapters. It
// used to run a getRecentChapters query PER series (N+1); the recent
// chapters are now resolved for ALL series in one batched window-function
// query, preserving the exported shape.
func (s *Store) GetSeriesView() ([]models.SeriesWithChapters, error) {
	rows, err := s.db.Query(`
		SELECT s.id, s.title, s.author, s.source_url, s.provider_name, s.rating, s.status, s.summary, s.image_url, s.archive, s.created_at
		FROM series s
		WHERE s.status IN ('active', 'binge')
		  AND EXISTS (SELECT 1 FROM chapters c WHERE c.series_id = s.id)
		ORDER BY s.rating ASC, s.title ASC
	`)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	var result []models.SeriesWithChapters
	index := make(map[int64]int, 16)
	for rows.Next() {
		var swc models.SeriesWithChapters
		if err := rows.Scan(&swc.Series.ID, &swc.Series.Title, &swc.Series.Author,
			&swc.Series.SourceURL, &swc.Series.ProviderName, &swc.Series.Rating,
			&swc.Series.Status, &swc.Series.Summary, &swc.Series.ImageURL, &swc.Series.Archive, &swc.Series.CreatedAt); err != nil {
			return nil, err
		}
		index[swc.Series.ID] = len(result)
		result = append(result, swc)
	}
	if err := rows.Err(); err != nil {
		return nil, err
	}
	if len(result) == 0 {
		return result, nil
	}

	// One batched query for the 30 most recent chapters of every series
	// above (ROW_NUMBER is supported by SQLite 3.25+ and Postgres 8.4+).
	chRows, err := s.db.Query(`
		SELECT c.series_id, c.id, c.series_id, c.title, c.url, c.published_at, c.is_read, c.created_at
		FROM (
			SELECT series_id, id, title, url, published_at, is_read, created_at,
			       ROW_NUMBER() OVER (PARTITION BY series_id ORDER BY published_at DESC, id DESC) AS rn
			FROM chapters
		) c
		WHERE c.rn <= 30
		ORDER BY c.series_id ASC, c.published_at DESC, c.id DESC
	`)
	if err != nil {
		return nil, err
	}
	defer chRows.Close()

	for chRows.Next() {
		var ch models.Chapter
		var seriesID int64
		if err := chRows.Scan(&seriesID, &ch.ID, &ch.SeriesID, &ch.Title, &ch.URL, &ch.PublishedAt, &ch.IsRead, &ch.CreatedAt); err != nil {
			return nil, err
		}
		if i, ok := index[seriesID]; ok {
			result[i].Chapters = append(result[i].Chapters, ch)
		}
	}
	if err := chRows.Err(); err != nil {
		return nil, err
	}
	return result, nil
}

// GetRecentChapters is the lightweight per-series variant for callers that
// need a series' most recent chapters without the full view.
func (s *Store) GetRecentChapters(seriesID int64, limit int) ([]models.Chapter, error) {
	return s.getRecentChapters(seriesID, limit)
}

func (s *Store) GetSeriesBySourceURL(sourceURL string) (*models.Series, error) {
	var ser models.Series
	err := s.db.QueryRow(`
		SELECT id, title, author, source_url, provider_name, rating, status, summary, image_url, archive, created_at
		FROM series WHERE source_url = ?
	`, sourceURL).Scan(&ser.ID, &ser.Title, &ser.Author, &ser.SourceURL, &ser.ProviderName, &ser.Rating, &ser.Status, &ser.Summary, &ser.ImageURL, &ser.Archive, &ser.CreatedAt)
	if err == sql.ErrNoRows {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	return &ser, nil
}

func (s *Store) ListSeries() ([]models.Series, error) {
	return s.ListSeriesSorted("title")
}

func (s *Store) ListSeriesSorted(sortKey string) ([]models.Series, error) {
	orderBy := "s.title ASC"
	switch sortKey {
	case "provider":
		orderBy = "s.provider_name ASC, s.title ASC"
	case "rating":
		orderBy = "s.rating DESC, s.title ASC"
	case "status":
		orderBy = "s.status ASC, s.title ASC"
	case "author":
		orderBy = "s.author ASC, s.title ASC"
	}
	rows, err := s.db.Query(fmt.Sprintf(`
		SELECT id, title, author, source_url, provider_name, rating, status, summary, image_url, archive, created_at
		FROM series s ORDER BY %s
	`, orderBy))
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	var series []models.Series
	for rows.Next() {
		var s models.Series
		if err := rows.Scan(&s.ID, &s.Title, &s.Author, &s.SourceURL, &s.ProviderName, &s.Rating, &s.Status, &s.Summary, &s.ImageURL, &s.Archive, &s.CreatedAt); err != nil {
			return nil, err
		}
		series = append(series, s)
	}
	return series, nil
}

func (s *Store) GetRatingDistribution() ([]models.RatingBucket, error) {
	rows, err := s.db.Query(`
		SELECT ROUND(CAST(rating AS numeric), 1), COUNT(*)
		FROM series
		WHERE rating >= 0
		GROUP BY ROUND(CAST(rating AS numeric), 1)
		ORDER BY ROUND(CAST(rating AS numeric), 1) ASC
	`)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	var buckets []models.RatingBucket
	for rows.Next() {
		var b models.RatingBucket
		if err := rows.Scan(&b.Rating, &b.Count); err != nil {
			return nil, err
		}
		buckets = append(buckets, b)
	}
	return buckets, nil
}

func (s *Store) UpdateSeriesStatus(id int64, status string) error {
	_, err := s.db.Exec("UPDATE series SET status = ? WHERE id = ?", status, id)
	return err
}

func (s *Store) UpdateSeriesRating(id int64, rating float64) error {
	_, err := s.db.Exec("UPDATE series SET rating = ? WHERE id = ?", rating, id)
	return err
}

func (s *Store) GetAllActiveSeries() ([]models.Series, error) {
	rows, err := s.db.Query(`
		SELECT id, title, author, source_url, provider_name, rating, status, summary, image_url, archive, created_at
		FROM series WHERE status IN ('active', 'binge')
	`)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	var series []models.Series
	for rows.Next() {
		var s models.Series
		if err := rows.Scan(&s.ID, &s.Title, &s.Author, &s.SourceURL, &s.ProviderName, &s.Rating, &s.Status, &s.Summary, &s.ImageURL, &s.Archive, &s.CreatedAt); err != nil {
			return nil, err
		}
		series = append(series, s)
	}
	return series, nil
}

func (s *Store) GetSeriesByID(id int64) (*models.Series, error) {
	var ser models.Series
	err := s.db.QueryRow(`
		SELECT id, title, author, source_url, provider_name, rating, status, summary, image_url, archive, created_at
		FROM series WHERE id = ?
	`, id).Scan(&ser.ID, &ser.Title, &ser.Author, &ser.SourceURL, &ser.ProviderName, &ser.Rating, &ser.Status, &ser.Summary, &ser.ImageURL, &ser.Archive, &ser.CreatedAt)
	if err != nil {
		return nil, err
	}
	return &ser, nil
}

func (s *Store) DeleteSeries(id int64) error {
	_, err := s.db.Exec("DELETE FROM chapters WHERE series_id = ?", id)
	if err != nil {
		return err
	}
	_, err = s.db.Exec("DELETE FROM series WHERE id = ?", id)
	return err
}

func (s *Store) GetDashboardStats() (DashboardStats, error) {
	var stats DashboardStats
	// The unread subselect stays a bare `COUNT(*) ... WHERE is_read = FALSE`
	// so the partial index idx_chapters_unread (is_read = FALSE) can satisfy
	// it with an index-only scan.
	err := s.db.QueryRow(`
		SELECT
			(SELECT COUNT(*) FROM series) as total_series,
			(SELECT COUNT(*) FROM series WHERE status IN ('active', 'binge')) as active_series,
			(SELECT COUNT(*) FROM chapters WHERE is_read = FALSE) as unread_chapters
	`).Scan(&stats.TotalSeries, &stats.ActiveSeries, &stats.UnreadChapter)
	if err != nil {
		return stats, err
	}
	return stats, nil
}

// GetUnreadChapterCount backs /api/v1/unread-count: unlike GetDashboardStats
// it doesn't also count the series tables, so it's a single index-scan COUNT.
func (s *Store) GetUnreadChapterCount() (int, error) {
	var n int
	err := s.db.QueryRow(`SELECT COUNT(*) FROM chapters WHERE is_read = FALSE`).Scan(&n)
	return n, err
}

func (s *Store) SearchSeries(query string) ([]models.Series, error) {
	q := "%" + strings.ToLower(query) + "%"
	rows, err := s.db.Query(`
		SELECT id, title, author, source_url, provider_name, rating, status, summary, image_url, archive, created_at
		FROM series WHERE LOWER(title) LIKE ? OR LOWER(author) LIKE ?
		ORDER BY title ASC LIMIT 20
	`, q, q)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	var series []models.Series
	for rows.Next() {
		var s models.Series
		if err := rows.Scan(&s.ID, &s.Title, &s.Author, &s.SourceURL, &s.ProviderName, &s.Rating, &s.Status, &s.Summary, &s.ImageURL, &s.Archive, &s.CreatedAt); err != nil {
			return nil, err
		}
		series = append(series, s)
	}
	return series, nil
}
