-- NNTune v2 migration 0105: owner-made plans and per-member plan terms.
--
-- - `plans.hidden` keeps a plan off the public pricing list; the owner can
--   still assign it. `plans.enabled` = FALSE stops new checkouts and new
--   assignments; existing terms and subscriptions are untouched.
-- - `plan_assignments` is one owner-granted term per member, with no checkout.
--   `price_cents` is a snapshot taken when the term is assigned, so a later
--   edit of the plan's price never changes it. `ends_at` is unix seconds; NULL
--   means no end. Ending a term sets `ends_at` and keeps the row, so a member
--   whose term ended reads as lapsed, not as never subscribed.
--
-- Rollback: a build that does not read the new column and table ignores them;
-- drop them in a later forward migration.
-- Replay-safe: every statement is idempotent.

SET search_path = public, pg_catalog;

ALTER TABLE public.plans ADD COLUMN IF NOT EXISTS hidden BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE public.plans ADD COLUMN IF NOT EXISTS enabled BOOLEAN NOT NULL DEFAULT TRUE;

CREATE TABLE IF NOT EXISTS public.plan_assignments (
    user_id     TEXT PRIMARY KEY REFERENCES public.users (id) ON DELETE CASCADE,
    plan_id     TEXT NOT NULL REFERENCES public.plans (id),
    price_cents INTEGER NOT NULL CHECK (price_cents >= 0),
    assigned_by TEXT NULL REFERENCES public.users (id) ON DELETE SET NULL,
    assigned_at BIGINT NOT NULL,
    ends_at     BIGINT NULL
);

-- Production's launch runtime role is granted table by table (see 0085); the
-- role exists only in production, so other databases are unchanged.
DO $grant$
BEGIN
    IF current_database() <> 'nntunev2_production' THEN
        RETURN;
    END IF;
    GRANT SELECT, INSERT, UPDATE ON public.plan_assignments TO nntune_launch_runtime;
    GRANT SELECT, INSERT, UPDATE ON public.plans TO nntune_launch_runtime;
END
$grant$;
