-- Read-only, on the app database, before each owner-managed plan step: pass its output to stage_rollback.py with
-- --hold-blockers. The first line names the ledger it was read at, `held` follows while hold_hidden_plans.sql holds
-- the hidden plans, and each further line is a reason the older API cannot take over. That API lists every plan to
-- signed-in members, hidden and disabled ones included, and knows no terms: it refuses a member on a dated term at
-- once and lets one whose term ended browse again. Plans and counts only, never members. hold_hidden_plans.sql
-- holds nothing on the same blockers, between the markers below.
SET search_path = public, pg_catalog;
BEGIN READ ONLY;
SELECT line FROM (
  SELECT 0 AS k, 'checked ' || max(file) AS line FROM public.schema_migrations
  UNION ALL
  SELECT 1, 'held' WHERE to_regclass('public.held_plans') IS NOT NULL
  UNION ALL
  SELECT 2, line FROM (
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
  ) blockers
) report ORDER BY k, line;
ROLLBACK;
