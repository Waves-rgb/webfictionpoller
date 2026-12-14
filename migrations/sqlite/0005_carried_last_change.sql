-- Sources carried in by an earlier `import` kept no `last_change_at`. The
-- scheduler measures how dormant a source is from that time, falling back to
-- when the source was created — so a whole carried library was polled as if
-- it had been quiet for months (every four hours), serials that updated
-- yesterday included. The arrival of a source's newest chapter is the last
-- change this library knows of.
--
-- The next poll of each source this fixes was placed by that wrong dormancy,
-- so it is handed back to the scheduler (`0`: never scheduled), which spreads
-- such first polls across one interval. A source that is failing keeps the
-- wait its failures earned. A source that already has a change time, or has
-- no chapters, is left alone.
UPDATE sources
SET last_change_at = (
    SELECT max(c.first_seen_at) FROM chapters c WHERE c.source_id = sources.id
),
    next_poll_at = CASE WHEN consecutive_failures > 0 THEN next_poll_at ELSE 0 END
WHERE last_change_at IS NULL
  AND EXISTS (SELECT 1 FROM chapters c WHERE c.source_id = sources.id);
