#!/usr/bin/env python3
"""Pin the app schema a clean install holds after each app migration, for the staging installer to compare.

Run on an empty disposable database only; the pins file is written to standard output:
    DATABASE_URL=postgresql://... python3 .github/scripts/staging_app_schema.py --expect-database NAME \\
        > .github/scripts/staging_app_schema.json
"""
import argparse
import hashlib
import json
import os
import pathlib
import re
import sys

# Hash schema objects with qualified names, independent of owner, grants and sequence state.
# Exclude extension members, generated objects and the runner's ledger.
# Pretty deparsing normalizes nested AND expressions flattened by dump and restore.
FACTS = r"""(SELECT COALESCE(json_object_agg(name, digest ORDER BY name COLLATE "C"), '{}'::json) FROM (
    SELECT name, encode(sha256(convert_to(string_agg(line, E'\n' ORDER BY line COLLATE "C"), 'UTF8')), 'hex') AS digest
    FROM (
        SELECT format('%s %I.%I', CASE WHEN c.relkind IN ('r', 'p') THEN 'table' WHEN c.relkind = 'v' THEN 'view'
                          WHEN c.relkind = 'm' THEN 'materialized view' WHEN c.relkind = 'f' THEN 'foreign table'
                          WHEN c.relkind = 'S' THEN 'sequence' ELSE 'type' END, n.nspname, c.relname) AS name, l.line
        FROM pg_class c
        JOIN pg_namespace n ON n.oid = c.relnamespace
        CROSS JOIN LATERAL (
            SELECT format('rel|%s|%s|%s|%s|%L|%L|%L', c.relkind, c.relpersistence, c.relrowsecurity, c.relforcerowsecurity,
                          c.reloptions, CASE WHEN c.relkind IN ('v', 'm') THEN pg_get_viewdef(c.oid, true) END,
                          (SELECT format('%s|%s|%s|%s|%s|%s|%s', s.seqtypid::regtype, s.seqstart, s.seqincrement,
                                         s.seqmax, s.seqmin, s.seqcache, s.seqcycle)
                           FROM pg_sequence s WHERE s.seqrelid = c.oid))
            UNION ALL
            SELECT format('col|%s|%I|%s|%s|%L|%L|%L|%L', row_number() OVER (ORDER BY a.attnum), a.attname,
                          format_type(a.atttypid, a.atttypmod), a.attnotnull, a.attidentity, a.attgenerated,
                          CASE WHEN a.attcollation <> t.typcollation THEN a.attcollation::regcollation::text END,
                          pg_get_expr(d.adbin, d.adrelid, true))
            FROM pg_attribute a
            JOIN pg_type t ON t.oid = a.atttypid
            LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
            WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
            UNION ALL
            SELECT format('con|%I|%s', o.conname, pg_get_constraintdef(o.oid, true)) FROM pg_constraint o WHERE o.conrelid = c.oid
            UNION ALL
            SELECT 'idx|' || pg_get_indexdef(x.indexrelid, 0, true) FROM pg_index x WHERE x.indrelid = c.oid
            UNION ALL
            SELECT format('trg|%s|%s', g.tgenabled, pg_get_triggerdef(g.oid, true))
            FROM pg_trigger g WHERE g.tgrelid = c.oid AND NOT g.tgisinternal
        ) AS l (line)
        WHERE c.relkind IN ('r', 'p', 'v', 'm', 'f', 'S', 'c')
          AND c.oid IS DISTINCT FROM to_regclass('public.schema_migrations')
          AND n.nspname NOT LIKE 'pg\_%' AND n.nspname <> 'information_schema'
          AND NOT EXISTS (SELECT FROM pg_depend e WHERE e.classid = 'pg_class'::regclass AND e.objid = c.oid
                          AND e.deptype IN ('e', 'i'))
        UNION ALL
        SELECT format('function %I.%I(%s)', n.nspname, p.proname, pg_get_function_identity_arguments(p.oid)),
               CASE WHEN p.prokind IN ('f', 'p') THEN pg_get_functiondef(p.oid) ELSE p.prokind::text END
        FROM pg_proc p
        JOIN pg_namespace n ON n.oid = p.pronamespace
        WHERE n.nspname NOT LIKE 'pg\_%' AND n.nspname <> 'information_schema'
          AND NOT EXISTS (SELECT FROM pg_depend e WHERE e.classid = 'pg_proc'::regclass AND e.objid = p.oid
                          AND e.deptype IN ('e', 'i'))
        UNION ALL
        SELECT format('schema %I', n.nspname), 'schema' FROM pg_namespace n
        WHERE n.nspname NOT LIKE 'pg\_%' AND n.nspname NOT IN ('information_schema', 'public')
          AND NOT EXISTS (SELECT FROM pg_depend e WHERE e.classid = 'pg_namespace'::regclass AND e.objid = n.oid
                          AND e.deptype = 'e')
    ) AS lines GROUP BY name
) AS objects)"""
PINS = "staging_app_schema.json"


def seal(manifest, objects):
    """The digest generate() writes beside its output: any edit to the pins (a removed object, a changed digest, another
    manifest) no longer matches it. CI regenerates the pins on a clean install and compares the whole file."""
    text = json.dumps({"manifest": manifest, "objects": objects}, sort_keys=True, separators=(",", ":"))
    return hashlib.sha256(text.encode()).hexdigest()


def schema_pins(manifest, objects):
    """Keep the seal over the original ordered pairs and per-object histories, independent of JSON layout."""
    pairs = [list(pair) for pair in manifest]
    order = {file: i for i, (file, _) in enumerate(pairs)}
    return {
        "manifest": [{"file": file, "sha256": sha} for file, sha in pairs],
        "objects": {
            name: [{"migration": file, "sha256": versions[file]} for file in sorted(versions, key=order.__getitem__)]
            for name, versions in objects.items()
        },
        "digest": seal(pairs, objects),
    }


def covers(pins, manifest):
    """Require the exact generated records, including order, unique versions and explicit removal markers."""
    try:
        objects = {}
        for name, versions in pins["objects"].items():
            history = {row["migration"]: row["sha256"] for row in versions}
            if not history or any(d is not None and not re.fullmatch("[0-9a-f]{64}", d) for d in history.values()):
                return False
            objects[name] = history
        return pins == schema_pins(manifest, objects)
    except (KeyError, TypeError, ValueError, AttributeError):
        return False


def expected(pins, position):
    """The objects, and their digests, a clean install of the first `position` app migrations holds."""
    applied = {entry["file"] for entry in pins["manifest"][:position]}
    state = {}
    for name, versions in pins["objects"].items():
        for row in reversed(versions):
            if row["migration"] in applied:
                if row["sha256"] is not None:
                    state[name] = row["sha256"]
                break
    return state


def drift(pins, position, live):
    """Pinned objects whose live digest is not the one a clean install of `position` migrations has."""
    want = expected(pins, position)
    return sorted(name for name in pins["objects"] if live.get(name) != want.get(name))


def read(child):
    import apply_migration
    import migration_history

    sql = f"BEGIN READ ONLY;\nSET LOCAL search_path = pg_catalog;\nSELECT {FACTS};\nCOMMIT;\n"
    return migration_history.decode_json(apply_migration.psql(child, sql))


def generate(manifest, child, database):
    """Apply every app migration through the runner on an empty database, reading the schema after each."""
    import apply_migration

    pairs = [[e["file"], e["sha256"]] for e in apply_migration.load_manifest(manifest) if e["target"] == "app"]
    files = [file for file, _sha in pairs]
    if read(child):
        raise apply_migration.ApplyError("the pins are made on an empty database")
    apply_migration.psql(child, apply_migration.ddl_sql(database), single_transaction=True)
    objects, before = {}, {}
    for file in files:
        sql, *_ = apply_migration.compose(manifest.parent / file, manifest, "staging-app-schema",
                                          expect_database=database)
        apply_migration.psql(child, sql, single_transaction=True)
        after = read(child)
        for name in before.keys() | after.keys():
            if before.get(name) != after.get(name):
                objects.setdefault(name, {})[file] = after.get(name)
        before = after
    objects = dict(sorted(objects.items()))
    return schema_pins(pairs, objects)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--expect-database", required=True)
    parser.add_argument("--manifest", default="migrations/manifest.toml")
    args = parser.parse_args(argv)
    import apply_migration

    try:
        apply_migration.validate_expected_database(args.expect_database)
        child = apply_migration.connection_env(os.environ.get("DATABASE_URL", ""))
        if child["PGDATABASE"] != args.expect_database:
            raise apply_migration.ApplyError("DATABASE_URL database does not match --expect-database; refusing")
        pins = generate(pathlib.Path(args.manifest), child, args.expect_database)
    except apply_migration.ApplyError as exc:
        print(f"staging-app-schema: {exc}", file=sys.stderr)
        return 1
    print(json.dumps(pins, indent=1))
    return 0


if __name__ == "__main__":
    sys.exit(main())
