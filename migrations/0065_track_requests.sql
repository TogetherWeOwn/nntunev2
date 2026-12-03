-- Missing-track requests (queue row 161): members on an entitled paid
-- plan, and admins, ask for a MusicBrainz recording or release that has
-- no audio yet; admins work the queue. Dormant: the API serves none of
-- this unless the Worker var `TRACK_REQUESTS_ENABLED` is "1", so applying
-- the file changes no member-visible behaviour and touches no existing
-- table's rows.
--
-- - `plan_features` holds admin-editable per-plan feature switches and an
--   optional monthly quota. The feature set is closed by the CHECK and by
--   `track_requests::PlanFeature` in the API; `plans` itself (ADR 0004
--   price/hour parity) is never edited here.
-- - `track_requests` is the deduplicated queue: at most one `open` row per
--   (kind, MBID), enforced by a partial unique index. Titles are CC0
--   MusicBrainz core data copied from the mirror by the server, never
--   client text.
-- - `track_request_supporters` records who asked and when; the monthly
--   quota counts a member's supporter rows. Rows cascade with the member's
--   account deletion; a resolving admin's deletion only clears
--   `resolved_by`.
-- - `revision` on `plan_features` and `track_requests` counts writes (a
--   plan edit, any status change); an admin write names the revision it
--   last saw, so a stale tab cannot undo a newer change.
--
-- Replay-safe: every statement is idempotent.

SET search_path = public, pg_catalog;

CREATE TABLE IF NOT EXISTS public.plan_features (
    plan_id       TEXT NOT NULL REFERENCES public.plans (id) ON DELETE CASCADE,
    feature       TEXT NOT NULL CHECK (feature IN ('track_requests')),
    enabled       BOOLEAN NOT NULL,
    -- NULL means the feature has no monthly allowance dimension.
    monthly_quota INTEGER NULL CHECK (monthly_quota BETWEEN 0 AND 10000),
    -- Unix epoch seconds; 0 marks a migration seed no admin has changed.
    updated_at    BIGINT NOT NULL,
    updated_by    TEXT NULL REFERENCES public.users (id) ON DELETE SET NULL,
    revision      BIGINT NOT NULL DEFAULT 0 CHECK (revision >= 0),
    PRIMARY KEY (plan_id, feature)
);

-- Paid-tier quota defaults, seeded DISABLED: even with the API flag on,
-- no member can request until an admin enables a tier (the MusicBrainz
-- licence gate in docs/track-requests.md). The reserved `free` row gets
-- no row (absent means disabled). Existing rows are never overwritten.
INSERT INTO public.plan_features (plan_id, feature, enabled, monthly_quota, updated_at, updated_by)
SELECT seed.plan_id, 'track_requests', FALSE, seed.monthly_quota, 0, NULL
FROM (VALUES ('plus', 5), ('pro', 15), ('max', 40)) AS seed (plan_id, monthly_quota)
WHERE EXISTS (SELECT 1 FROM public.plans p WHERE p.id = seed.plan_id)
ON CONFLICT (plan_id, feature) DO NOTHING;

CREATE TABLE IF NOT EXISTS public.track_requests (
    id          TEXT PRIMARY KEY,
    target_kind TEXT NOT NULL CHECK (target_kind IN ('recording', 'release')),
    target_mbid TEXT NOT NULL
        CHECK (target_mbid ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'),
    title       TEXT NOT NULL CHECK (char_length(title) BETWEEN 1 AND 1024),
    artist_name TEXT NULL CHECK (char_length(artist_name) <= 1024),
    status      TEXT NOT NULL DEFAULT 'open'
        CHECK (status IN ('open', 'fulfilled', 'declined')),
    created_at  BIGINT NOT NULL,
    resolved_at BIGINT NULL,
    resolved_by TEXT NULL REFERENCES public.users (id) ON DELETE SET NULL,
    revision    BIGINT NOT NULL DEFAULT 0 CHECK (revision >= 0),
    CHECK ((status = 'open') = (resolved_at IS NULL))
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_track_requests_open_target
    ON public.track_requests (target_kind, target_mbid) WHERE status = 'open';
CREATE INDEX IF NOT EXISTS idx_track_requests_status_created
    ON public.track_requests (status, created_at DESC);

CREATE TABLE IF NOT EXISTS public.track_request_supporters (
    request_id   TEXT NOT NULL REFERENCES public.track_requests (id) ON DELETE CASCADE,
    user_id      TEXT NOT NULL REFERENCES public.users (id) ON DELETE CASCADE,
    requested_at BIGINT NOT NULL,
    PRIMARY KEY (request_id, user_id)
);

CREATE INDEX IF NOT EXISTS idx_track_request_supporters_user
    ON public.track_request_supporters (user_id, requested_at);
