SET search_path = public, pg_catalog;

-- 0065_mb_mirror_slim: drop mirror storage that no query uses.
--
-- mb_artist_sort_name_trgm_idx: no query matches on sort_name.
-- mb_recording_release_idx: it only served the ON DELETE SET NULL
-- foreign key from mb_recording.release_mbid. Nothing filters
-- recordings by release; release listings read mb_track. The importer
-- already files recording rows with a missing release as
-- fk_missing_release, and every refresh rewrites the recording row
-- whenever its canonical release changes. The column stays.
--
-- Rollback: containers/mb-import/README.md "Mirror slimming (0065)".

-- Fail fast instead of queueing: a waiting ACCESS EXCLUSIVE request would
-- block later catalogue reads past the Worker's 1500 ms database deadline.
SET LOCAL lock_timeout = '500ms';

ALTER TABLE public.mb_recording DROP CONSTRAINT IF EXISTS mb_recording_release_mbid_fkey;
DROP INDEX IF EXISTS public.mb_recording_release_idx;
DROP INDEX IF EXISTS public.mb_artist_sort_name_trgm_idx;
