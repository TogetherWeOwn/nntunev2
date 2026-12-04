SET search_path = public, pg_catalog;

-- Internal, non-billable service plan (MUSIC-P1). An owner-created row
-- marks an account as a service account (for example a music bot) whose
-- `stream:read` key may play the private library the owner admitted to
-- it. There is no subscription, price or invoice: the row is the plan.
-- `max_concurrent_streams` is its only knob. Rows go with the user.
CREATE TABLE IF NOT EXISTS public.service_accounts (
    user_id    TEXT PRIMARY KEY REFERENCES public.users (id) ON DELETE CASCADE
               CHECK (char_length(user_id) BETWEEN 1 AND 128),
    max_concurrent_streams INTEGER NOT NULL DEFAULT 3
               CHECK (max_concurrent_streams BETWEEN 1 AND 63),
    created_at BIGINT NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799)
);

-- The private playback receipt for a lease in an extra slot, like
-- `playback_leases.browser_receipt` (0063) for slot 0. Its play ID and
-- epoch must match the slot row before it is read.
ALTER TABLE public.playback_lease_slots
    ADD COLUMN IF NOT EXISTS browser_receipt jsonb;
