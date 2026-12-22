-- Per-plan request allowance (REQ-QUOTA): `plan_features.monthly_quota`
-- may hold -1, which grants a plan unlimited requests. NULL keeps its
-- 0066 meaning (no quota set, read as 0), so a cleared value never opens
-- an unlimited allowance. 0 still means none and 10000 stays the cap.
--
-- No rows change: every stored value already satisfies the wider CHECK.
-- Replay-safe: the CHECK is dropped if present and added again.

SET search_path = public, pg_catalog;

ALTER TABLE public.plan_features
    DROP CONSTRAINT IF EXISTS plan_features_monthly_quota_check;
ALTER TABLE public.plan_features
    ADD CONSTRAINT plan_features_monthly_quota_check
    CHECK (monthly_quota BETWEEN -1 AND 10000);
