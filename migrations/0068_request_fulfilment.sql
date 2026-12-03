-- Request fulfilment (rows 161q/161p): the API's durable `FulfilmentStore`.
-- Dormant: nothing writes here until fulfilment is on. `fulfilment_jobs`
-- keeps each job as JSON; the queue reads columns generated from it;
-- `fulfilment_job_requests` maps human request ids to the job serving them;
-- a playable job fulfils those still-open `track_requests` and queues one
-- `track_request_notices` row per supporter. `fulfilment_run_locks` holds
-- one lease (epoch seconds) per cron run kind. Replay-safe and additive.

SET search_path = public, pg_catalog;

CREATE TABLE IF NOT EXISTS public.fulfilment_jobs (
    request_id    TEXT PRIMARY KEY CHECK (char_length(request_id) BETWEEN 1 AND 256),
    job           JSONB NOT NULL CHECK (job->>'request_id' = request_id),
    holds_slot    BOOLEAN NOT NULL,
    target_kind   TEXT GENERATED ALWAYS AS (job->'target'->>'kind') STORED
        CHECK (target_kind IN ('recording', 'release')),
    target_mbid   TEXT GENERATED ALWAYS AS (job->'target'->>'mbid') STORED
        CHECK (char_length(target_mbid) BETWEEN 1 AND 64),
    origin        TEXT GENERATED ALWAYS AS (job->>'origin') STORED
        CHECK (origin IN ('human', 'auto-popular')),
    priority      SMALLINT GENERATED ALWAYS AS ((job->>'priority')::smallint) STORED NOT NULL,
    state         TEXT GENERATED ALWAYS AS (job->'state'->>'state') STORED NOT NULL,
    source_job_id TEXT GENERATED ALWAYS AS (job->'state'->>'source_job_id') STORED,
    due_at        BIGINT GENERATED ALWAYS AS ((job->>'due_at')::bigint) STORED NOT NULL,
    created_at    BIGINT GENERATED ALWAYS AS ((job->>'created_at')::bigint) STORED NOT NULL,
    version       BIGINT GENERATED ALWAYS AS ((job->>'version')::bigint) STORED NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_fulfilment_jobs_target
    ON public.fulfilment_jobs (target_kind, lower(target_mbid));
CREATE INDEX IF NOT EXISTS idx_fulfilment_jobs_due ON public.fulfilment_jobs (due_at)
    WHERE state NOT IN ('needs_review', 'playable', 'failed');
CREATE INDEX IF NOT EXISTS idx_fulfilment_jobs_source_job
    ON public.fulfilment_jobs (source_job_id) WHERE source_job_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_fulfilment_jobs_auto_popular
    ON public.fulfilment_jobs (created_at) WHERE request_id LIKE 'auto-popular.%';

CREATE TABLE IF NOT EXISTS public.fulfilment_job_requests (
    request_id TEXT PRIMARY KEY,
    job_id     TEXT NOT NULL REFERENCES public.fulfilment_jobs (request_id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_fulfilment_job_requests_job
    ON public.fulfilment_job_requests (job_id);

CREATE TABLE IF NOT EXISTS public.track_request_notices (
    request_id TEXT NOT NULL REFERENCES public.track_requests (id) ON DELETE CASCADE,
    user_id    TEXT NOT NULL REFERENCES public.users (id) ON DELETE CASCADE,
    created_at BIGINT NOT NULL,
    PRIMARY KEY (request_id, user_id)
);
CREATE INDEX IF NOT EXISTS idx_track_request_notices_user
    ON public.track_request_notices (user_id, created_at);

CREATE TABLE IF NOT EXISTS public.fulfilment_run_locks (
    name       TEXT PRIMARY KEY CHECK (name IN ('popular_feed')),
    holder     TEXT NOT NULL CHECK (char_length(holder) BETWEEN 1 AND 128),
    expires_at BIGINT NOT NULL
);
