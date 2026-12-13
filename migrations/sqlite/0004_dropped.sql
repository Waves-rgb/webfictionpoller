-- A work dropped from the shelves. Everything it has is kept — its reading
-- status, the place in it, what was downloaded — and what changes is that
-- it is no longer polled for updates nor shown on any shelf or in the
-- Inbox, until it is restored. `NULL`: not dropped.
ALTER TABLE library ADD COLUMN dropped_at BIGINT;

CREATE INDEX idx_library_dropped ON library(dropped_at);
