// Package httpx bundles the HTTP performance primitives transplanted from
// the atsu.moe frontend stack: content-negotiated response compression, a
// Server-Timing middleware, the cache-control policy matrix, weak-ETag
// conditional JSON responses, and a shared tuned outbound client.
package httpx

import (
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"net/http"
	"strings"
)

// Cache-Control policies from the atsu.moe matrix.
const (
	// CacheImmutable is for fingerprinted assets whose URL changes whenever
	// the content does, so a year of caching without revalidation is safe.
	CacheImmutable = "public, max-age=31536000, immutable"
	// CacheHTML lets browsers cache documents but forces revalidation so
	// deploys are picked up on the next navigation.
	CacheHTML = "no-cache, must-revalidate"
	// CachePrivate is for dynamic authenticated API payloads that must
	// never be stored by a shared cache.
	CachePrivate = "private, no-cache"
)

// SetCacheControl sets the Cache-Control policy header on a response.
func SetCacheControl(w http.ResponseWriter, value string) {
	w.Header().Set("Cache-Control", value)
}

// WriteJSONCached marshals v, writes it as application/json with a weak ETag
// derived from the exact body bytes, and answers a matching If-None-Match
// request with 304 and no body. status is the success status; only 200 and
// 201 are honoured (anything else falls back to 200).
func WriteJSONCached(w http.ResponseWriter, r *http.Request, status int, v any) {
	body, err := json.Marshal(v)
	if err != nil {
		http.Error(w, "json marshal failed: "+err.Error(), http.StatusInternalServerError)
		return
	}
	etag := weakETag(body)
	h := w.Header()
	h.Set("Content-Type", "application/json")
	h.Set("Etag", etag)
	h.Set("Cache-Control", CachePrivate)
	if etagMatches(r.Header.Get("If-None-Match"), etag) {
		w.WriteHeader(http.StatusNotModified)
		return
	}
	if status != http.StatusOK && status != http.StatusCreated {
		status = http.StatusOK
	}
	w.WriteHeader(status)
	w.Write(body)
}

// weakETag returns a weak validator W/"..." holding the first 16 hex digits
// of the SHA-256 of body.
func weakETag(body []byte) string {
	sum := sha256.Sum256(body)
	return fmt.Sprintf(`W/"%x"`, sum[:8])
}

// etagMatches reports whether an If-None-Match header value matches etag.
// The comparison ignores weak markers, honours comma-separated lists, and
// treats "*" as a universal match.
func etagMatches(ifNoneMatch, etag string) bool {
	ifNoneMatch = strings.TrimSpace(ifNoneMatch)
	if ifNoneMatch == "" {
		return false
	}
	target := strings.TrimPrefix(etag, "W/")
	for _, entry := range strings.Split(ifNoneMatch, ",") {
		entry = strings.TrimPrefix(strings.TrimSpace(entry), "W/")
		if entry == "*" || entry == target {
			return true
		}
	}
	return false
}
