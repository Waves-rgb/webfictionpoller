-- Per-scope data versions, the stuff `ETag`s are made of.
--
-- Triggers keep them current: any write to a table that clients read
-- through bumps the scopes that depend on it, in the same statement and
-- the same transaction, so nothing in the application can forget to, and a
-- background poll, a sync merge or an import invalidates a cached page
-- exactly like a request does. Versions only ever grow.
--
-- Scopes:
--   `library`   library listings, totals, work metadata
--   `inbox`     the arrivals feed
--   `work:{id}` one work's aggregate, chapters and sources
--
-- Poll bookkeeping (`next_poll_at`, `last_polled_at`, ...) is deliberately
-- not among the watched source columns: a poll that changes nothing must
-- not invalidate anything.

CREATE TABLE data_versions (
    scope   TEXT PRIMARY KEY,
    version INTEGER NOT NULL DEFAULT 1
);

-- --- works -----------------------------------------------------------------

CREATE TRIGGER works_version_insert AFTER INSERT ON works BEGIN
    INSERT INTO data_versions (scope)
    VALUES ('library'), ('work:' || new.id)
    ON CONFLICT (scope) DO UPDATE SET version = data_versions.version + 1;
END;

CREATE TRIGGER works_version_update AFTER UPDATE ON works BEGIN
    INSERT INTO data_versions (scope)
    VALUES ('library'), ('work:' || new.id)
    ON CONFLICT (scope) DO UPDATE SET version = data_versions.version + 1;
END;

-- The work is gone: the library changed, and the work's own scope goes
-- with it. (The cascaded rows below it skip a work that no longer exists.)
CREATE TRIGGER works_version_delete AFTER DELETE ON works BEGIN
    INSERT INTO data_versions (scope)
    VALUES ('library')
    ON CONFLICT (scope) DO UPDATE SET version = data_versions.version + 1;
    DELETE FROM data_versions WHERE scope = 'work:' || old.id;
END;

-- --- library rows ----------------------------------------------------------

CREATE TRIGGER library_version_insert AFTER INSERT ON library BEGIN
    INSERT INTO data_versions (scope)
    VALUES ('library'), ('work:' || new.work_id)
    ON CONFLICT (scope) DO UPDATE SET version = data_versions.version + 1;
END;

CREATE TRIGGER library_version_update AFTER UPDATE ON library BEGIN
    INSERT INTO data_versions (scope)
    VALUES ('library'), ('work:' || new.work_id)
    ON CONFLICT (scope) DO UPDATE SET version = data_versions.version + 1;
END;

CREATE TRIGGER library_version_delete AFTER DELETE ON library BEGIN
    INSERT INTO data_versions (scope)
    VALUES ('library')
    ON CONFLICT (scope) DO UPDATE SET version = data_versions.version + 1;
END;

-- --- sources: what clients see, not when they were last polled -------------

CREATE TRIGGER sources_version_insert AFTER INSERT ON sources BEGIN
    INSERT INTO data_versions (scope)
    VALUES ('library'), ('work:' || new.work_id)
    ON CONFLICT (scope) DO UPDATE SET version = data_versions.version + 1;
END;

-- `AFTER UPDATE OF` fires whenever the column is named, and the poll
-- bookkeeping names them all on every poll: the row has to really change.
CREATE TRIGGER sources_version_update AFTER UPDATE OF
    provider, ext_id, url, title, author, description, cover_url, kind,
    publish_status, is_primary, priority, enabled, health, last_error
ON sources
WHEN (
   new.provider IS NOT old.provider OR new.ext_id IS NOT old.ext_id OR
        new.url IS NOT old.url OR new.title IS NOT old.title OR
        new.author IS NOT old.author OR
        new.description IS NOT old.description OR
        new.cover_url IS NOT old.cover_url OR new.kind IS NOT old.kind OR
        new.publish_status IS NOT old.publish_status OR
        new.is_primary IS NOT old.is_primary OR
        new.priority IS NOT old.priority OR new.enabled IS NOT old.enabled OR
        new.health IS NOT old.health OR new.last_error IS NOT old.last_error
) BEGIN
    INSERT INTO data_versions (scope)
    VALUES ('library'), ('work:' || new.work_id)
    ON CONFLICT (scope) DO UPDATE SET version = data_versions.version + 1;
END;

CREATE TRIGGER sources_version_delete AFTER DELETE ON sources BEGIN
    INSERT INTO data_versions (scope)
    SELECT 'library' UNION ALL
    SELECT 'work:' || old.work_id WHERE EXISTS (SELECT 1 FROM works w WHERE w.id = old.work_id)
    ON CONFLICT (scope) DO UPDATE SET version = data_versions.version + 1;
END;

-- --- chapters and pages ----------------------------------------------------

CREATE TRIGGER chapters_version_insert AFTER INSERT ON chapters BEGIN
    INSERT INTO data_versions (scope)
    SELECT 'library' UNION ALL SELECT 'inbox'
    UNION ALL
    SELECT 'work:' || s.work_id FROM sources s, works w
    WHERE s.id = new.source_id AND w.id = s.work_id
    ON CONFLICT (scope) DO UPDATE SET version = data_versions.version + 1;
END;

CREATE TRIGGER chapters_version_update AFTER UPDATE ON chapters BEGIN
    INSERT INTO data_versions (scope)
    SELECT 'library' UNION ALL SELECT 'inbox'
    UNION ALL
    SELECT 'work:' || s.work_id FROM sources s, works w
    WHERE s.id = new.source_id AND w.id = s.work_id
    ON CONFLICT (scope) DO UPDATE SET version = data_versions.version + 1;
END;

CREATE TRIGGER chapters_version_delete AFTER DELETE ON chapters BEGIN
    INSERT INTO data_versions (scope)
    SELECT 'library' UNION ALL SELECT 'inbox'
    UNION ALL
    SELECT 'work:' || s.work_id FROM sources s, works w
    WHERE s.id = old.source_id AND w.id = s.work_id
    ON CONFLICT (scope) DO UPDATE SET version = data_versions.version + 1;
END;

CREATE TRIGGER pages_version_insert AFTER INSERT ON pages BEGIN
    INSERT INTO data_versions (scope)
    SELECT 'library' UNION ALL SELECT 'inbox'
    UNION ALL
    SELECT 'work:' || s.work_id FROM chapters c, sources s, works w
    WHERE c.id = new.chapter_id AND s.id = c.source_id AND w.id = s.work_id
    ON CONFLICT (scope) DO UPDATE SET version = data_versions.version + 1;
END;

CREATE TRIGGER pages_version_update AFTER UPDATE ON pages BEGIN
    INSERT INTO data_versions (scope)
    SELECT 'library' UNION ALL SELECT 'inbox'
    UNION ALL
    SELECT 'work:' || s.work_id FROM chapters c, sources s, works w
    WHERE c.id = new.chapter_id AND s.id = c.source_id AND w.id = s.work_id
    ON CONFLICT (scope) DO UPDATE SET version = data_versions.version + 1;
END;

CREATE TRIGGER pages_version_delete AFTER DELETE ON pages BEGIN
    INSERT INTO data_versions (scope)
    SELECT 'library' UNION ALL SELECT 'inbox'
    UNION ALL
    SELECT 'work:' || s.work_id FROM chapters c, sources s, works w
    WHERE c.id = old.chapter_id AND s.id = c.source_id AND w.id = s.work_id
    ON CONFLICT (scope) DO UPDATE SET version = data_versions.version + 1;
END;

-- --- the first user ----------------------------------------------------------
-- Exactly one user may be the instance's first. `Users::create_first` inserts
-- with `is_first = 1` only while there is no user, and the partial unique
-- index makes two racing setups collide instead of both succeeding.
ALTER TABLE users ADD COLUMN is_first INTEGER NOT NULL DEFAULT 0;

CREATE UNIQUE INDEX users_one_first ON users(is_first) WHERE is_first = 1;
