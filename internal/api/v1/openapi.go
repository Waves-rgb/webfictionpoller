package v1

// openAPIYAMLJSON is a minimal hand-written OpenAPI 3.0 spec for the v1 API,
// served as JSON at /api/v1/openapi.json. Kept inline so the binary stays
// single-file; regenerated from comments when the surface changes materially.
const openAPIYAMLJSON = `{
  "openapi": "3.0.3",
  "info": {
    "title": "webfiction_poller API",
    "version": "1.0.0",
    "description": "Mobile-ready JSON API. Authenticate with a bearer token (POST /api/v1/auth/login with username+password, then send the returned token as Authorization: Bearer <token>)."
  },
  "servers": [{"url": "/api/v1"}],
  "components": {
    "securitySchemes": {
      "bearerAuth": {"type": "http", "scheme": "bearer"}
    }
  },
  "security": [{"bearerAuth": []}],
  "paths": {
    "/auth/login": {
      "post": {
        "summary": "Exchange username/password for a bearer token",
        "security": [],
        "requestBody": {"required": true, "content": {"application/json": {"schema": {"type": "object", "properties": {"username": {"type": "string"}, "password": {"type": "string"}, "label": {"type": "string"}, "device_id": {"type": "string"}}}}}},
        "responses": {"200": {"description": "Token issued", "content": {"application/json": {"schema": {"type": "object", "properties": {"token": {"type": "string"}, "expires_at": {"type": "string", "format": "date-time"}, "user_id": {"type": "integer"}, "username": {"type": "string"}}}}}}}
      }
    },
    "/auth/me": {"get": {"summary": "Current authenticated user"}},
    "/tokens": {
      "get": {"summary": "List bearer tokens for the current user"},
      "post": {"summary": "Issue a new bearer token"}
    },
    "/tokens/{id}": {"delete": {"summary": "Revoke a token", "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "integer"}}]}},
    "/library": {"get": {"summary": "List tracked series", "parameters": [{"name": "kind", "in": "query", "schema": {"type": "string", "enum": ["text", "comic"]}}]}},
    "/library/{id}": {"get": {"summary": "Series detail with chapters", "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "integer"}}, {"name": "kind", "in": "query", "schema": {"type": "string", "enum": ["text", "comic"]}}]}},
    "/library/{id}/page": {
      "get": {
        "summary": "Fat series-page aggregate: series header with chapter_count/unread_count (+ last_read_chapter_id, next_chapter_id, sources for text), plus the FULL chapter list in one round trip",
        "parameters": [
          {"name": "id", "in": "path", "required": true, "schema": {"type": "integer"}},
          {"name": "kind", "in": "query", "schema": {"type": "string", "enum": ["text", "comic"], "default": "text"}}
        ],
        "responses": {"200": {"description": "Aggregate page", "content": {"application/json": {"schema": {"type": "object", "properties": {"kind": {"type": "string"}, "series": {"type": "object"}, "chapters": {"type": "array", "items": {"type": "object", "properties": {"id": {"type": "integer"}, "title": {"type": "string"}, "published_at": {"type": "string", "format": "date-time"}, "is_read": {"type": "boolean"}, "has_content": {"type": "boolean"}, "word_count": {"type": "integer"}, "premium": {"type": "boolean"}, "url": {"type": "string"}, "word_count_label": {"type": "string"}, "published_label": {"type": "string"}}}}, "next_chapter_id": {"type": "integer"}, "sources": {"type": "array", "items": {"type": "object"}}}}}}}}
      }
    },
    "/chapters": {
      "get": {
        "summary": "Recent chapter feed (keyset cursor or legacy page)",
        "parameters": [
          {"name": "limit", "in": "query", "description": "Page size, clamped to 1..100 (default 50)", "schema": {"type": "integer", "minimum": 1, "maximum": 100, "default": 50}},
          {"name": "cursor", "in": "query", "description": "Opaque keyset cursor from a previous response's next_cursor; takes precedence over page", "schema": {"type": "string"}},
          {"name": "sort", "in": "query", "description": "newest (published_at DESC, default published ordering), oldest (published_at ASC); received/published are also accepted as legacy internal keys", "schema": {"type": "string", "enum": ["newest", "oldest", "published", "received"]}},
          {"name": "page", "in": "query", "description": "Legacy 1-indexed offset mode; ignored when cursor is present", "schema": {"type": "integer", "minimum": 1}},
          {"name": "unread", "in": "query", "schema": {"type": "boolean"}}
        ],
        "responses": {"200": {"description": "Feed page", "content": {"application/json": {"schema": {"type": "object", "properties": {"chapters": {"type": "array", "items": {"type": "object", "properties": {"id": {"type": "integer"}, "series_id": {"type": "integer"}, "title": {"type": "string"}, "url": {"type": "string"}, "published_at": {"type": "string", "format": "date-time"}, "is_read": {"type": "boolean"}, "series_title": {"type": "string"}, "provider": {"type": "string"}, "word_count_label": {"type": "string"}, "published_label": {"type": "string"}}}}, "next_cursor": {"type": "string"}, "has_more": {"type": "boolean"}}}}}}}
      }
    },
    "/chapters/{id}": {"get": {"summary": "Chapter metadata", "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "integer"}}]}},
    "/read/chapter/{id}": {
      "get": {
        "summary": "Comic reader manifest: chapter header, full page list with dimensions/aspect ratios and local image URLs, adjacent chapter ids, downloaded flag",
        "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "integer"}}],
        "responses": {"200": {"description": "Chapter manifest", "content": {"application/json": {"schema": {"type": "object", "properties": {"chapter": {"type": "object", "properties": {"id": {"type": "integer"}, "series_id": {"type": "integer"}, "title": {"type": "string"}, "chapter_num": {"type": "string"}, "volume_num": {"type": "string"}}}, "pages": {"type": "array", "items": {"type": "object", "properties": {"index": {"type": "integer"}, "url": {"type": "string"}, "width": {"type": "integer"}, "height": {"type": "integer"}, "aspect_ratio": {"type": "number"}, "content_type": {"type": "string"}}}}, "prev_chapter_id": {"type": "integer"}, "next_chapter_id": {"type": "integer"}, "downloaded": {"type": "boolean"}}}}}}, "404": {"description": "Unknown chapter"}}
      }
    },
    "/chapters/{id}/content": {"get": {"summary": "Cached chapter HTML", "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "integer"}}]}},
    "/chapters/{id}/read": {"post": {"summary": "Mark chapter read", "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "integer"}}]}},
    "/unread-count": {"get": {"summary": "Total unread chapters (single indexed COUNT)"}},
    "/meta": {
      "get": {
        "summary": "Build/runtime metadata: build_version, commit, started_at (RFC3339 process start), go_version. Public (no auth) so version-takeover polls can run from any page state",
        "security": [],
        "responses": {"200": {"description": "Server metadata", "content": {"application/json": {"schema": {"type": "object", "properties": {"build_version": {"type": "string"}, "commit": {"type": "string"}, "started_at": {"type": "string", "format": "date-time"}, "go_version": {"type": "string"}}}}}}}
      }
    },
    "/poll/status": {"get": {"summary": "Current poll-cycle progress"}},
    "/poll/now": {"post": {"summary": "Trigger an immediate poll of every active series"}},
    "/metrics/providers": {"get": {"summary": "Per-provider polling metrics (last-poll, errors, chapter yield)"}},
    "/downloads/comics/{chapterID}": {
      "post": {
        "summary": "Trigger a background download of every page in a comic chapter",
        "parameters": [{"name": "chapterID", "in": "path", "required": true, "schema": {"type": "integer"}}]
      }
    },
    "/downloads/comics/{chapterID}/status": {
      "get": {
        "summary": "Progress of a comic chapter download",
        "parameters": [{"name": "chapterID", "in": "path", "required": true, "schema": {"type": "integer"}}]
      }
    },
    "/downloads/comics/{chapterID}/cbz": {
      "get": {
        "summary": "Stream a CBZ bundle of cached page images for offline reading",
        "parameters": [{"name": "chapterID", "in": "path", "required": true, "schema": {"type": "integer"}}],
        "responses": {"200": {"description": "CBZ file", "content": {"application/vnd.comicbook+zip": {}}}}
      }
    },
    "/providers": {"get": {"summary": "List registered providers (catalog metadata)"}}
  }
}`
