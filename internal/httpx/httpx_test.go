package httpx

import (
	"bytes"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"regexp"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/andybalholm/brotli"
	kgzip "github.com/klauspost/compress/gzip"
)

// bigBody is comfortably over the 1 KiB compression threshold.
var bigBody = strings.Repeat("the quick brown fox jumps over the lazy dog; ", 48)

func doCompress(t *testing.T, accept string, handler http.HandlerFunc) *httptest.ResponseRecorder {
	t.Helper()
	req := httptest.NewRequest(http.MethodGet, "/", nil)
	if accept != "" {
		req.Header.Set("Accept-Encoding", accept)
	}
	rr := httptest.NewRecorder()
	Compress(handler).ServeHTTP(rr, req)
	return rr
}

func hasVaryAcceptEncoding(h http.Header) bool {
	for _, v := range h.Values("Vary") {
		for _, field := range strings.Split(v, ",") {
			if strings.EqualFold(strings.TrimSpace(field), "accept-encoding") {
				return true
			}
		}
	}
	return false
}

func TestCompressPrefersBrotli(t *testing.T) {
	rr := doCompress(t, "br, gzip", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		w.Header().Set("Content-Length", strconv.Itoa(len(bigBody)))
		io.WriteString(w, bigBody)
	})
	if got := rr.Header().Get("Content-Encoding"); got != "br" {
		t.Fatalf("Content-Encoding = %q, want %q", got, "br")
	}
	if got := rr.Header().Get("Content-Length"); got != "" {
		t.Fatalf("Content-Length = %q, want stripped when compressing", got)
	}
	if !hasVaryAcceptEncoding(rr.Header()) {
		t.Fatal("Vary: Accept-Encoding missing on compressed response")
	}
	decoded, err := io.ReadAll(brotli.NewReader(rr.Body))
	if err != nil {
		t.Fatalf("brotli decode: %v", err)
	}
	if string(decoded) != bigBody {
		t.Fatalf("round-trip mismatch: got %d bytes, want %d", len(decoded), len(bigBody))
	}
}

func TestCompressGzipWhenOnlyGzip(t *testing.T) {
	rr := doCompress(t, "gzip", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		io.WriteString(w, bigBody)
	})
	if got := rr.Header().Get("Content-Encoding"); got != "gzip" {
		t.Fatalf("Content-Encoding = %q, want %q", got, "gzip")
	}
	zr, err := kgzip.NewReader(rr.Body)
	if err != nil {
		t.Fatalf("gzip reader: %v", err)
	}
	decoded, err := io.ReadAll(zr)
	if err != nil {
		t.Fatalf("gzip decode: %v", err)
	}
	if string(decoded) != bigBody {
		t.Fatalf("round-trip mismatch: got %d bytes, want %d", len(decoded), len(bigBody))
	}
}

func TestCompressIdentityWhenNothingAccepted(t *testing.T) {
	rr := doCompress(t, "", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "text/html")
		io.WriteString(w, bigBody)
	})
	if got := rr.Header().Get("Content-Encoding"); got != "" {
		t.Fatalf("Content-Encoding = %q, want identity", got)
	}
	if rr.Body.String() != bigBody {
		t.Fatal("identity body was modified")
	}
	if !hasVaryAcceptEncoding(rr.Header()) {
		t.Fatal("Vary: Accept-Encoding missing on identity response with compressible type")
	}
}

func TestCompressSmallBodyStaysIdentity(t *testing.T) {
	small := strings.Repeat("x", 512)
	rr := doCompress(t, "br, gzip", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "text/css")
		io.WriteString(w, small)
	})
	if got := rr.Header().Get("Content-Encoding"); got != "" {
		t.Fatalf("Content-Encoding = %q, want identity for %d-byte body", got, len(small))
	}
	if rr.Body.String() != small {
		t.Fatal("small body was modified")
	}
	if !hasVaryAcceptEncoding(rr.Header()) {
		t.Fatal("Vary: Accept-Encoding missing on small identity response")
	}
}

func TestCompressThresholdBoundary(t *testing.T) {
	cases := []struct {
		n       int
		wantEnc string
	}{
		{minCompressSize - 1, ""},
		{minCompressSize, "br"},
	}
	for _, tc := range cases {
		body := strings.Repeat("a", tc.n)
		rr := doCompress(t, "br, gzip", func(w http.ResponseWriter, r *http.Request) {
			w.Header().Set("Content-Type", "application/json")
			io.WriteString(w, body)
		})
		if got := rr.Header().Get("Content-Encoding"); got != tc.wantEnc {
			t.Fatalf("%d bytes: Content-Encoding = %q, want %q", tc.n, got, tc.wantEnc)
		}
		var decoded string
		if tc.wantEnc == "" {
			decoded = rr.Body.String()
		} else {
			decoded = string(mustReadAll(t, brotli.NewReader(rr.Body)))
		}
		if decoded != body {
			t.Fatalf("%d bytes: round-trip mismatch", tc.n)
		}
	}
}

func TestCompressSkipsBinaryContentType(t *testing.T) {
	rr := doCompress(t, "br, gzip", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "image/png")
		io.WriteString(w, bigBody)
	})
	if got := rr.Header().Get("Content-Encoding"); got != "" {
		t.Fatalf("Content-Encoding = %q, want identity for image/png", got)
	}
	if hasVaryAcceptEncoding(rr.Header()) {
		t.Fatal("Vary: Accept-Encoding must not be set for non-compressible types")
	}
	if rr.Body.String() != bigBody {
		t.Fatal("binary body was modified")
	}
}

func TestCompressSuffixContentTypes(t *testing.T) {
	for _, contentType := range []string{"application/vnd.api+json", "application/atom+xml"} {
		rr := doCompress(t, "br", func(w http.ResponseWriter, r *http.Request) {
			w.Header().Set("Content-Type", contentType)
			io.WriteString(w, bigBody)
		})
		if got := rr.Header().Get("Content-Encoding"); got != "br" {
			t.Fatalf("%s: Content-Encoding = %q, want br", contentType, got)
		}
	}
}

func TestCompressRefusesQZero(t *testing.T) {
	rr := doCompress(t, "br;q=0, *;q=0", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "text/html")
		io.WriteString(w, bigBody)
	})
	if got := rr.Header().Get("Content-Encoding"); got != "" {
		t.Fatalf("Content-Encoding = %q, want identity when everything is refused with q=0", got)
	}
	if !hasVaryAcceptEncoding(rr.Header()) {
		t.Fatal("Vary: Accept-Encoding missing on refused negotiation")
	}

	rr = doCompress(t, "br;q=0, gzip;q=0.8", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "text/html")
		io.WriteString(w, bigBody)
	})
	if got := rr.Header().Get("Content-Encoding"); got != "gzip" {
		t.Fatalf("Content-Encoding = %q, want gzip when br is refused with q=0", got)
	}
}

func TestCompressFlushBeforeThresholdFallsBackToIdentity(t *testing.T) {
	rr := doCompress(t, "br, gzip", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		io.WriteString(w, bigBody[:100])
		w.(http.Flusher).Flush()
		io.WriteString(w, bigBody[100:400])
	})
	if got := rr.Header().Get("Content-Encoding"); got != "" {
		t.Fatalf("Content-Encoding = %q, want identity after early flush", got)
	}
	if rr.Body.String() != bigBody[:400] {
		t.Fatalf("body = %d bytes, want the full %d identity bytes", rr.Body.Len(), 400)
	}
	if !hasVaryAcceptEncoding(rr.Header()) {
		t.Fatal("Vary: Accept-Encoding missing on flushed identity response")
	}
}

func TestCompressSkipsAlreadyEncodedResponse(t *testing.T) {
	rr := doCompress(t, "br, gzip", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "text/html")
		w.Header().Set("Content-Encoding", "br")
		io.WriteString(w, bigBody)
	})
	if got := rr.Header().Get("Content-Encoding"); got != "br" {
		t.Fatalf("Content-Encoding = %q, want handler's own br left untouched", got)
	}
	if rr.Body.String() != bigBody {
		t.Fatal("pre-encoded body must pass through unmodified")
	}
}

func TestCompressSkipsBodilessStatuses(t *testing.T) {
	for _, status := range []int{http.StatusNoContent, http.StatusNotModified} {
		rr := doCompress(t, "br, gzip", func(w http.ResponseWriter, r *http.Request) {
			w.Header().Set("Content-Type", "application/json")
			w.WriteHeader(status)
		})
		if rr.Code != status {
			t.Fatalf("status %d: got code %d", status, rr.Code)
		}
		if got := rr.Header().Get("Content-Encoding"); got != "" {
			t.Fatalf("status %d: Content-Encoding = %q, want identity", status, got)
		}
	}
}

func TestServerTiming(t *testing.T) {
	handler := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		time.Sleep(5 * time.Millisecond)
		w.WriteHeader(http.StatusOK)
	})
	rr := httptest.NewRecorder()
	ServerTiming(handler).ServeHTTP(rr, httptest.NewRequest(http.MethodGet, "/", nil))
	value := rr.Header().Get("Server-Timing")
	if value == "" {
		t.Fatal("Server-Timing header missing")
	}
	if !regexp.MustCompile(`^app;dur=[0-9]+\.[0-9]$`).MatchString(value) {
		t.Fatalf("Server-Timing = %q, want app;dur=X.Y format", value)
	}
	dur, err := strconv.ParseFloat(strings.TrimPrefix(value, "app;dur="), 64)
	if err != nil {
		t.Fatalf("parse duration %q: %v", value, err)
	}
	if dur <= 0 {
		t.Fatalf("Server-Timing dur = %v, want > 0", dur)
	}
}

func TestServerTimingNoDuplicateAndNoWrite(t *testing.T) {
	// Handler writes twice; the header must appear exactly once.
	handler := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		io.WriteString(w, "hello ")
		io.WriteString(w, "world")
	})
	rr := httptest.NewRecorder()
	ServerTiming(handler).ServeHTTP(rr, httptest.NewRequest(http.MethodGet, "/", nil))
	if got := rr.Header().Values("Server-Timing"); len(got) != 1 {
		t.Fatalf("Server-Timing values = %v, want exactly one entry", got)
	}

	// Handler that never writes: the deferred stamp still fires.
	rr2 := httptest.NewRecorder()
	ServerTiming(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "text/plain")
	})).ServeHTTP(rr2, httptest.NewRequest(http.MethodGet, "/", nil))
	if rr2.Header().Get("Server-Timing") == "" {
		t.Fatal("Server-Timing missing when handler never writes")
	}
}

func TestWriteJSONCached(t *testing.T) {
	payload := map[string]any{"ok": true, "count": 42}
	body, err := json.Marshal(payload)
	if err != nil {
		t.Fatal(err)
	}
	sum := sha256.Sum256(body)
	wantETag := fmt.Sprintf(`W/"%x"`, sum[:8])

	// Fresh request: 200 with etag, cache policy, and exact body.
	rr := httptest.NewRecorder()
	WriteJSONCached(rr, httptest.NewRequest(http.MethodGet, "/api/x", nil), http.StatusOK, payload)
	if rr.Code != http.StatusOK {
		t.Fatalf("code = %d, want 200", rr.Code)
	}
	if got := rr.Header().Get("Etag"); got != wantETag {
		t.Fatalf("Etag = %q, want %q", got, wantETag)
	}
	if got := rr.Header().Get("Content-Type"); got != "application/json" {
		t.Fatalf("Content-Type = %q", got)
	}
	if got := rr.Header().Get("Cache-Control"); got != CachePrivate {
		t.Fatalf("Cache-Control = %q, want %q", got, CachePrivate)
	}
	if !bytes.Equal(rr.Body.Bytes(), body) {
		t.Fatalf("body = %q, want %q", rr.Body.String(), body)
	}

	// Matching If-None-Match: 304, empty body, headers retained.
	ifNone := []string{
		wantETag,
		fmt.Sprintf(`"deadbeef", %s`, wantETag), // list containing the etag
		`*`,
		strings.TrimPrefix(wantETag, "W/"), // weak-insensitive: strong form matches
	}
	for _, inm := range ifNone {
		req := httptest.NewRequest(http.MethodGet, "/api/x", nil)
		req.Header.Set("If-None-Match", inm)
		rr := httptest.NewRecorder()
		WriteJSONCached(rr, req, http.StatusOK, payload)
		if rr.Code != http.StatusNotModified {
			t.Fatalf("If-None-Match %q: code = %d, want 304", inm, rr.Code)
		}
		if rr.Body.Len() != 0 {
			t.Fatalf("If-None-Match %q: 304 body = %q, want empty", inm, rr.Body.String())
		}
		if got := rr.Header().Get("Etag"); got != wantETag {
			t.Fatalf("If-None-Match %q: Etag = %q, want %q", inm, got, wantETag)
		}
		if got := rr.Header().Get("Cache-Control"); got != CachePrivate {
			t.Fatalf("If-None-Match %q: Cache-Control = %q", inm, got)
		}
	}

	// Non-matching etag: full response.
	req := httptest.NewRequest(http.MethodGet, "/api/x", nil)
	req.Header.Set("If-None-Match", `"nope"`)
	rr = httptest.NewRecorder()
	WriteJSONCached(rr, req, http.StatusOK, payload)
	if rr.Code != http.StatusOK || rr.Body.String() != string(body) {
		t.Fatalf("mismatched etag: code = %d, body matched = %v", rr.Code, rr.Body.String() == string(body))
	}

	// 201 is honoured; other statuses fall back to 200.
	rr = httptest.NewRecorder()
	WriteJSONCached(rr, httptest.NewRequest(http.MethodPost, "/api/x", nil), http.StatusCreated, payload)
	if rr.Code != http.StatusCreated {
		t.Fatalf("code = %d, want 201", rr.Code)
	}
	rr = httptest.NewRecorder()
	WriteJSONCached(rr, httptest.NewRequest(http.MethodPost, "/api/x", nil), http.StatusAccepted, payload)
	if rr.Code != http.StatusOK {
		t.Fatalf("code = %d, want unsupported status clamped to 200", rr.Code)
	}
}

func TestCacheControlConstantsAndSetter(t *testing.T) {
	if CacheImmutable != "public, max-age=31536000, immutable" {
		t.Errorf("CacheImmutable = %q", CacheImmutable)
	}
	if CacheHTML != "no-cache, must-revalidate" {
		t.Errorf("CacheHTML = %q", CacheHTML)
	}
	if CachePrivate != "private, no-cache" {
		t.Errorf("CachePrivate = %q", CachePrivate)
	}
	rr := httptest.NewRecorder()
	SetCacheControl(rr, CacheHTML)
	if got := rr.Header().Get("Cache-Control"); got != CacheHTML {
		t.Fatalf("Cache-Control = %q, want %q", got, CacheHTML)
	}
}

func TestNewOutboundClientSharesTransport(t *testing.T) {
	c1 := NewOutboundClient(5 * time.Second)
	c2 := NewOutboundClient(30 * time.Second)
	if c1.Transport == nil || c1.Transport != c2.Transport {
		t.Fatal("clients must share a single package-level transport")
	}
	if c1.Timeout != 5*time.Second || c2.Timeout != 30*time.Second {
		t.Fatalf("timeouts = %v / %v, want per-caller values", c1.Timeout, c2.Timeout)
	}
	tr, ok := c1.Transport.(*http.Transport)
	if !ok {
		t.Fatalf("transport type = %T, want *http.Transport", c1.Transport)
	}
	if tr.MaxIdleConns != 100 {
		t.Errorf("MaxIdleConns = %d, want 100", tr.MaxIdleConns)
	}
	if tr.MaxIdleConnsPerHost != 8 {
		t.Errorf("MaxIdleConnsPerHost = %d, want 8", tr.MaxIdleConnsPerHost)
	}
	if tr.IdleConnTimeout != 90*time.Second {
		t.Errorf("IdleConnTimeout = %v, want 90s", tr.IdleConnTimeout)
	}
	if tr.TLSHandshakeTimeout != 10*time.Second {
		t.Errorf("TLSHandshakeTimeout = %v, want 10s", tr.TLSHandshakeTimeout)
	}
	if tr.ExpectContinueTimeout != 1*time.Second {
		t.Errorf("ExpectContinueTimeout = %v, want 1s", tr.ExpectContinueTimeout)
	}
	if !tr.ForceAttemptHTTP2 {
		t.Error("ForceAttemptHTTP2 = false, want true")
	}
	if tr.Proxy == nil {
		t.Error("Proxy = nil, want ProxyFromEnvironment")
	}
}

func mustReadAll(t *testing.T, r io.Reader) []byte {
	t.Helper()
	b, err := io.ReadAll(r)
	if err != nil {
		t.Fatalf("read all: %v", err)
	}
	return b
}
