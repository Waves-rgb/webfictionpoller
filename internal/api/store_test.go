package api

import (
	"context"
	"path/filepath"
	"testing"
	"time"

	"github.com/linuxnoodle/webfictionpoller/internal/auth"
	"github.com/linuxnoodle/webfictionpoller/internal/database"
)

func newTestTokenStore(t *testing.T) *TokenStore {
	t.Helper()
	d, err := database.Open(filepath.Join(t.TempDir(), "test.db"))
	if err != nil {
		t.Fatalf("open db: %v", err)
	}
	t.Cleanup(func() { d.Close() })
	if err := auth.CreateUser(d, "tokencache", "testpassword1"); err != nil {
		t.Fatalf("create user: %v", err)
	}
	return NewTokenStore(d)
}

func TestTokenLookupCache(t *testing.T) {
	s := newTestTokenStore(t)
	ctx := context.Background()

	plaintext, tok, err := s.IssueToken(ctx, 1, "cache-test", "dev")
	if err != nil {
		t.Fatalf("issue: %v", err)
	}

	// First lookup: bcrypt path, caches the verification.
	got, err := s.LookupToken(ctx, plaintext)
	if err != nil || got == nil || got.ID != tok.ID {
		t.Fatalf("first lookup: got=%v err=%v", got, err)
	}
	s.mu.Lock()
	cached := len(s.cache)
	s.mu.Unlock()
	if cached != 1 {
		t.Fatalf("expected 1 cache entry after first lookup, got %d", cached)
	}

	// Second lookup: served from cache (same identity).
	got2, err := s.LookupToken(ctx, plaintext)
	if err != nil || got2 == nil || got2.ID != tok.ID || got2.UserID != 1 {
		t.Fatalf("cached lookup: got=%v err=%v", got2, err)
	}

	// Wrong token must not hit the cache or the DB rows.
	if bad, _ := s.LookupToken(ctx, TokenPrefix+"deadbeef"); bad != nil {
		t.Fatalf("unknown token returned %v", bad)
	}
}

func TestTokenCacheRevocationEvictsImmediately(t *testing.T) {
	s := newTestTokenStore(t)
	ctx := context.Background()

	plaintext, tok, _ := s.IssueToken(ctx, 1, "revoke-test", "")
	if _, err := s.LookupToken(ctx, plaintext); err != nil {
		t.Fatalf("lookup: %v", err)
	}
	if err := s.RevokeToken(ctx, tok.ID, 1); err != nil {
		t.Fatalf("revoke: %v", err)
	}
	s.mu.Lock()
	cached := len(s.cache)
	s.mu.Unlock()
	if cached != 0 {
		t.Fatalf("revoked token still cached: %d entries", cached)
	}
	if got, _ := s.LookupToken(ctx, plaintext); got != nil {
		t.Fatalf("revoked token still authenticates: %v", got)
	}
}

func TestTokenCacheExpiry(t *testing.T) {
	s := newTestTokenStore(t)
	ctx := context.Background()

	plaintext, tok, _ := s.IssueToken(ctx, 1, "expiry-test", "")
	// Force a cache entry whose TTL has lapsed; lookup must fall through to
	// the bcrypt path against the still-valid DB row and re-cache it.
	s.mu.Lock()
	key := tokenCacheKey(plaintext)
	s.cache[key] = &cachedToken{tok: *tok, verifiedAt: time.Now().Add(-2 * tokenCacheTTL), lastMarkUsed: time.Now()}
	s.mu.Unlock()
	got, err := s.LookupToken(ctx, plaintext)
	if err != nil || got == nil || got.ID != tok.ID {
		t.Fatalf("post-TTL lookup should re-verify via bcrypt: got=%v err=%v", got, err)
	}
}
