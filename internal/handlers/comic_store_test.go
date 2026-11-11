package handlers

import (
	"bytes"
	"context"
	"fmt"
	"image"
	"image/png"
	"os"
	"strconv"
	"testing"

	"github.com/linuxnoodle/webfictionpoller/internal/blob"
	"github.com/linuxnoodle/webfictionpoller/internal/models"
)

// testPNGBytes encodes a minimal w×h PNG so dimension decode paths run
// against real image headers without network fixtures.
func testPNGBytes(t *testing.T, w, h int) []byte {
	t.Helper()
	var buf bytes.Buffer
	if err := png.Encode(&buf, image.NewRGBA(image.Rect(0, 0, w, h))); err != nil {
		t.Fatal(err)
	}
	return buf.Bytes()
}

// newTestStoreWithBlob builds a Store backed by both a test DB (Postgres when
// WFP_TEST_PG is set, else a temp SQLite file) and a temp filesystem blob
// store, mirroring production wiring.
func newTestStoreWithBlob(t *testing.T) (*Store, *blob.FilesystemStore) {
	t.Helper()
	db := openTestDB(t)

	blobRoot, err := os.MkdirTemp("", "test-blob-*")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { os.RemoveAll(blobRoot) })
	fsBlob, err := blob.NewFilesystemStore(blobRoot)
	if err != nil {
		t.Fatal(err)
	}

	s := NewStore(db)
	s.SetBlobStore(fsBlob)
	return s, fsBlob
}

// addComicSeriesForTest inserts a comic series + chapter and returns the chapter id.
func addComicSeriesForTest(t *testing.T, s *Store, title string) (seriesID, chapterID int64) {
	t.Helper()
	sid, err := s.AddComicSeries(models.ComicSeries{
		SourceID:     "src-" + title,
		Title:        title,
		SourceURL:    "https://mangadex.org/title/src-" + title,
		ProviderName: "mangadex",
	})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := s.UpsertComicChapters(sid, []models.ComicChapter{
		// comic_chapters.source_id is globally unique, so namespace it by the
		// series title — tests adding more than one series must not collide.
		{SourceID: "ch-1-" + title, Title: "Ch 1", ChapterNum: "1"},
	}); err != nil {
		t.Fatal(err)
	}
	chapters, err := s.GetComicChapters(sid)
	if err != nil || len(chapters) != 1 {
		t.Fatalf("expected 1 chapter, got %d (%v)", len(chapters), err)
	}
	return sid, chapters[0].ID
}

func TestSaveComicPageUsesBlobStore(t *testing.T) {
	s, fsBlob := newTestStoreWithBlob(t)
	_, chapterID := addComicSeriesForTest(t, s, "PageStorage")

	payload := []byte("fake-jpeg-bytes")
	if err := s.SaveComicPage(chapterID, 0, "https://up/img/0.jpg", payload, "image/jpeg"); err != nil {
		t.Fatal(err)
	}

	// Data should NOT be in the DB BLOB column (we wrote it to the blob store).
	data, _, err := s.GetComicPageData(chapterID, 999) // nonexistent page
	if err != nil {
		t.Fatal(err)
	}
	if data != nil {
		t.Error("expected nil for nonexistent page")
	}

	// But the metadata row exists.
	pages, err := s.GetComicChapterPages(chapterID)
	if err != nil {
		t.Fatal(err)
	}
	if len(pages) != 1 || pages[0].Index != 0 {
		t.Errorf("expected 1 page metadata row, got %+v", pages)
	}

	// And the blob exists in the filesystem store.
	names, err := fsBlob.List(context.Background(), blob.KindComicPage, chapterID)
	if err != nil {
		t.Fatal(err)
	}
	if len(names) != 1 || names[0] != PageBlobName(0) {
		t.Errorf("expected page-000000 in blob store, got %+v", names)
	}
}

func TestGetComicPageDataReadsFromBlobStore(t *testing.T) {
	s, _ := newTestStoreWithBlob(t)
	_, chapterID := addComicSeriesForTest(t, s, "PageRead")

	payload := []byte("roundtrip-payload")
	if err := s.SaveComicPage(chapterID, 5, "https://up/img/5.jpg", payload, "image/jpeg"); err != nil {
		t.Fatal(err)
	}

	got, ct, err := s.GetComicPageData(chapterID, 5)
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(got, payload) {
		t.Errorf("roundtrip mismatch: got %q want %q", got, payload)
	}
	if ct != "image/jpeg" {
		t.Errorf("content type = %q, want image/jpeg", ct)
	}
}

func TestGetComicPageReaderStreamsBlob(t *testing.T) {
	s, _ := newTestStoreWithBlob(t)
	_, chapterID := addComicSeriesForTest(t, s, "PageStream")

	payload := []byte("streamed")
	if err := s.SaveComicPage(chapterID, 2, "https://up/img/2.jpg", payload, "image/jpeg"); err != nil {
		t.Fatal(err)
	}

	ctx := context.Background()
	r, ct, err := s.GetComicPageReader(ctx, chapterID, 2)
	if err != nil {
		t.Fatal(err)
	}
	defer r.Close()
	if ct != "image/jpeg" {
		t.Errorf("content type = %q", ct)
	}
	buf := make([]byte, len(payload))
	if _, err := r.Read(buf); err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(buf, payload) {
		t.Errorf("stream mismatch: %q", buf)
	}
}

func TestComicPageBlobStoredReflectsCache(t *testing.T) {
	s, _ := newTestStoreWithBlob(t)
	_, chapterID := addComicSeriesForTest(t, s, "PageExists")

	ctx := context.Background()
	if s.ComicPageBlobStored(ctx, chapterID, 0) {
		t.Error("expected not stored before save")
	}
	if err := s.SaveComicPage(chapterID, 0, "u", []byte("x"), "image/jpeg"); err != nil {
		t.Fatal(err)
	}
	if !s.ComicPageBlobStored(ctx, chapterID, 0) {
		t.Error("expected stored after save")
	}
}

func TestDeleteComicChapterBlobsClearsBlobStore(t *testing.T) {
	s, fsBlob := newTestStoreWithBlob(t)
	_, chapterID := addComicSeriesForTest(t, s, "PageDelete")

	for i := 0; i < 3; i++ {
		if err := s.SaveComicPage(chapterID, i, "u", []byte{byte(i)}, "image/jpeg"); err != nil {
			t.Fatal(err)
		}
	}
	ctx := context.Background()
	names, _ := fsBlob.List(ctx, blob.KindComicPage, chapterID)
	if len(names) != 3 {
		t.Fatalf("expected 3 blobs pre-delete, got %d", len(names))
	}

	if err := s.DeleteComicChapterBlobs(ctx, chapterID); err != nil {
		t.Fatal(err)
	}
	names, _ = fsBlob.List(ctx, blob.KindComicPage, chapterID)
	if len(names) != 0 {
		t.Errorf("expected 0 blobs post-delete, got %d (%v)", len(names), names)
	}
}

func TestLegacyPathStoresInDBWhenNoBlob(t *testing.T) {
	// Construct a Store with NO blob store set. SaveComicPage must fall back
	// to the comic_pages.data BLOB column so existing installs keep working.
	db := openTestDB(t)
	s := &Store{db: db, blob: nil} // explicitly no blob store

	_, chapterID := addComicSeriesForTest(t, s, "Legacy")
	payload := []byte("legacy-bytes")
	if err := s.SaveComicPage(chapterID, 0, "u", payload, "image/jpeg"); err != nil {
		t.Fatal(err)
	}
	// Round-trip via the legacy column.
	got, _, err := s.GetComicPageData(chapterID, 0)
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(got, payload) {
		t.Errorf("legacy roundtrip mismatch: %q vs %q", got, payload)
	}
}

func TestUpsertComicChaptersBatchedIdempotent(t *testing.T) {
	s, _ := newTestStoreWithBlob(t)
	sid, err := s.AddComicSeries(models.ComicSeries{
		SourceID:     "src-batch",
		Title:        "Batch",
		SourceURL:    "https://mangadex.org/title/src-batch",
		ProviderName: "mangadex",
	})
	if err != nil {
		t.Fatal(err)
	}

	// 150 chapters crosses the 100-row chunking boundary.
	const n = 150
	chapters := make([]models.ComicChapter, n)
	for i := range chapters {
		chapters[i] = models.ComicChapter{
			SourceID:   fmt.Sprintf("ch-%03d", i),
			Title:      fmt.Sprintf("Ch %d", i),
			ChapterNum: strconv.Itoa(i),
			Pages:      10,
		}
	}

	inserted, err := s.UpsertComicChapters(sid, chapters)
	if err != nil {
		t.Fatal(err)
	}
	if inserted != n {
		t.Fatalf("first upsert inserted %d, want %d", inserted, n)
	}
	got, err := s.GetComicChapters(sid)
	if err != nil {
		t.Fatal(err)
	}
	if len(got) != n {
		t.Fatalf("after first upsert: %d chapters, want %d", len(got), n)
	}

	// User state must survive re-upsert.
	firstID := got[0].ID
	if err := s.MarkComicChapterRead(firstID); err != nil {
		t.Fatal(err)
	}

	// Second call: same chapters (with a changed title on one) + one new row.
	chapters[7].Title = "Ch 7 (renamed)"
	chapters = append(chapters, models.ComicChapter{SourceID: "ch-extra", Title: "Extra", ChapterNum: "999"})
	inserted, err = s.UpsertComicChapters(sid, chapters)
	if err != nil {
		t.Fatal(err)
	}
	if inserted != 1 {
		t.Fatalf("second upsert inserted %d, want 1", inserted)
	}
	got, err = s.GetComicChapters(sid)
	if err != nil {
		t.Fatal(err)
	}
	if len(got) != n+1 {
		t.Fatalf("after second upsert: %d chapters, want %d (no dupes)", len(got), n+1)
	}
	bySource := make(map[string]models.ComicChapter, len(got))
	for _, ch := range got {
		bySource[ch.SourceID] = ch
	}
	if bySource["ch-007"].Title != "Ch 7 (renamed)" {
		t.Errorf("existing chapter not updated: title %q", bySource["ch-007"].Title)
	}
	if !bySource["ch-000"].IsRead {
		t.Error("is_read state lost after re-upsert")
	}
}

func TestGetComicChapterCountsBatchMatchesPerSeries(t *testing.T) {
	s, _ := newTestStoreWithBlob(t)

	var ids []int64
	want := map[int64]ComicChapterCounts{}
	for _, series := range []string{"CountsA", "CountsB"} {
		sid, chapterID := addComicSeriesForTest(t, s, series) // 1 chapter each
		// CountsA gets 2 more chapters; CountsB gets none.
		if series == "CountsA" {
			if _, err := s.UpsertComicChapters(sid, []models.ComicChapter{
				{SourceID: "ch-2", Title: "Ch 2", ChapterNum: "2"},
				{SourceID: "ch-3", Title: "Ch 3", ChapterNum: "3"},
			}); err != nil {
				t.Fatal(err)
			}
			if err := s.MarkComicChapterRead(chapterID); err != nil {
				t.Fatal(err)
			}
			if err := s.MarkComicChapterDownloaded(chapterID); err != nil {
				t.Fatal(err)
			}
			want[sid] = ComicChapterCounts{Total: 3, Read: 1, Downloaded: 1}
		} else {
			want[sid] = ComicChapterCounts{Total: 1}
		}
		ids = append(ids, sid)
	}
	// A series id with no chapters at all: batch must simply omit it.
	ids = append(ids, 999999)

	batch, err := s.GetComicChapterCountsBatch(ids)
	if err != nil {
		t.Fatal(err)
	}
	if len(batch) != len(want) {
		t.Fatalf("batch returned %d series, want %d", len(batch), len(want))
	}
	for sid, w := range want {
		got := batch[sid]
		if got != w {
			t.Errorf("series %d batch counts = %+v, want %+v", sid, got, w)
		}
		// Cross-check against the per-series query the batch replaces.
		total, read, downloaded, err := s.GetComicChapterCounts(sid)
		if err != nil {
			t.Fatal(err)
		}
		if total != w.Total || read != w.Read || downloaded != w.Downloaded {
			t.Errorf("series %d per-series counts (%d,%d,%d) disagree with batch %+v",
				sid, total, read, downloaded, w)
		}
	}
	if _, ok := batch[999999]; ok {
		t.Error("chapter-less series should be absent from batch map")
	}
}

func TestSaveComicPageWithDimsRoundTrip(t *testing.T) {
	s, _ := newTestStoreWithBlob(t)
	_, chapterID := addComicSeriesForTest(t, s, "DimsRoundTrip")

	if err := s.SaveComicPageWithDims(chapterID, 0, "https://up/img/0.jpg", []byte("x"), "image/webp", 800, 1200); err != nil {
		t.Fatal(err)
	}
	pages, err := s.GetComicChapterPages(chapterID)
	if err != nil {
		t.Fatal(err)
	}
	if len(pages) != 1 {
		t.Fatalf("expected 1 page, got %d", len(pages))
	}
	p := pages[0]
	if p.Width != 800 || p.Height != 1200 {
		t.Errorf("dims roundtrip: got %dx%d, want 800x1200", p.Width, p.Height)
	}
	if p.ContentType != "image/webp" {
		t.Errorf("content type = %q, want image/webp", p.ContentType)
	}
}

func TestSaveComicPageDecodesDimsFromBytes(t *testing.T) {
	s, _ := newTestStoreWithBlob(t)
	_, chapterID := addComicSeriesForTest(t, s, "DimsDecode")

	// Legacy signature: dims must be sniffed from the encoded image.
	if err := s.SaveComicPage(chapterID, 0, "u", testPNGBytes(t, 3, 2), "image/png"); err != nil {
		t.Fatal(err)
	}
	pages, err := s.GetComicChapterPages(chapterID)
	if err != nil {
		t.Fatal(err)
	}
	if len(pages) != 1 || pages[0].Width != 3 || pages[0].Height != 2 {
		t.Fatalf("expected decoded dims 3x2, got %+v", pages)
	}
}

func TestSaveComicPageWithDimsZeroDoesNotClobber(t *testing.T) {
	s, _ := newTestStoreWithBlob(t)
	_, chapterID := addComicSeriesForTest(t, s, "DimsClobber")

	if err := s.SaveComicPageWithDims(chapterID, 0, "u", nil, "", 640, 960); err != nil {
		t.Fatal(err)
	}
	// Metadata-only re-save (page enumeration) must not zero known dims.
	if err := s.SaveComicPageWithDims(chapterID, 0, "u2", nil, "", 0, 0); err != nil {
		t.Fatal(err)
	}
	_, w, h := s.GetComicPageMeta(chapterID, 0)
	if w != 640 || h != 960 {
		t.Errorf("dims clobbered by zero-dim save: got %dx%d, want 640x960", w, h)
	}
}

func TestBackfillComicPageDims(t *testing.T) {
	s, _ := newTestStoreWithBlob(t)
	_, chapterID := addComicSeriesForTest(t, s, "DimsBackfill")

	// Page saved before dims existed: 0x0.
	if err := s.SaveComicPageWithDims(chapterID, 0, "u", []byte("x"), "image/jpeg", 0, 0); err != nil {
		t.Fatal(err)
	}
	if err := s.BackfillComicPageDims(chapterID, 0, 3, 2); err != nil {
		t.Fatal(err)
	}
	_, w, h := s.GetComicPageMeta(chapterID, 0)
	if w != 3 || h != 2 {
		t.Fatalf("backfill: got %dx%d, want 3x2", w, h)
	}

	// A later backfill must not overwrite recorded dims, and zero dims are a
	// no-op.
	if err := s.BackfillComicPageDims(chapterID, 0, 9, 9); err != nil {
		t.Fatal(err)
	}
	if err := s.BackfillComicPageDims(chapterID, 0, 0, 0); err != nil {
		t.Fatal(err)
	}
	_, w, h = s.GetComicPageMeta(chapterID, 0)
	if w != 3 || h != 2 {
		t.Errorf("backfill overwrote dims: got %dx%d, want 3x2", w, h)
	}
}
