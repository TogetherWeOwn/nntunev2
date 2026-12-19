-- Rollback asset for owner-managed plans (0106). It is not a migration and no deploy runs it from here:
-- stage_rollback.py copies it to the next free migration number in its own PR, while the API that hides plans still
-- serves, so a failed cutover changes nothing anyone sees. The older API lists every plan row to signed-in members, so
-- the PR reverting to it may merge only once this has held the plans (stage_rollback.py revert_owner_plans).
-- It first locks every table it reads or moves, so an owner's plan, feature or term write still in flight commits
-- before the check and the copy read it, and any later one waits and meets the result. If the locks are not granted
-- (the migration's lock_timeout, or a deadlock), the deploy stops before its Workers ship having changed nothing;
-- deploy again. It fails a deploy no other way. If a blocker below exists, it warns and holds nothing, and the revert
-- stays refused. Otherwise it sets the hidden plans aside with their features and, in production until
-- restore_hidden_plans.sql, refuses any write that would give the older API something to expose or interrupt: a hidden
-- or disabled plan, a held plan's id, or a term. CI's databases replay every migration, so they keep accepting those
-- writes for the owner-plan tests. The API never reads the held tables; the runtime grant is SELECT only, the least the
-- migrations gate accepts for a table that outlives its migration.
SET search_path = public, pg_catalog;
DO $hold$
DECLARE
    found TEXT;
    held TEXT[];
BEGIN
    IF to_regclass('public.held_plans') IS NOT NULL THEN
        RETURN;
    END IF;
    LOCK TABLE public.plans, public.plan_features, public.plan_assignments IN ACCESS EXCLUSIVE MODE;
    LOCK TABLE public.plan_prices, public.subscriptions, public.paid_invoice_history IN SHARE MODE;
    SELECT string_agg(line, '; ' ORDER BY line) INTO found FROM (
-- blockers:begin
    SELECT 'assigned_terms ' || a.plan_id || ' ' || count(*) AS line FROM public.plan_assignments a GROUP BY a.plan_id
    UNION ALL
    SELECT 'paid_hidden_plan ' || p.id FROM public.plans p WHERE p.hidden AND (
      EXISTS (SELECT 1 FROM public.plan_prices x WHERE x.plan_id = p.id)
      OR EXISTS (SELECT 1 FROM public.subscriptions x WHERE x.plan_id = p.id)
      OR EXISTS (SELECT 1 FROM public.paid_invoice_history x WHERE x.plan_id = p.id))
    UNION ALL
    SELECT 'disabled_plan ' || p.id FROM public.plans p WHERE NOT p.enabled
-- blockers:end
    ) blockers;
    IF found IS NOT NULL THEN
        RAISE WARNING 'hold_skipped: nothing held; the older API would expose or interrupt: %', found;
        RETURN;
    END IF;
    CREATE TABLE public.held_plans AS SELECT * FROM public.plans WHERE hidden;
    CREATE TABLE public.held_plan_features AS
      SELECT f.* FROM public.plan_features f JOIN public.held_plans h ON h.id = f.plan_id;
    DELETE FROM public.plans p USING public.held_plans h WHERE h.id = p.id;
    IF current_database() <> 'nntunev2_production' THEN
        RETURN;
    END IF;
    SELECT coalesce(array_agg(id ORDER BY id), '{}') INTO held FROM public.held_plans;
    EXECUTE format('ALTER TABLE public.plans ADD CONSTRAINT plans_held '
                   'CHECK (NOT hidden AND enabled AND id <> ALL (%L::text[]))', held);
    ALTER TABLE public.plan_assignments ADD CONSTRAINT plan_assignments_held CHECK (false);
    GRANT SELECT ON public.held_plans, public.held_plan_features TO nntune_launch_runtime;
END
$hold$;
