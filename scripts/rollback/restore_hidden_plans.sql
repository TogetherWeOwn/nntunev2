-- Rollback asset: puts back what hold_hidden_plans.sql set aside and lifts its write refusals. stage_rollback.py
-- copies it to the next free migration number in its own PR, and only while the deployed API hides plans: the older
-- API would list every restored row, and this runs before the Workers of its own PR ship. Like the hold it locks the
-- plan tables first; if they are not granted, the deploy stops having changed nothing. It fails a deploy no other way
-- and changes nothing when nothing is held.
SET search_path = public, pg_catalog;
DO $restore$
BEGIN
    LOCK TABLE public.plans, public.plan_features, public.plan_assignments IN ACCESS EXCLUSIVE MODE;
    ALTER TABLE public.plans DROP CONSTRAINT IF EXISTS plans_held;
    ALTER TABLE public.plan_assignments DROP CONSTRAINT IF EXISTS plan_assignments_held;
    IF to_regclass('public.held_plans') IS NULL THEN
        RETURN;
    END IF;
    INSERT INTO public.plans SELECT * FROM public.held_plans;
    INSERT INTO public.plan_features SELECT * FROM public.held_plan_features;
    DROP TABLE public.held_plan_features, public.held_plans;
END
$restore$;
