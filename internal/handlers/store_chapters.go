package handlers

import (
	"database/sql"
	"fmt"
	"time"

	"github.com/linuxnoodle/webfictionpoller/internal/models"
)

// timeViewOrder resolves the time-view ordering column and direction from a
// sortBy key. Vocabulary (shared by the offset and keyset paths):
//   - "received"  → created_at DESC  (arrival order; v1 feed legacy default)
//   - "oldest"    → published_at ASC
//   - anything else (incl. "published") → published_at DESC
//
// The id tiebreak makes the order total, which the keyset cursor relies on.
func timeViewOrder(sortBy string) (orderCol string, asc bool) {
	switch sortBy {
	case "received":
		return "c.created_at", false
	case "oldest":
		return "c.published_at", true
	default:
		return "c.published_at", false
	}
}

func (s *Store) GetTimeView(page, pageSize int, sortBy string, unreadOnly bool) ([]models.ChapterWithSeries, error) {
	orderCol, asc := timeViewOrder(sortBy)
	offset := page * pageSize

	dir := "DESC"
	if asc {
		dir = "ASC"
	}
	whereClause := "s.status IN ('active', 'binge')"
	if unreadOnly {
		whereClause += " AND c.is_read = FALSE"
	}
	rows, err := s.db.Query(fmt.Sprintf(`
		SELECT c.id, c.series_id, c.title, c.url, c.published_at, c.is_read, c.created_at,
		       s.title, s.author, s.provider_name, s.rating, s.source_url
		FROM chapters c
		JOIN series s ON c.series_id = s.id
		WHERE %s
		ORDER BY %s %s, c.id %s
		LIMIT ? OFFSET ?
	`, whereClause, orderCol, dir, dir), pageSize, offset)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	var result []models.ChapterWithSeries
	for rows.Next() {
		var cws models.ChapterWithSeries
		if err := rows.Scan(&cws.ID, &cws.SeriesID, &cws.Title, &cws.URL, &cws.PublishedAt,
			&cws.IsRead, &cws.CreatedAt, &cws.SeriesTitle, &cws.SeriesAuthor,
			&cws.ProviderName, &cws.SeriesRating, &cws.SeriesSourceURL); err != nil {
			return nil, err
		}
		result = append(result, cws)
	}
	return result, nil
}

// ChapterFeedRow is a time-view row plus word_count (the models projection
// doesn't carry it) so feed handlers can attach humanized labels.
type ChapterFeedRow struct {
	models.ChapterWithSeries
	WordCount int
}

// GetTimeViewCursor is the keyset-paginated sibling of GetTimeView: no
// OFFSET, so deep pages stay cheap. Rows strictly follow (orderCol, id)
// after the supplied cursor position; callers page by passing the last row's
// (timestamp, id) back in. limit is honored exactly — request limit+1 when
// you need a has_more signal.
func (s *Store) GetTimeViewCursor(after time.Time, afterID int64, limit int, sortBy string, unreadOnly bool) ([]ChapterFeedRow, error) {
	orderCol, asc := timeViewOrder(sortBy)

	op, dir := "<", "DESC"
	if asc {
		op, dir = ">", "ASC"
	}
	// Row-value-safe keyset predicate, expanded as OR-of-comparisons: older
	// SQLite builds lack row-value `(a, b) < (?, ?)` support, and the
	// expanded form is portable across both dialects after ? rebinding.
	//
	// SQLite wrinkle: chapters.created_at is filled by the bare
	// CURRENT_TIMESTAMP default ("YYYY-MM-DD HH:MM:SS", no zone) while bound
	// time args serialize with an offset — a direct text comparison would
	// misjudge equality. datetime() normalizes both sides to instants; it
	// truncates to seconds, but created_at is second-precision anyway.
	// Postgres compares timestamptz natively and needs no wrapping.
	cursorCol, cursorArg := orderCol, "?"
	if orderCol == "c.created_at" && !s.db.IsPostgres() {
		cursorCol, cursorArg = "datetime(c.created_at)", "datetime(?)"
	}
	cursorPred := fmt.Sprintf("(%s %s %s OR (%s = %s AND c.id %s ?))", cursorCol, op, cursorArg, cursorCol, cursorArg, op)

	whereClause := "s.status IN ('active', 'binge')"
	if unreadOnly {
		whereClause += " AND c.is_read = FALSE"
	}

	query := fmt.Sprintf(`
		SELECT c.id, c.series_id, c.title, c.url, c.published_at, c.is_read, c.created_at,
		       COALESCE(c.word_count, 0),
		       s.title, s.author, s.provider_name, s.rating, s.source_url
		FROM chapters c
		JOIN series s ON c.series_id = s.id
		WHERE %s AND %s
		ORDER BY %s %s, c.id %s
		LIMIT ?
	`, whereClause, cursorPred, orderCol, dir, dir)
	rows, err := s.db.Query(query, after, after, afterID, limit)
	if err != nil {
		// Pre-migration DB without word_count: retry without the column.
		query = fmt.Sprintf(`
			SELECT c.id, c.series_id, c.title, c.url, c.published_at, c.is_read, c.created_at,
			       0,
			       s.title, s.author, s.provider_name, s.rating, s.source_url
			FROM chapters c
			JOIN series s ON c.series_id = s.id
			WHERE %s AND %s
			ORDER BY %s %s, c.id %s
			LIMIT ?
		`, whereClause, cursorPred, orderCol, dir, dir)
		rows, err = s.db.Query(query, after, after, afterID, limit)
		if err != nil {
			return nil, err
		}
	}
	defer rows.Close()

	result := make([]ChapterFeedRow, 0, limit)
	for rows.Next() {
		var row ChapterFeedRow
		if err := rows.Scan(&row.ID, &row.SeriesID, &row.Title, &row.URL, &row.PublishedAt,
			&row.IsRead, &row.CreatedAt, &row.WordCount,
			&row.SeriesTitle, &row.SeriesAuthor,
			&row.ProviderName, &row.SeriesRating, &row.SeriesSourceURL); err != nil {
			return nil, err
		}
		result = append(result, row)
	}
	return result, rows.Err()
}

func (s *Store) getRecentChapters(seriesID int64, limit int) ([]models.Chapter, error) {
	rows, err := s.db.Query(`
		SELECT id, series_id, title, url, published_at, is_read, created_at
		FROM chapters
		WHERE series_id = ?
		ORDER BY published_at DESC
		LIMIT ?
	`, seriesID, limit)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	var chapters []models.Chapter
	for rows.Next() {
		var ch models.Chapter
		if err := rows.Scan(&ch.ID, &ch.SeriesID, &ch.Title, &ch.URL, &ch.PublishedAt, &ch.IsRead, &ch.CreatedAt); err != nil {
			return nil, err
		}
		chapters = append(chapters, ch)
	}
	return chapters, nil
}

func (s *Store) GetChapterWithProvider(chapterID int64) (*models.ChapterWithSeries, error) {
	var cws models.ChapterWithSeries
	err := s.db.QueryRow(`
		SELECT c.id, c.series_id, c.title, c.url, c.published_at, c.is_read, c.created_at,
		       c.preview_html,
		       s.title, s.author, s.provider_name, s.rating, s.source_url
		FROM chapters c
		JOIN series s ON c.series_id = s.id
		WHERE c.id = ?
	`, chapterID).Scan(&cws.ID, &cws.SeriesID, &cws.Title, &cws.URL, &cws.PublishedAt,
		&cws.IsRead, &cws.CreatedAt, &cws.PreviewHTML,
		&cws.SeriesTitle, &cws.SeriesAuthor, &cws.ProviderName, &cws.SeriesRating, &cws.SeriesSourceURL)
	if err == sql.ErrNoRows {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	return &cws, nil
}

func (s *Store) SavePreviewHTML(chapterID int64, html string) error {
	_, err := s.db.Exec("UPDATE chapters SET preview_html = ? WHERE id = ?", html, chapterID)
	return err
}

func (s *Store) MarkChapterRead(chapterID int64) (string, error) {
	var url string
	err := s.db.QueryRow("UPDATE chapters SET is_read = TRUE WHERE id = ? RETURNING url", chapterID).Scan(&url)
	if err == sql.ErrNoRows {
		return "", fmt.Errorf("chapter not found")
	}
	return url, err
}

func (s *Store) InsertChapters(seriesID int64, chapters []models.Chapter) (int, error) {
	inserted := 0
	for _, ch := range chapters {
		var publishedAt interface{}
		if !ch.PublishedAt.IsZero() {
			publishedAt = ch.PublishedAt
		} else {
			publishedAt = time.Now()
		}
		result, err := s.db.Exec(`
			INSERT INTO chapters (series_id, title, url, published_at)
			VALUES (?, ?, ?, ?)
			ON CONFLICT DO NOTHING
		`, seriesID, ch.Title, ch.URL, publishedAt)
		if err != nil {
			return inserted, err
		}
		if n, _ := result.RowsAffected(); n > 0 {
			inserted++
		}
	}
	return inserted, nil
}

func (s *Store) AddSeries(series models.Series) (int64, error) {
	var id int64
	if s.db.IsPostgres() {
		// pgx/stdlib does not implement LastInsertId(); use RETURNING id.
		// ON CONFLICT DO NOTHING means no row is returned on a duplicate —
		// translate sql.ErrNoRows into id=0 (the "already tracked" signal
		// the handler expects) instead of an error.
		err := s.db.QueryRow(`
			INSERT INTO series (title, author, source_url, provider_name, rating, status, summary, image_url, archive)
			VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
			ON CONFLICT (source_url) DO NOTHING
			RETURNING id
		`, series.Title, series.Author, series.SourceURL, series.ProviderName, series.Rating, series.Status, series.Summary, series.ImageURL, series.Archive).Scan(&id)
		if err != nil && err != sql.ErrNoRows {
			return 0, err
		}
	} else {
		result, err := s.db.Exec(`
			INSERT INTO series (title, author, source_url, provider_name, rating, status, summary, image_url, archive)
			VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
			ON CONFLICT DO NOTHING
		`, series.Title, series.Author, series.SourceURL, series.ProviderName, series.Rating, series.Status, series.Summary, series.ImageURL, series.Archive)
		if err != nil {
			return 0, err
		}
		id, err = result.LastInsertId()
		if err != nil {
			return id, err
		}
	}
	// Maintain the series_sources invariant: every series has >=1 source,
	// the first one being the primary. When AddSeries is a no-op due to an
	// existing source_url, result.LastInsertId may be 0 or a stale id — in
	// that case AddSource's ON CONFLICT clause handles the dup.
	if id > 0 && series.SourceURL != "" {
		_, _ = s.db.Exec(`
			INSERT INTO series_sources (series_id, provider_name, source_url, priority, is_primary)
			VALUES (?, ?, ?, 0, TRUE)
			ON CONFLICT DO NOTHING
		`, id, series.ProviderName, series.SourceURL)
	}
	return id, nil
}

func (s *Store) MarkAllSeriesRead(seriesID int64) error {
	_, err := s.db.Exec("UPDATE chapters SET is_read = TRUE WHERE series_id = ?", seriesID)
	return err
}

func (s *Store) MarkAllChaptersRead() error {
	_, err := s.db.Exec("UPDATE chapters SET is_read = TRUE WHERE is_read = FALSE")
	return err
}
