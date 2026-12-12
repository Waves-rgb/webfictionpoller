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
    version BIGINT NOT NULL DEFAULT 1
);

-- --- the bumps -------------------------------------------------------------

CREATE FUNCTION data_versions_bump_work(work bigint) RETURNS void
LANGUAGE sql AS $$
    INSERT INTO data_versions (scope)
    VALUES ('library'), ('work:' || work)
    ON CONFLICT (scope) DO UPDATE SET version = data_versions.version + 1
$$;

-- Only when the work still exists: rows deleted by a cascade from the work
-- must not bring the scope of the deleted work back.
CREATE FUNCTION data_versions_bump_work_if_any(work bigint) RETURNS void
LANGUAGE sql AS $$
    INSERT INTO data_versions (scope)
    SELECT 'library' UNION ALL
    SELECT 'work:' || work WHERE EXISTS (SELECT 1 FROM works w WHERE w.id = work)
    ON CONFLICT (scope) DO UPDATE SET version = data_versions.version + 1
$$;

CREATE FUNCTION data_versions_bump_chapter(work bigint) RETURNS void
LANGUAGE sql AS $$
    INSERT INTO data_versions (scope)
    SELECT 'library' UNION ALL SELECT 'inbox' UNION ALL
    SELECT 'work:' || work WHERE EXISTS (SELECT 1 FROM works w WHERE w.id = work)
    ON CONFLICT (scope) DO UPDATE SET version = data_versions.version + 1
$$;

-- --- works -----------------------------------------------------------------

CREATE FUNCTION tv_works() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        PERFORM data_versions_bump_work(old.id);
        DELETE FROM data_versions WHERE scope = 'work:' || old.id;
    ELSE
        PERFORM data_versions_bump_work(new.id);
    END IF;
    RETURN NULL;
END $$;

CREATE TRIGGER works_version_insert AFTER INSERT ON works
    FOR EACH ROW EXECUTE FUNCTION tv_works();
CREATE TRIGGER works_version_update AFTER UPDATE ON works
    FOR EACH ROW EXECUTE FUNCTION tv_works();
CREATE TRIGGER works_version_delete AFTER DELETE ON works
    FOR EACH ROW EXECUTE FUNCTION tv_works();

-- --- library rows ----------------------------------------------------------

CREATE FUNCTION tv_library() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        INSERT INTO data_versions (scope) VALUES ('library')
        ON CONFLICT (scope) DO UPDATE SET version = data_versions.version + 1;
    ELSE
        PERFORM data_versions_bump_work(new.work_id);
    END IF;
    RETURN NULL;
END $$;

CREATE TRIGGER library_version_insert AFTER INSERT ON library
    FOR EACH ROW EXECUTE FUNCTION tv_library();
CREATE TRIGGER library_version_update AFTER UPDATE ON library
    FOR EACH ROW EXECUTE FUNCTION tv_library();
CREATE TRIGGER library_version_delete AFTER DELETE ON library
    FOR EACH ROW EXECUTE FUNCTION tv_library();

-- --- sources: what clients see, not when they were last polled -------------

CREATE FUNCTION tv_sources() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        PERFORM data_versions_bump_work_if_any(old.work_id);
    ELSE
        PERFORM data_versions_bump_work_if_any(new.work_id);
    END IF;
    RETURN NULL;
END $$;

CREATE TRIGGER sources_version_insert AFTER INSERT ON sources
    FOR EACH ROW EXECUTE FUNCTION tv_sources();
-- `AFTER UPDATE OF` fires whenever the column is named, and the poll
-- bookkeeping names them all on every poll: the row has to really change.
CREATE TRIGGER sources_version_update AFTER UPDATE OF
    provider, ext_id, url, title, author, description, cover_url, kind,
    publish_status, is_primary, priority, enabled, health, last_error
ON sources
    FOR EACH ROW
    WHEN (NEW.provider IS DISTINCT FROM OLD.provider OR
        NEW.ext_id IS DISTINCT FROM OLD.ext_id OR
        NEW.url IS DISTINCT FROM OLD.url OR
        NEW.title IS DISTINCT FROM OLD.title OR
        NEW.author IS DISTINCT FROM OLD.author OR
        NEW.description IS DISTINCT FROM OLD.description OR
        NEW.cover_url IS DISTINCT FROM OLD.cover_url OR
        NEW.kind IS DISTINCT FROM OLD.kind OR
        NEW.publish_status IS DISTINCT FROM OLD.publish_status OR
        NEW.is_primary IS DISTINCT FROM OLD.is_primary OR
        NEW.priority IS DISTINCT FROM OLD.priority OR
        NEW.enabled IS DISTINCT FROM OLD.enabled OR
        NEW.health IS DISTINCT FROM OLD.health OR
        NEW.last_error IS DISTINCT FROM OLD.last_error)
    EXECUTE FUNCTION tv_sources();
CREATE TRIGGER sources_version_delete AFTER DELETE ON sources
    FOR EACH ROW EXECUTE FUNCTION tv_sources();

-- --- chapters and pages ----------------------------------------------------

CREATE FUNCTION tv_chapters() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    work bigint;
    source_id bigint;
BEGIN
    IF TG_OP = 'DELETE' THEN
        source_id := old.source_id;
    ELSE
        source_id := new.source_id;
    END IF;
    work := (SELECT s.work_id FROM sources s WHERE s.id = source_id);
    IF work IS NOT NULL THEN
        PERFORM data_versions_bump_chapter(work);
    ELSE
        -- The source is already gone (a cascade): the work's own scope is
        -- not touched, the feeds still are.
        INSERT INTO data_versions (scope) VALUES ('library'), ('inbox')
        ON CONFLICT (scope) DO UPDATE SET version = data_versions.version + 1;
    END IF;
    RETURN NULL;
END $$;

CREATE TRIGGER chapters_version_insert AFTER INSERT ON chapters
    FOR EACH ROW EXECUTE FUNCTION tv_chapters();
CREATE TRIGGER chapters_version_update AFTER UPDATE ON chapters
    FOR EACH ROW EXECUTE FUNCTION tv_chapters();
CREATE TRIGGER chapters_version_delete AFTER DELETE ON chapters
    FOR EACH ROW EXECUTE FUNCTION tv_chapters();

CREATE FUNCTION tv_pages() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    work bigint;
    chapter_id bigint;
BEGIN
    IF TG_OP = 'DELETE' THEN
        chapter_id := old.chapter_id;
    ELSE
        chapter_id := new.chapter_id;
    END IF;
    work := (SELECT s.work_id FROM chapters c JOIN sources s ON s.id = c.source_id
             WHERE c.id = chapter_id);
    IF work IS NOT NULL THEN
        PERFORM data_versions_bump_chapter(work);
    ELSE
        INSERT INTO data_versions (scope) VALUES ('library'), ('inbox')
        ON CONFLICT (scope) DO UPDATE SET version = data_versions.version + 1;
    END IF;
    RETURN NULL;
END $$;

CREATE TRIGGER pages_version_insert AFTER INSERT ON pages
    FOR EACH ROW EXECUTE FUNCTION tv_pages();
CREATE TRIGGER pages_version_update AFTER UPDATE ON pages
    FOR EACH ROW EXECUTE FUNCTION tv_pages();
CREATE TRIGGER pages_version_delete AFTER DELETE ON pages
    FOR EACH ROW EXECUTE FUNCTION tv_pages();

-- --- the first user ----------------------------------------------------------
-- Exactly one user may be the instance's first. `Users::create_first` inserts
-- with `is_first = true` only while there is no user, and the partial unique
-- index makes two racing setups collide instead of both succeeding.
ALTER TABLE users ADD COLUMN is_first BOOLEAN NOT NULL DEFAULT false;

CREATE UNIQUE INDEX users_one_first ON users(is_first) WHERE is_first;
