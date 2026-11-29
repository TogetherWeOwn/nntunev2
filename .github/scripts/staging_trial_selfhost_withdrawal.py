"""Render stock trial runtime role withdrawal for the dedicated peer socket."""

import argparse
from pathlib import Path

from apply_migration import ADVISORY_LOCK_KEY
from staging_apply import quote_literal
from staging_trial_isolated import APP_ROLE, ROLES, SERVING, selfhost_target_config
from staging_trial_role_acl import identities, isolated_extensions, require
from staging_trial_role_lifecycle import baseline, target
from staging_trial_role_preflight import DATABASE, oid
from staging_trial_selfhost import CONTROL, VERSION
from staging_trial_selfhost_app_acl import BOOTSTRAP

CLEANUP_ROLE = "nntune_trial_cleanup"
RUNTIME = {key: ROLES[key] for key in SERVING} | {"app": APP_ROLE, "cleanup": CLEANUP_ROLE}
STAGES = ("fence", "drain", "withdraw", "verify")


def withdrawal_sql(pins, stage, cleanup_oid=None):
    if stage not in STAGES or (cleanup_oid is not None and
                              (not oid(cleanup_oid) or cleanup_oid in pins["role_oids"].values())):
        raise ValueError("invalid stock withdrawal scope")

    role_oids = pins["role_oids"] | {"cleanup": cleanup_oid}
    selected = {key: (role, role_oids[key]) for key, role in RUNTIME.items() if role_oids.get(key) is not None}
    names = ", ".join(quote_literal(name) for name in RUNTIME.values())
    ids = ", ".join(str(role_oid) for _, role_oid in selected.values()) or "NULL"
    selected_rows = f"SELECT rolname FROM pg_roles WHERE oid IN ({ids})"
    absent = require(f"NOT EXISTS (SELECT FROM pg_roles WHERE oid IN ({ids}) OR rolname IN ({names}))")
    drained = require(f"NOT EXISTS (SELECT FROM pg_stat_activity WHERE usesysid IN ({ids}))")

    mode = "ONLY" if stage == "verify" else "WRITE"
    sql = f"BEGIN READ {mode};\nSET LOCAL search_path = pg_catalog;\nSET LOCAL statement_timeout = '15s';\n"
    sql += target(pins, BOOTSTRAP, False)
    sql += require(f"({CONTROL}) = {pins['system_identifier']} AND current_setting('server_version_num')::int = {VERSION}")
    sql += f"SELECT pg_advisory_xact_lock({ADVISORY_LOCK_KEY});\n" + baseline() + isolated_extensions()
    sql += require("NOT EXISTS (SELECT FROM public.users WHERE email IS NULL OR email !~* '@example[.]test$')")
    if stage == "verify" or not selected:
        return sql + absent + drained + "COMMIT;\n"

    sql += require(f"NOT EXISTS (SELECT FROM pg_roles WHERE rolname IN ({names}) AND oid NOT IN ({ids}))")
    sql += identities(selected | {"issuer_oid": 0}, missing=True, login=False, keys=tuple(selected))
    if stage == "fence":
        sql += f"SELECT format('ALTER ROLE %I NOLOGIN', rolname) FROM ({selected_rows}) r \\gexec\n"
        sql += f"SELECT format('REVOKE CONNECT ON DATABASE {DATABASE} FROM %I', rolname) FROM ({selected_rows}) r \\gexec\n"
    sql += require(f"NOT EXISTS ({selected_rows} AND rolcanlogin)")
    if stage == "drain":
        sql += require(f"NOT EXISTS (SELECT FROM pg_stat_activity WHERE usesysid IN ({ids}) "
                       f"AND datid IS DISTINCT FROM {pins['database_oid']}::oid)")
        sql += require(f"SELECT COALESCE(bool_and(pg_terminate_backend(pid, 5000)), true) FROM pg_stat_activity "
                       f"WHERE usesysid IN ({ids}) AND datid = {pins['database_oid']}::oid")
        sql += "SELECT pg_stat_clear_snapshot();\n" + drained
    if stage == "withdraw":
        sql += drained
        # Leave the committed fence in place if teardown must stop. Only
        # ACL revocation is allowed, even on this disposable cluster.
        sql += require(f"""NOT EXISTS (SELECT FROM pg_shdepend
            WHERE refclassid = 'pg_authid'::regclass AND refobjid IN ({ids})
              AND NOT (deptype = 'a' AND dbid IN (0, {pins['database_oid']})))""")
        sql += "SELECT to_regclass('public.private_library_admissions') IS NOT NULL AS has_overlay \\gset\n"
        sql += "\\if :has_overlay\n" + require("NOT EXISTS (SELECT FROM public.private_library_admissions)") + "\\endif\n"
        sql += f"SELECT format('DROP OWNED BY %I RESTRICT', rolname) FROM ({selected_rows}) r \\gexec\n"
        sql += f"SELECT format('DROP ROLE %I', rolname) FROM ({selected_rows}) r \\gexec\n"
        sql += absent
    return sql + "COMMIT;\n"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("stage", choices=STAGES)
    parser.add_argument("pins", type=Path)
    parser.add_argument("--cleanup-role-oid", type=int)
    args = parser.parse_args()
    pins = selfhost_target_config(args.pins.read_text(encoding="utf-8"))
    print(withdrawal_sql(pins, args.stage, args.cleanup_role_oid), end="")
