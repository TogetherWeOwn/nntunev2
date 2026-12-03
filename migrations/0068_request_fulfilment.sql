-- Request fulfilment (rows 161q/161p): the API's durable `FulfilmentStore`,
-- jobs as JSON with generated queue columns, the request-to-job map and
-- supporter notices. Dormant until fulfilment is on; replay-safe, additive.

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
    request_id TEXT NOT NULL,
    user_id    TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    PRIMARY KEY (request_id, user_id),
    -- Keyed to the supporter row, not `users`: queuing a notice never waits
    -- on an account row lock, and erasure cascades through the supporter.
    FOREIGN KEY (request_id, user_id)
        REFERENCES public.track_request_supporters (request_id, user_id) ON DELETE CASCADE
);
