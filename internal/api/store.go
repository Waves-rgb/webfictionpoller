// Package api implements the versioned JSON API consumed by mobile clients
// (iOS app) and any non-browser integrations. It lives under /api/v1/* and
// authenticates via per-device bearer tokens (bcrypt-hashed at rest).
//
// Browser sessions (scs cookie) are also accepted so the web UI can call the
// same endpoints during the transition; eventually the legacy /api/* routes
// will be removed in favour of this package.
package api

import (
	"context"
	"crypto/rand"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"strings"
	"sync"
	"time"

	"golang.org/x/crypto/bcrypt"

	"github.com/linuxnoodle/webfictionpoller/internal/db"
	"github.com/linuxnoodle/webfictionpoller/internal/logging"
)

// TokenPrefix is the literal prefix every emitted bearer token carries.
// Clients store and send the full string; the store only persists the hash.
const TokenPrefix = "wfp_"

// TokenLifetime is the default validity window for newly issued tokens.
// Revocation is explicit (revoked_at); expiry is a backstop.
const TokenLifetime = 10 * 365 * 24 * time.Hour // ~10 years

// APIToken is the persisted record. Token itself is never stored — only the
// bcrypt hash. The plaintext is returned to the caller exactly once at issue.
type APIToken struct {
	ID         int64      `json:"id"`
	UserID     int64      `json:"user_id"`
	Label      string     `json:"label"`
	DeviceID   string     `json:"device_id,omitempty"`
	TokenHash  string     `json:"-"` // never serialized
	CreatedAt  time.Time  `json:"created_at"`
	LastUsedAt *time.Time `json:"last_used_at,omitempty"`
	ExpiresAt  *time.Time `json:"expires_at,omitempty"`
	RevokedAt  *time.Time `json:"revoked_at,omitempty"`
}

// TokenStore manages api_tokens rows. It is a thin layer over *db.DB so it
// composes cleanly with the eventual Store refactor (Phase 2 remainder).
type TokenStore struct {
	db *db.DB

	// verification cache: sha256(plaintext) → recently-verified token.
	// bcrypt at rest stays the source of truth; the cache only skips the
	// ~50ms re-hash for tokens already proven this TTL window. Entries are
	// evicted on revoke and expire with the token.
	mu    sync.Mutex
	cache map[string]*cachedToken
}

// tokenCacheTTL bounds how long a verified plaintext may skip bcrypt.
const tokenCacheTTL = 5 * time.Minute

// markUsedInterval throttles last_used_at writes (previously one UPDATE per
// authenticated request).
const markUsedInterval = time.Minute

type cachedToken struct {
	tok          APIToken
	verifiedAt   time.Time
	lastMarkUsed time.Time
}

func NewTokenStore(database *db.DB) *TokenStore {
	return &TokenStore{db: database, cache: make(map[string]*cachedToken)}
}

func tokenCacheKey(plaintext string) string {
	sum := sha256.Sum256([]byte(plaintext))
	return hex.EncodeToString(sum[:])
}

// IssueToken creates a new token for userID with the given label, persists
// the bcrypt hash, and returns the plaintext token exactly once. Callers
// must display and discard — there is no way to recover the plaintext later.
func (s *TokenStore) IssueToken(ctx context.Context, userID int64, label, deviceID string) (string, *APIToken, error) {
	plaintext, err := generateToken()
	if err != nil {
		return "", nil, fmt.Errorf("api: generating token: %w", err)
	}
	hash, err := bcrypt.GenerateFromPassword([]byte(plaintext), bcrypt.DefaultCost)
	if err != nil {
		return "", nil, fmt.Errorf("api: hashing token: %w", err)
	}
	expires := time.Now().Add(TokenLifetime)
	var id int64
	if s.db.IsPostgres() {
		// pgx/stdlib does not implement LastInsertId(); use RETURNING id.
		if err := s.db.QueryRowContext(ctx, `
			INSERT INTO api_tokens (user_id, token_hash, label, device_id, expires_at)
			VALUES ($1, $2, $3, $4, $5)
			RETURNING id
		`, userID, string(hash), label, deviceID, expires).Scan(&id); err != nil {
			return "", nil, fmt.Errorf("api: inserting token: %w", err)
		}
	} else {
		res, err := s.db.ExecContext(ctx, `
			INSERT INTO api_tokens (user_id, token_hash, label, device_id, expires_at)
			VALUES (?, ?, ?, ?, ?)
		`, userID, string(hash), label, deviceID, expires)
		if err != nil {
			return "", nil, fmt.Errorf("api: inserting token: %w", err)
		}
		id, _ = res.LastInsertId()
	}
	tok := &APIToken{
		ID:        id,
		UserID:    userID,
		Label:     label,
		DeviceID:  deviceID,
		CreatedAt: time.Now(),
		ExpiresAt: &expires,
	}
	return plaintext, tok, nil
}

// LookupToken finds the non-revoked, non-expired token whose hash matches
// plaintext. The plaintext is compared in constant time at the bcrypt layer;
// on a hit, last_used_at is updated and the record is returned. Tokens
// verified within tokenCacheTTL skip the bcrypt round via an in-memory
// sha256-keyed cache (revocations evict immediately).
//
// Returns (nil, nil) when the token does not exist or has been revoked —
// callers must not distinguish those cases from the client side.
func (s *TokenStore) LookupToken(ctx context.Context, plaintext string) (*APIToken, error) {
	if !strings.HasPrefix(plaintext, TokenPrefix) {
		return nil, nil
	}
	now := time.Now()
	key := tokenCacheKey(plaintext)

	s.mu.Lock()
	if e, ok := s.cache[key]; ok {
		if now.Sub(e.verifiedAt) > tokenCacheTTL {
			delete(s.cache, key)
		} else if e.tok.ExpiresAt != nil && now.After(*e.tok.ExpiresAt) {
			delete(s.cache, key)
		} else {
			tok := e.tok
			if now.Sub(e.lastMarkUsed) > markUsedInterval {
				e.lastMarkUsed = now
				s.mu.Unlock()
				s.markUsed(ctx, tok.ID)
			} else {
				s.mu.Unlock()
			}
			return &tok, nil
		}
	}
	s.mu.Unlock()

	rows, err := s.db.QueryContext(ctx, `
		SELECT id, user_id, token_hash, label, device_id, created_at, last_used_at, expires_at, revoked_at
		FROM api_tokens
		WHERE revoked_at IS NULL
	`)
	if err != nil {
		return nil, fmt.Errorf("api: querying tokens: %w", err)
	}
	// Materialize all candidate rows so we can release the connection BEFORE
	// running bcrypt (slow) and BEFORE issuing the markUsed UPDATE. With
	// SetMaxOpenConns(1) holding the connection across these would deadlock.
	type candidate struct {
		t   APIToken
		raw []byte
	}
	var candidates []candidate
	for rows.Next() {
		var t APIToken
		var raw []byte
		if err := rows.Scan(&t.ID, &t.UserID, &raw, &t.Label, &t.DeviceID, &t.CreatedAt, &t.LastUsedAt, &t.ExpiresAt, &t.RevokedAt); err != nil {
			rows.Close()
			return nil, err
		}
		t.TokenHash = string(raw)
		candidates = append(candidates, candidate{t: t, raw: raw})
	}
	rows.Close()

	for _, c := range candidates {
		// Check expiry before doing expensive bcrypt compare.
		if c.t.ExpiresAt != nil && time.Now().After(*c.t.ExpiresAt) {
			continue
		}
		if bcrypt.CompareHashAndPassword(c.raw, []byte(plaintext)) == nil {
			s.mu.Lock()
			s.cache[key] = &cachedToken{tok: c.t, verifiedAt: now, lastMarkUsed: now}
			s.mu.Unlock()
			s.markUsed(ctx, c.t.ID)
			return &c.t, nil
		}
	}
	return nil, nil
}

func (s *TokenStore) markUsed(ctx context.Context, id int64) {
	if _, err := s.db.ExecContext(ctx, `UPDATE api_tokens SET last_used_at = ? WHERE id = ?`, time.Now(), id); err != nil {
		logging.Error("[api] update last_used_at for token %d: %v", id, err)
	}
}

// ListTokensForUser returns every token for a user, including revoked ones
// (so the UI can show history). The token hash is omitted from the JSON.
func (s *TokenStore) ListTokensForUser(ctx context.Context, userID int64) ([]APIToken, error) {
	rows, err := s.db.QueryContext(ctx, `
		SELECT id, user_id, label, device_id, created_at, last_used_at, expires_at, revoked_at
		FROM api_tokens WHERE user_id = ? ORDER BY created_at DESC
	`, userID)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var out []APIToken
	for rows.Next() {
		var t APIToken
		if err := rows.Scan(&t.ID, &t.UserID, &t.Label, &t.DeviceID, &t.CreatedAt, &t.LastUsedAt, &t.ExpiresAt, &t.RevokedAt); err != nil {
			return nil, err
		}
		out = append(out, t)
	}
	return out, nil
}

// RevokeToken sets revoked_at on the token. Revocation is permanent — callers
// must issue a new token to re-authorize the device.
func (s *TokenStore) RevokeToken(ctx context.Context, tokenID, userID int64) error {
	res, err := s.db.ExecContext(ctx, `
		UPDATE api_tokens SET revoked_at = ? WHERE id = ? AND user_id = ? AND revoked_at IS NULL
	`, time.Now(), tokenID, userID)
	if err != nil {
		return err
	}
	n, _ := res.RowsAffected()
	if n == 0 {
		return ErrTokenNotFound
	}
	// Evict any cached verification for this token so revocation is
	// effective on the very next request, not after the TTL.
	s.mu.Lock()
	for k, e := range s.cache {
		if e.tok.ID == tokenID {
			delete(s.cache, k)
		}
	}
	s.mu.Unlock()
	return nil
}

// ErrTokenNotFound is returned when a revoke request targets a token that
// does not exist, belongs to another user, or is already revoked.
var ErrTokenNotFound = errors.New("api: token not found")

// generateToken returns a new random plaintext token with the TokenPrefix.
// 32 bytes of entropy (~256 bits) is more than sufficient for bearer auth.
func generateToken() (string, error) {
	b := make([]byte, 32)
	if _, err := rand.Read(b); err != nil {
		return "", err
	}
	return TokenPrefix + hex.EncodeToString(b), nil
}
