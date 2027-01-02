-- A browser can lose its playback lease while its device still counts as away.
-- Retain the authenticated session across eviction so logout can end that wait.
-- Legacy rows without an owner use the browser receipt until the next sync or expiry.
-- Rollback: older workers ignore these nullable columns.
SET search_path = public, pg_catalog;

ALTER TABLE public.member_devices ADD COLUMN IF NOT EXISTS account_session TEXT;
ALTER TABLE public.member_away ADD COLUMN IF NOT EXISTS account_session TEXT;
