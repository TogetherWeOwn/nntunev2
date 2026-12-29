#!/usr/bin/env python3
import contextlib
import hashlib
import io
import os
import pathlib
import subprocess
import sys
import tempfile
import time
import urllib.parse
from concurrent.futures import ThreadPoolExecutor
from unittest import mock

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
REAL_MANIFEST = REPO_ROOT / "migrations" / "manifest.toml"

MIRROR_FILES = [
    ("0001_mb_mirror.sql",
     "47309207c2e87761477e4b74884454afd5c68916477be64a9c3bbc2d105723c3"),
    ("0014_mb_import_resume_dlq.sql",
     "8385253fbddb464361f30678cfb8464b7c3d73f7ae5614f0eced870876dcef88"),
    ("0016_mb_track.sql",
     "4e984b85eb9d62a498402dc2ddf9474ac8297fe988b22cbfc1434bd8c7cbdbaa"),
    ("0017_mb_replication_packet_ledger.sql",
     "62ceb24df9c5ea7032fc3cf4e48e5e10f87d909639fa469ed79b4dfcd92009d6"),
    ("0030_mb_mirror_w6b.sql",
     "004fd5068e141c330d45fcc2cf23d48dc5623752b671d0b17fda8f085178b6ef"),
    ("0064_mb_cc0_refresh_state.sql",
     "016fd75a3d8209117e06d5299bc8d57f89862557ba2a4244dd452c0d1124fe28"),
    ("0065_mb_mirror_slim.sql",
     "f07de3dfb8d3bd842dc936d7d72a31e48c23c24ff4c813bbab01a4a174a5e597"),
    ("0070_mb_recording_credits.sql",
     "ccf83f183f5e427d001f1d418586ceb79a2d585c77f2dd7e86093da5a25442b5"),
    ("0071_mb_url_link_indexes.sql",
     "4e13f235920bd171c433bcba234b7c28cba1ed567f730a49853967f0a095b0cf"),
    ("0077_mb_search_views.sql", "cf20128c9236ed74744483c14ae8ac16ad9fe08c4440d05b1550f97b21d9933f"),
    ("0078_mb_suggest_indexes.sql", "5f7418f3af7cca83b93fa7113eb7755a878f53d2a85b5b2ddc35adcaa8fc1712"),
    ("0079_mb_drop_narrow_prefix_indexes.sql",
     "4848a0b7454c797adfa430301651dac0041878c58df6e84b7c2b84991e455d84"),
    ("0080_mb_release_artist_covering_index.sql",
     "a7f363067a27304c45df022f1f8ce3542dc42b3cf281481b8b7ebfc506c3c512"),
    ("0081_mb_search_track_next.sql", "fed5901736a46f6254b04d6a545ed73233d2d6b80bb0638d0064e56a7ea861dd"),
    ("0083_mb_search_track_swap.sql", "aa95c485d8c5ecad9711c1854b687532ea1573fb654cba1bf363518c872bd21d"),
    ("0086_mb_recording_credit.sql", "c85429f7d702bb291f8f7496140b4a53463bf68f3bf446d18092bbbfc1168a70"),
    ("0087_mb_mirror_extras.sql", "c20dd890c66b1848b2adc0a98e2e2ba72468f206a67198307fd2fc9b5586faf1"),
    ("0088_mb_recording_display_title.sql", "3a31e06a89e3564b9f7f960bb0e30f53be4f8cf2440c673a103e03940f48c474"),
    ("0091_mb_release_barcode.sql", "b1a6899603a92a15d4bb891d691d46d4d5efb15086446454f3414954afc64f8e"),
    ("0097_mb_release_label_by_label.sql", "4955f8d8e43c1d109e093e4d869ff601e1a13e779587fb7503a13a3361c67e2a"),
    ("0100_mb_credit_and_year_indexes.sql", "0592e21ae4e806e0d45cdafeb3f8227501731ef7e199204cff555db83198607c"),
    ("0105_mb_track_title.sql", "b41047c9923ba823263067c4f6565982c273ecd392e4ce71e0b772721df7f523"),
    ("0113_mb_release_disambiguation.sql", "31ac5155270dcb540f4d18629345485f05f4dc8c7cd256fb3d633dea45f82283"),
    ("0114_mb_release_group_title_prefix.sql", "a547212900104feefc58777d10ca54348c47f5d1e344f7d6a78a9766c16b6c05"),
    ("0115_mb_artist_title_indexes.sql", "7d338d0428ccd0cc7dcf34d2be67cc9fcddc20827ceb200c827dbde43b05c55b"),
    ("0116_mb_search_album_pair.sql", "607d3ec8545f674304dcde8f9fad7772b7d58330dbbee6a4106b3b220638a0b0"),
    ("0120_mb_title_confirmation.sql", "2ad668085b4d65c8c0a2781858be2ac54633b28a45f0f53ec79f3996b2082e84"),
    ("0121_mb_search_edition.sql", "944a76d75759a5911350718b546d904590d0492c86df554781e8be32904531ea"),
]

ADVISORY_KEY = 7271901
CONTROLLED_SEARCH_PATH = "public,pg_catalog"
CONTROLLED_TIMEOUTS = "90000,10000,90000"

HOSTILE_PGOPTIONS = ("-c search_path=pg_temp -c statement_timeout=1 "
                     "-c lock_timeout=1 -c standard_conforming_strings=off "
                     "-c idle_in_transaction_session_timeout=1")

PROBE = (
    "SELECT 'PROBE|' || pg_catalog.current_setting('search_path') || '|' || "
    "(SELECT pg_catalog.string_agg(setting, ',' ORDER BY name) FROM pg_catalog.pg_settings "
    "WHERE name OPERATOR(pg_catalog.=) ANY (ARRAY["
    "'idle_in_transaction_session_timeout', 'lock_timeout', 'statement_timeout'])) "
    "|| '|' || pg_catalog.current_setting('standard_conforming_strings');\n"
)

FINGERPRINT_SQL = r"""
SELECT md5(string_agg(line, E'\n' ORDER BY line)) || ':' || count(*) FROM (
  SELECT 'rel|' || c.relname || '|' || c.relkind::text AS line
    FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
   WHERE n.nspname = 'public' AND c.relname NOT LIKE 'schema_migrations%'
     AND c.relkind IN ('r', 'p', 'v', 'm', 'S', 'i', 'f')
  UNION ALL
  SELECT 'col|' || c.relname || '|' || a.attname || '|'
         || format_type(a.atttypid, a.atttypmod) || '|' || a.attnotnull::text
         || '|' || coalesce(pg_get_expr(d.adbin, d.adrelid), '')
         || '|' || a.attidentity::text || '|' || a.attgenerated::text
    FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
    JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
    LEFT JOIN pg_attrdef d ON d.adrelid = c.oid AND d.adnum = a.attnum
   WHERE n.nspname = 'public' AND c.relname NOT LIKE 'schema_migrations%'
     AND c.relkind IN ('r', 'p', 'v', 'm', 'f')
  UNION ALL
  SELECT 'idx|' || indexdef FROM pg_indexes
   WHERE schemaname = 'public' AND tablename <> 'schema_migrations'
  UNION ALL
  SELECT 'con|' || c.relname || '|' || k.conname || '|' || pg_get_constraintdef(k.oid)
    FROM pg_constraint k JOIN pg_class c ON c.oid = k.conrelid
    JOIN pg_namespace n ON n.oid = c.relnamespace
   WHERE n.nspname = 'public' AND c.relname <> 'schema_migrations'
  UNION ALL
  SELECT 'trg|' || pg_get_triggerdef(t.oid)
    FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid
    JOIN pg_namespace n ON n.oid = c.relnamespace
   WHERE n.nspname = 'public' AND NOT t.tgisinternal
     AND c.relname <> 'schema_migrations'
  UNION ALL
  SELECT 'fn|' || pg_get_functiondef(p.oid)
    FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace
   WHERE n.nspname = 'public' AND p.prokind IN ('f', 'p')
     AND NOT EXISTS (SELECT 1 FROM pg_depend d
                      WHERE d.objid = p.oid AND d.deptype = 'e')
  UNION ALL
  SELECT 'view|' || c.relname || '|' || pg_get_viewdef(c.oid)
    FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
   WHERE n.nspname = 'public' AND c.relkind IN ('v', 'm')
  UNION ALL
  SELECT 'ext|' || extname FROM pg_extension
) s;
"""


def log(name):
    print(f"apply-migration-runtime: passed {name}")


def _base():
    import test_apply_migration_postgres as base
    return base


def _am():
    import apply_migration
    return apply_migration


def db_env(env, database):
    return {**env, "PGDATABASE": database}


def db_url(env, database):
    user = urllib.parse.quote(env["PGUSER"], safe="")
    password = urllib.parse.quote(env["PGPASSWORD"], safe="")
    return (f"postgresql://{user}:{password}@{env['PGHOST']}:{env['PGPORT']}"
            f"/{database}")


@contextlib.contextmanager
def fresh_database(env, name):
    base = _base()
    base.run_psql(env, f"CREATE DATABASE {name};")
    try:
        yield db_env(env, name), db_url(env, name)
    finally:
        base.run_psql(env, f"DROP DATABASE IF EXISTS {name} WITH (FORCE);")


class Files:

    def __init__(self, root, files, together=False):
        """One manifest per file, or with `together` one listing them all, for a case that records each file
        over the ones before it: the runner refuses a ledger holding rows its manifest does not list."""
        self.root = pathlib.Path(root)
        self.manifests = {}
        entries = {}
        for index, (name, body) in enumerate(files.items()):
            data = body if isinstance(body, bytes) else body.encode("utf-8")
            (self.root / name).write_bytes(data)
            entries[name] = (f'[[migration]]\nfile = "{name}"\ntarget = "app"\n'
                             f'sha256 = "{hashlib.sha256(data).hexdigest()}"\n')
            path = self.root / f"manifest-{index}.toml"
            path.write_text(entries[name], encoding="utf-8")
            self.manifests[name] = path
        if together:
            path = self.root / "manifest-all.toml"
            path.write_text("".join(entries[name] for name in sorted(entries)), encoding="utf-8")
            self.manifests = dict.fromkeys(self.manifests, path)
        self.manifest = next(iter(self.manifests.values()))

    def argv(self, name, database, record_only=False, manifest=None,
             applied_by="runtime-fixture"):
        argv = ["--file", str(self.root / name),
                "--manifest", str(manifest or self.manifests[name]),
                "--applied-by", applied_by, "--expect-database", database]
        if record_only:
            argv.append("--record-only")
        return argv


def inproc(url, argv, parent_env=None):
    out, err = io.StringIO(), io.StringIO()
    with mock.patch.dict(os.environ, {"DATABASE_URL": url, **(parent_env or {})}):
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            rc = _am().main(argv)
    return rc, out.getvalue(), err.getvalue()


def cli(url, argv, timeout=150):
    child = {k: v for k, v in os.environ.items()
             if k in ("PATH", "HOME", "LANG", "LC_ALL")}
    child["DATABASE_URL"] = url
    return subprocess.run(
        [sys.executable, str(pathlib.Path(_am().__file__)), *argv],
        env=child, text=True, capture_output=True, timeout=timeout)


def bootstrap(url, database):
    am = _am()
    am.psql(am.connection_env(url), am.ddl_sql(database), single_transaction=True)


def exists(env, regclass):
    return _base().scalar(
        env, f"SELECT to_regclass('{regclass}') IS NOT NULL;") == "t"


def receipts(env):
    return _base().scalar(
        env, "SELECT coalesce(string_agg(file || ':' || sha256, ',' ORDER BY file), '') "
             "FROM public.schema_migrations;")


def receipt_rows(env):
    return _base().scalar(
        env, "SELECT coalesce(string_agg(file || ':' || sha256 || ':' || "
             "applied_at::text || ':' || applied_by, ',' ORDER BY file), '') "
             "FROM public.schema_migrations;")


def count(env, table):
    return _base().scalar(env, f"SELECT count(*) FROM {table};")


class PsqlSpy:

    def __init__(self, real_run, lose_response_after=None):
        self.real_run = real_run
        self.calls = []
        self.lose_response_after = lose_response_after

    def __call__(self, args, **kwargs):
        if not (args and args[0] == "psql" and "--single-transaction" in args):
            return self.real_run(args, **kwargs)
        original = kwargs["input"]
        probed = {**kwargs, "input": PROBE + original}
        result = self.real_run(args, **probed)
        probe = [line for line in result.stdout.splitlines()
                 if line.startswith("PROBE|")]
        self.calls.append({
            "input": original, "rc": result.returncode, "stderr": result.stderr,
            "probe": probe[0].split("|") if probe else None,
        })
        if (self.lose_response_after and result.returncode == 0
                and self.lose_response_after in original):
            raise subprocess.TimeoutExpired(args, kwargs.get("timeout", 120))
        return result


@contextlib.contextmanager
def spying(lose_response_after=None):
    spy = PsqlSpy(subprocess.run, lose_response_after)
    with mock.patch.object(subprocess, "run", spy):
        yield spy


def assert_controlled(call, label):
    probe = call["probe"]
    assert probe is not None, f"{label}: backend probe produced no output"
    _tag, search_path, timeouts, scs = probe
    assert search_path.replace(" ", "") == CONTROLLED_SEARCH_PATH, \
        f"{label}: backend search_path {search_path!r}"
    assert timeouts == CONTROLLED_TIMEOUTS, f"{label}: backend timeouts {timeouts!r}"
    assert scs == "on", f"{label}: standard_conforming_strings {scs!r}"
    sql = call["input"]
    for name in ("current_database", "pg_advisory_xact_lock", "now"):
        assert f"pg_catalog.{name}(" in sql, f"{label}: unqualified {name}"
    if "CREATE TABLE IF NOT EXISTS public.schema_migrations" in sql:
        for name in ("pg_class", "pg_namespace", "pg_attribute",
                     "aclexplode", "format", "pg_get_userbyid"):
            assert f"pg_catalog.{name}" in sql, f"{label}: unqualified {name}"


def catalog_fingerprint(env):
    return _base().scalar(env, FINGERPRINT_SQL)


def mirror_seed(env):
    return _base().scalar(env, """
        SELECT coalesce(jsonb_agg(jsonb_build_array(
            id, last_packet, last_applied_at, lag_seconds) ORDER BY id)::text, '[]')
        FROM public.mb_import_state;""")


def raw_apply(env, path):
    result = subprocess.run(
        list(_base().ARGS), input=pathlib.Path(path).read_text(encoding="utf-8"),
        env={**env, "PGOPTIONS": "-c search_path=public,pg_catalog"},
        text=True, capture_output=True, timeout=120)
    assert result.returncode == 0, f"raw reference apply of {path.name} failed"


def assert_frozen_mirror(manifest):
    entries = _am().load_manifest(manifest)
    mirror = [e for e in entries if e["target"] == "mirror"]
    expected = [{"file": name, "sha256": sha, "target": "mirror"}
                for name, sha in MIRROR_FILES]
    assert mirror == expected, "repository mirror manifest entries changed"
    for name, sha in MIRROR_FILES:
        data = (manifest.parent / name).read_bytes()
        assert hashlib.sha256(data).hexdigest() == sha, f"{name} bytes changed"


def mirror_schema_pins():
    import importlib.util
    path = REPO_ROOT / "containers" / "mb-import" / "staging_replay_deploy.py"
    spec = importlib.util.spec_from_file_location("staging_replay_deploy", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.SCHEMA, module.MIRROR_SCHEMA, module.OBJECTS, module.MIRROR_OBJECTS


def case_mirror_manifest(env):
    assert_frozen_mirror(REAL_MANIFEST)
    schema_sql, pins, objects_sql, objects_pins = mirror_schema_pins()

    with fresh_database(env, "nntune_rt_mirror_ref") as (ref_env, _ref_url):
        for name, _sha in MIRROR_FILES:
            raw_apply(ref_env, REPO_ROOT / "migrations" / name)
        digest = _base().scalar(ref_env, "BEGIN READ ONLY; SET LOCAL search_path = pg_catalog; "
                                f"SELECT {schema_sql}; ROLLBACK;")
        assert digest == pins.get(MIRROR_FILES[-1][0]), "MIRROR_SCHEMA pin differs from the applied mirror"
        reference = catalog_fingerprint(ref_env)
        reference_seed = mirror_seed(ref_env)
    assert reference.rsplit(":", 1)[1] != "0", "empty reference catalog"
    assert reference_seed == '[[1, 0, null, null]]', "unexpected reference seed"

    with fresh_database(env, "nntune_rt_mirror") as (menv, url):
        database = "nntune_rt_mirror"
        for index, (name, sha) in enumerate(MIRROR_FILES, start=1):
            proc = cli(url, ["--file", str(REPO_ROOT / "migrations" / name),
                             "--manifest", str(REAL_MANIFEST),
                             "--applied-by", "runtime-mirror",
                             "--expect-database", database])
            assert proc.returncode == 0, f"{name}: apply rc {proc.returncode}"
            assert "recorded for runtime-mirror" in proc.stdout
            expected = ",".join(f"{n}:{s}" for n, s in MIRROR_FILES[:index])
            assert receipts(menv) == expected, f"ledger prefix after {name}"
            assert count(menv, "public.schema_migrations") == str(index)
            assert mirror_seed(menv) == reference_seed, f"seed parity after {name}"
            assert _base().scalar(menv, "BEGIN READ ONLY; SET LOCAL search_path = pg_catalog; "
                                  f"SELECT {objects_sql}; ROLLBACK;") == objects_pins.get(name), \
                f"MIRROR_OBJECTS pin differs from the objects after {name}"
            prefix_catalog = catalog_fingerprint(menv)
            prefix_rows = receipt_rows(menv)
            with tempfile.TemporaryDirectory() as tmp:
                fail = Files(tmp, {"0099_prefix_failure.sql": (
                    "BEGIN; CREATE TABLE prefix_failure (id int); "
                    "SELECT 1 / 0; COMMIT;")})
                rc, _, _ = inproc(
                    url, fail.argv("0099_prefix_failure.sql", database))
            assert rc == 1
            assert not exists(menv, "public.prefix_failure")
            assert receipt_rows(menv) == prefix_rows
            assert catalog_fingerprint(menv) == prefix_catalog
        assert catalog_fingerprint(menv) == reference, \
            "managed catalog differs from raw reference apply"
        before_rows = receipt_rows(menv)
        before_fp = catalog_fingerprint(menv)
        before_seed = _base().scalar(menv,
            "SELECT row_to_json(s)::text FROM public.mb_import_state s ORDER BY id;")
        for name, _sha in MIRROR_FILES:
            proc = cli(url, ["--file", str(REPO_ROOT / "migrations" / name),
                             "--manifest", str(REAL_MANIFEST),
                             "--applied-by", "runtime-mirror-again",
                             "--expect-database", database])
            assert proc.returncode == 0 and "already recorded" in proc.stdout, name
        assert receipt_rows(menv) == before_rows, "re-run changed the ledger"
        assert count(menv, "public.schema_migrations") == str(len(MIRROR_FILES))
        assert catalog_fingerprint(menv) == before_fp == reference
        assert mirror_seed(menv) == reference_seed, "re-run changed deterministic seed"
        assert _base().scalar(menv,
            "SELECT row_to_json(s)::text FROM public.mb_import_state s ORDER BY id;") \
            == before_seed, "re-run changed seed rows (including generated timestamp)"
    log("mirror-manifest-ordered-and-idempotent")


def case_concurrent(env):
    base = _base()
    body = ("CREATE TABLE race_effect (id int);\n"
            "SELECT pg_sleep(1.5);\n"
            "INSERT INTO race_effect VALUES (1);\n")
    with fresh_database(env, "nntune_rt_race") as (renv, url), \
            tempfile.TemporaryDirectory() as tmp:
        files = Files(tmp, {"0002_race.sql": body})
        argv = files.argv("0002_race.sql", "nntune_rt_race")
        with ThreadPoolExecutor(max_workers=4) as pool:
            procs = list(pool.map(lambda _i: cli(url, argv), range(4)))
        codes = [p.returncode for p in procs]
        assert codes == [0] * 4, codes
        assert sum("recorded for" in p.stdout for p in procs) == 1
        assert sum("already recorded; nothing applied" in p.stdout
                   for p in procs) == 3
        assert count(renv, "race_effect") == "1"
        assert base.scalar(renv, "SELECT count(*) FROM public.schema_migrations "
                                 "WHERE file = '0002_race.sql';") == "1"
    log("concurrent-same-file-one-effect-one-receipt")


def case_injected_failures(env):
    sql_fail = ("BEGIN;\nCREATE TABLE sqlfail_effect (id int);\n"
                "SELECT 1 / 0;\nCOMMIT;\n")
    trig_body = "CREATE TABLE trig_effect (id int);\n"
    with fresh_database(env, "nntune_rt_inject") as (ienv, url), \
            tempfile.TemporaryDirectory() as tmp:
        database = "nntune_rt_inject"
        files = Files(tmp, {"0002_sqlfail.sql": sql_fail,
                            "0003_trig.sql": trig_body})
        assert not exists(ienv, "public.schema_migrations")

        with spying() as spy:
            rc, _out, _err = inproc(url, files.argv("0002_sqlfail.sql", database))
        assert rc == 1
        assert [c["rc"] != 0 for c in spy.calls] == [False, True], spy.calls
        assert exists(ienv, "public.schema_migrations"), "transaction A not committed"
        assert count(ienv, "public.schema_migrations") == "0"
        assert not exists(ienv, "public.sqlfail_effect")

        _base().run_psql(ienv, """
            CREATE FUNCTION public.rt_block_receipt() RETURNS trigger
            LANGUAGE plpgsql AS $f$
            BEGIN RAISE EXCEPTION 'injected receipt failure'; END
            $f$;
            CREATE TRIGGER rt_block BEFORE INSERT ON public.schema_migrations
                FOR EACH ROW EXECUTE FUNCTION public.rt_block_receipt();""")
        with spying() as spy:
            rc, _out, _err = inproc(url, files.argv("0003_trig.sql", database))
        assert rc == 1
        assert [c["rc"] != 0 for c in spy.calls] == [False, True], spy.calls
        assert not exists(ienv, "public.trig_effect"), "effect survived receipt failure"
        assert count(ienv, "public.schema_migrations") == "0"

        _base().run_psql(ienv, "DROP TRIGGER rt_block ON public.schema_migrations;")
        rc, _out, _err = inproc(url, files.argv("0003_trig.sql", database))
        assert rc == 0
        assert exists(ienv, "public.trig_effect")
        assert count(ienv, "public.schema_migrations") == "1"
    log("injected-failures-roll-back-b-keep-a")


def case_controlled_session(env):
    body = "CREATE TABLE session_probe (id int);\n"
    hostile = {"PGOPTIONS": HOSTILE_PGOPTIONS}
    with fresh_database(env, "nntune_rt_session") as (senv, url), \
            tempfile.TemporaryDirectory() as tmp:
        database = "nntune_rt_session"
        files = Files(tmp, {"0002_probe.sql": body, "0003_probe.sql": body + "-- b\n",
                            "0004_probe.sql": "CREATE TABLE session_probe_cli (id int);\n"}, together=True)

        with spying() as spy:
            rc, _out, _err = inproc(url, files.argv("0002_probe.sql", database),
                                    parent_env=hostile)
        assert rc == 0 and len(spy.calls) == 2, (rc, len(spy.calls))
        for label, call in zip(("apply-A", "apply-B"), spy.calls):
            assert call["rc"] == 0
            assert_controlled(call, label)
        assert exists(senv, "public.session_probe")

        with spying() as spy:
            rc, _out, _err = inproc(
                url, files.argv("0003_probe.sql", database, record_only=True),
                parent_env=hostile)
        assert rc == 0 and len(spy.calls) == 2, (rc, len(spy.calls))
        for label, call in zip(("record-A", "record-B"), spy.calls):
            assert_controlled(call, label)
        assert "0003_probe.sql" in receipts(senv)

        with spying() as spy:
            rc, out, _err = inproc(url, files.argv("0002_probe.sql", database),
                                   parent_env=hostile)
        assert rc == 0 and "already recorded" in out
        assert len(spy.calls) == 2 and spy.calls[1]["rc"] != 0
        for label, call in zip(("noop-A", "noop-B"), spy.calls):
            assert_controlled(call, label)

        am = _am()
        direct = {**am.connection_env(url), "PGOPTIONS": HOSTILE_PGOPTIONS}
        sql, *_ = am.compose(files.root / "0002_probe.sql", files.manifest,
                             "runtime-fixture", expect_database=database)
        with spying() as spy:
            am.psql(direct, am.ddl_sql(database), single_transaction=True)
            try:
                am.psql(direct, sql, single_transaction=True)
            except am._AlreadyRecorded as recorded:
                assert recorded.same
            else:
                raise AssertionError("direct no-op did not find receipt")
        assert len(spy.calls) == 2
        for label, call in zip(("direct-A", "direct-B"), spy.calls):
            assert_controlled(call, label)

        child = {k: v for k, v in os.environ.items()
                 if k in ("PATH", "HOME", "LANG", "LC_ALL")}
        child.update({"DATABASE_URL": url, **hostile})
        proc = subprocess.run(
            [sys.executable, str(pathlib.Path(_am().__file__)),
             *files.argv("0004_probe.sql", database)],
            env=child, text=True, capture_output=True, timeout=150)
        assert proc.returncode == 0, proc.returncode
    log("controlled-session-settings-observed-in-backend")


def case_application_namespace(env):
    base = _base()
    database, role = "nntune_rt_namespace", "apply_rt_namespace_reader"
    with fresh_database(env, database) as (nenv, url), \
            tempfile.TemporaryDirectory() as tmp:
        base.run_psql(nenv, """
            CREATE TABLE public.namespace_calls (note pg_catalog.text);
            CREATE FUNCTION public.current_database() RETURNS pg_catalog.name
                LANGUAGE sql AS $$ SELECT 'application_fixture'::pg_catalog.name $$;
            CREATE FUNCTION public.now() RETURNS pg_catalog.timestamptz
                LANGUAGE sql AS $$ SELECT '2000-01-01Z'::pg_catalog.timestamptz $$;
            CREATE FUNCTION public.pg_advisory_xact_lock(pg_catalog.int8) RETURNS void
                LANGUAGE sql AS $$ SELECT pg_catalog.pg_sleep(0) $$;
            CREATE TABLE public.pg_class (
                oid pg_catalog.oid, relnamespace pg_catalog.oid, relname pg_catalog.name,
                relowner pg_catalog.oid, relacl pg_catalog.aclitem[]);
            CREATE TABLE public.pg_namespace (oid pg_catalog.oid, nspname pg_catalog.name);
            CREATE TABLE public.pg_attribute (
                attrelid pg_catalog.oid, attname pg_catalog.name, attnum pg_catalog.int2,
                attisdropped pg_catalog.bool, attacl pg_catalog.aclitem[]);
            CREATE DOMAIN public.text AS pg_catalog.text;
            CREATE DOMAIN public.timestamptz AS pg_catalog.timestamptz;
            CREATE TYPE public.record AS (note pg_catalog.text);
            CREATE FUNCTION public.namespace_equal(pg_catalog.text, pg_catalog.text)
                RETURNS pg_catalog.bool LANGUAGE plpgsql AS $$
                BEGIN
                    INSERT INTO public.namespace_calls VALUES ('equal');
                    RETURN $1 OPERATOR(pg_catalog.=) $2;
                END $$;
            CREATE OPERATOR public.= (
                LEFTARG = pg_catalog.text, RIGHTARG = pg_catalog.text,
                FUNCTION = public.namespace_equal);
        """)
        assert base.scalar(nenv, """
            SET search_path = public,pg_catalog;
            SELECT current_database();""") == "application_fixture"
        assert base.scalar(nenv, """
            BEGIN;
            SET LOCAL search_path = public,pg_catalog;
            SELECT 'a'::pg_catalog.text = 'a'::pg_catalog.text;
            SELECT pg_catalog.count(*) FROM public.namespace_calls;
            ROLLBACK;""") == "t\n1"
        assert count(nenv, "public.namespace_calls") == "0"
        files = Files(tmp, {
            "0002_namespace.sql": (
                "CREATE TABLE public.namespace_effect (held pg_catalog.bool);\n"
                "INSERT INTO public.namespace_effect SELECT EXISTS (\n"
                "  SELECT 1 FROM pg_catalog.pg_locks\n"
                "  WHERE locktype OPERATOR(pg_catalog.=) 'advisory' AND granted\n"
                "    AND objid = 7271901 AND pid = pg_catalog.pg_backend_pid());\n"),
            "0003_namespace.sql": (
                "CREATE TABLE public.namespace_recorded (id pg_catalog.int4);\n"
                "INSERT INTO public.namespace_recorded VALUES (7);\n"),
        }, together=True)
        hostile = {"PGOPTIONS": HOSTILE_PGOPTIONS}
        with spying() as spy:
            rc, out, _err = inproc(
                url, files.argv("0002_namespace.sql", database), parent_env=hostile)
        assert rc == 0 and "recorded for" in out, "namespace normal apply failed"
        assert len(spy.calls) == 2
        for label, call in zip(("namespace-apply-A", "namespace-apply-B"), spy.calls):
            assert call["rc"] == 0
            assert_controlled(call, label)
        assert base.scalar(nenv, "SELECT held FROM public.namespace_effect;") == "t"
        assert base.scalar(nenv, """
            SELECT pg_catalog.string_agg(a.attname || ':' || a.atttypid::pg_catalog.text,
                                         ',' ORDER BY a.attname)
            FROM pg_catalog.pg_attribute a
            WHERE a.attrelid = 'public.schema_migrations'::pg_catalog.regclass
              AND a.attnum > 0 AND NOT a.attisdropped;""") == (
                  "applied_at:1184,applied_by:25,file:25,sha256:25")
        assert base.scalar(nenv, """
            SELECT pg_catalog.bool_and(applied_at > '2000-01-02Z'::pg_catalog.timestamptz)
            FROM public.schema_migrations;""") == "t"

        raw_apply(nenv, files.root / "0003_namespace.sql")
        base.run_psql(env, f"CREATE ROLE {role};")
        try:
            for name, record_only, already in (
                    ("0003_namespace.sql", True, False),
                    ("0002_namespace.sql", False, True),
                    ("0003_namespace.sql", True, True)):
                base.run_psql(nenv, f"""
                    GRANT SELECT, INSERT ON public.schema_migrations TO {role};
                    GRANT SELECT (file), UPDATE (sha256)
                        ON public.schema_migrations TO {role};""")
                before = receipt_rows(nenv)
                with spying() as spy:
                    rc, out, _err = inproc(
                        url, files.argv(name, database, record_only=record_only),
                        parent_env=hostile)
                assert rc == 0, "namespace record/no-op apply failed"
                assert len(spy.calls) == 2 and spy.calls[0]["rc"] == 0
                assert (spy.calls[1]["rc"] != 0) == already
                if already:
                    assert "already recorded" in out
                    assert receipt_rows(nenv) == before
                for label, call in zip(("namespace-record-A", "namespace-record-B"),
                                       spy.calls):
                    assert_controlled(call, label)
                assert base.scalar(nenv, f"""
                    SELECT pg_catalog.has_table_privilege('{role}',
                        'public.schema_migrations', 'SELECT')
                       AND pg_catalog.has_column_privilege('{role}',
                        'public.schema_migrations', 'file', 'SELECT');""") == "t"
                base.assert_psql_fails(nenv, f"""
                    SET ROLE {role};
                    INSERT INTO public.schema_migrations (file, sha256, applied_by)
                    VALUES ('0099_no_write.sql', '{'a' * 64}', 'fixture');""")
                base.assert_psql_fails(nenv, f"""
                    SET ROLE {role};
                    UPDATE public.schema_migrations SET sha256 = '{'b' * 64}';""")
                assert count(nenv, "public.namespace_effect") == "1"
                assert base.scalar(nenv, "SELECT id FROM public.namespace_recorded;") == "7"
                assert count(nenv, "public.schema_migrations") == "2"
                assert count(nenv, "public.namespace_calls") == "0"
            for name in files.manifests:
                sha = hashlib.sha256((files.root / name).read_bytes()).hexdigest()
                assert base.scalar(nenv, f"SELECT sha256 FROM public.schema_migrations "
                                        f"WHERE file = '{name}';") == sha
        finally:
            base.run_psql(nenv, f"DROP OWNED BY {role};")
            base.run_psql(env, f"DROP ROLE {role};")
    log("application-namespace-independent-runner-paths")


def case_wrong_expected_database(env):
    am = _am()
    body = "CREATE TABLE wrongdb_effect (id int);\n"
    other = "nntune_rt_not_this_one"
    with fresh_database(env, "nntune_rt_wrongdb") as (wenv, url), \
            tempfile.TemporaryDirectory() as tmp:
        files = Files(tmp, {"0002_wrongdb.sql": body})
        child = am.connection_env(url)

        try:
            am.psql(child, am.ddl_sql(other), single_transaction=True)
        except am.ApplyError as exc:
            assert "does not match --expect-database" in str(exc), exc
        else:
            raise AssertionError("wrong-database DDL step was accepted")
        assert not exists(wenv, "public.schema_migrations")

        bootstrap(url, "nntune_rt_wrongdb")
        for record_only in (False, True):
            sql, *_ = am.compose(
                files.root / "0002_wrongdb.sql", files.manifest, "runtime-fixture",
                record_only=record_only, expect_database=other)
            try:
                am.psql(child, sql, single_transaction=True)
            except am.ApplyError as exc:
                assert "does not match --expect-database" in str(exc), exc
            else:
                raise AssertionError("wrong-database guarded apply was accepted")
        assert not exists(wenv, "public.wrongdb_effect")
        assert count(wenv, "public.schema_migrations") == "0"
    log("wrong-expected-database-refused-in-transaction")


def case_timeout_and_unknown_commit(env):
    base = _base()
    timeout_body = ("CREATE TABLE timeout_effect (id int);\n"
                    "SELECT pg_sleep(5);\n")
    lost_body = "CREATE TABLE lost_effect (id int);\n"
    conflict_body = "CREATE TABLE conflict_effect (id int);\n"
    with fresh_database(env, "nntune_rt_recon") as (renv, url), \
            tempfile.TemporaryDirectory() as tmp:
        database = "nntune_rt_recon"
        files = Files(tmp, {"0002_timeout.sql": timeout_body,
                            "0003_lost.sql": lost_body,
                            "0004_conflict.sql": conflict_body})

        am = _am()
        short = am.SESSION_OPTIONS.replace(
            "statement_timeout=90000", "statement_timeout=300")
        assert short != am.SESSION_OPTIONS
        started = time.monotonic()
        with mock.patch.object(am, "SESSION_OPTIONS", short), spying() as spy:
            rc, _out, _err = inproc(url, files.argv("0002_timeout.sql", database))
        assert rc == 1 and time.monotonic() - started < 60
        assert [c["rc"] != 0 for c in spy.calls] == [False, True], spy.calls
        assert spy.calls[1]["probe"][2].split(",")[2] == "300", spy.calls[1]["probe"]
        assert not exists(renv, "public.timeout_effect")
        assert count(renv, "public.schema_migrations") == "0"

        with spying(lose_response_after="CREATE TABLE lost_effect") as spy:
            rc, _out, err = inproc(url, files.argv("0003_lost.sql", database))
        assert rc == 1, rc
        assert "reconcile" in err and "outcome may be unknown" in err, err
        assert spy.calls and spy.calls[-1]["rc"] == 0, "commit did not happen"
        assert exists(renv, "public.lost_effect")
        assert count(renv, "public.schema_migrations") == "1"
        committed = receipt_rows(renv)
        rc, out, _err = inproc(url, files.argv("0003_lost.sql", database))
        assert rc == 0 and "already recorded" in out
        assert receipt_rows(renv) == committed
        assert count(renv, "public.schema_migrations") == "1"

        base.run_psql(renv, "INSERT INTO public.schema_migrations "
                            "(file, sha256, applied_by) VALUES "
                            f"('0004_conflict.sql', '{'a' * 64}', 'pre-existing');")
        holder = subprocess.Popen(
            [*base.ARGS, "-c",
             f"SELECT pg_advisory_lock({ADVISORY_KEY}), pg_sleep(3);"],
            env=renv, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            for _ in range(50):
                held = base.scalar(
                    renv, "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' "
                          f"AND granted AND objid = {ADVISORY_KEY};")
                if held != "0":
                    break
                time.sleep(0.1)
            else:
                raise AssertionError("lock holder never acquired the lock")
            started = time.monotonic()
            rc, _out, _err = inproc(url, files.argv("0004_conflict.sql", database))
            waited = time.monotonic() - started
        finally:
            holder.wait(timeout=30)
        assert rc == 1
        assert waited >= 1.0, f"apply did not wait for the held lock ({waited:.2f}s)"
        assert base.scalar(
            renv, "SELECT sha256 || applied_by FROM public.schema_migrations "
                  "WHERE file = '0004_conflict.sql';") == "a" * 64 + "pre-existing"
        assert not exists(renv, "public.conflict_effect")
    log("timeout-unknown-commit-and-conflict-reconciliation")


def case_wrappers(env):
    base = _base()
    safe = {
        "0001_quoted.sql": (
            'BEGIN; CREATE TABLE "COMMIT;" ("BEGIN" text);\n'
            '/* outer /* ROLLBACK; */ nested */\n'
            'INSERT INTO "COMMIT;" VALUES (E\'it\\\'s COMMIT;\'); COMMIT;'),
        "0002_plain.sql": "-- header\nBEGIN;\nCREATE TABLE w_plain (id int);\nCOMMIT;\n",
        "0003_hidden.sql": (
            "-- header mentions COMMIT; and ROLLBACK;\n"
            "BEGIN;\n"
            "CREATE TABLE w_hidden (note text DEFAULT 'COMMIT;');\n"
            "/* ROLLBACK; BEGIN; */\n"
            "INSERT INTO w_hidden VALUES ('it''s COMMIT; here');\n"
            "DO $body$\nBEGIN\n    PERFORM 1;\nEND\n$body$;\n"
            "DO $$ BEGIN PERFORM 'COMMIT;'; END $$;\n"
            "-- COMMIT;\n"
            "COMMIT;\n"
            "-- trailing note\n"),
    }
    rejected = {
        "0010_trailing.sql": "BEGIN;\nCREATE TABLE r_trailing (id int);\nCOMMIT;\n"
                             "CREATE TABLE r_after (id int);\n",
        "0011_two.sql": "BEGIN;\nCREATE TABLE r_two_a (id int);\nCOMMIT;\n"
                        "BEGIN;\nCREATE TABLE r_two_b (id int);\nCOMMIT;\n",
        "0012_rollback.sql": "BEGIN;\nCREATE TABLE r_rb (id int);\nROLLBACK;\n",
        "0013_nested.sql": "BEGIN;\nBEGIN;\nCREATE TABLE r_nested (id int);\n"
                           "COMMIT;\nCOMMIT;\n",
        "0014_nocommit.sql": "BEGIN;\nCREATE TABLE r_nocommit (id int);\n",
        "0015_nobegin.sql": "CREATE TABLE r_nobegin (id int);\nCOMMIT;\n",
        "0016_start.sql": "START TRANSACTION;\nCREATE TABLE r_start (id int);\nCOMMIT;\n",
        "0017_isolation.sql": "BEGIN ISOLATION LEVEL SERIALIZABLE;\n"
                              "CREATE TABLE r_iso (id int);\nCOMMIT;\n",
        "0018_midcommit.sql": "BEGIN;\nCREATE TABLE r_mid_a (id int);\nCOMMIT;\n"
                              "COMMIT;\n",
        "0019_meta.sql": "BEGIN;\nCREATE TABLE r_meta (id int);\n\\echo benign\nCOMMIT;\n",
        "0020_midbegin.sql": "CREATE TABLE r_midbegin (id int);\nBEGIN;\nCOMMIT;\n",
    }
    with fresh_database(env, "nntune_rt_wrap") as (wenv, url), \
            tempfile.TemporaryDirectory() as tmp:
        database = "nntune_rt_wrap"
        files = Files(tmp, {**rejected, **safe}, together=True)

        for name in rejected:
            rc, _out, _err = inproc(url, files.argv(name, database))
            assert rc == 1, f"{name} was accepted"
        assert not exists(wenv, "public.schema_migrations"), \
            "a rejected wrapper reached the database"
        assert base.scalar(
            wenv, "SELECT count(*) FROM pg_class c JOIN pg_namespace n "
                  "ON n.oid = c.relnamespace WHERE n.nspname = 'public' "
                  "AND c.relname LIKE 'r\\_%';") == "0"

        for name, body in safe.items():
            rc, out, _err = inproc(url, files.argv(name, database))
            assert rc == 0 and "recorded for" in out, name
            sha = hashlib.sha256(body.encode()).hexdigest()
            assert base.scalar(
                wenv, f"SELECT sha256 FROM public.schema_migrations "
                      f"WHERE file = '{name}';") == sha
        assert exists(wenv, "public.w_plain") and exists(wenv, "public.w_hidden")
        assert count(wenv, "public.w_hidden") == "1"
        assert base.scalar(wenv, "SELECT note FROM public.w_hidden;") \
            == "it's COMMIT; here"
        assert count(wenv, "public.schema_migrations") == str(len(safe))

        for name in rejected:
            rc, _out, _err = inproc(
                url, files.argv(name, database, record_only=True))
            assert rc == 1, f"{name} was accepted by --record-only"
        assert count(wenv, "public.schema_migrations") == str(len(safe))
    log("outer-transaction-wrapper-cases")


def case_noop_acl(env):
    base = _base()
    role = "apply_rt_acl_role"
    with fresh_database(env, "nntune_rt_acl") as (aenv, url), \
            tempfile.TemporaryDirectory() as tmp:
        database = "nntune_rt_acl"
        files = Files(tmp, {"0002_acl.sql": "CREATE TABLE acl_effect (id int);\n"})
        argv = files.argv("0002_acl.sql", database)
        rc, _out, _err = inproc(url, argv)
        assert rc == 0
        base.run_psql(env, f"CREATE ROLE {role};")
        try:
            base.run_psql(aenv, f"""
                GRANT SELECT, INSERT, TRIGGER ON public.schema_migrations TO {role};
                GRANT SELECT (file), INSERT (applied_by), UPDATE (sha256)
                    ON public.schema_migrations TO {role};""")
            before = receipt_rows(aenv)
            rc, out, _err = inproc(url, argv)
            assert rc == 0 and "already recorded" in out
            assert receipt_rows(aenv) == before
            table_privs = base.scalar(aenv, f"""
                SELECT string_agg(a.privilege_type, ',' ORDER BY a.privilege_type)
                FROM pg_class c CROSS JOIN aclexplode(c.relacl) a
                WHERE c.oid = to_regclass('public.schema_migrations')
                  AND a.grantee = '{role}'::regrole;""")
            assert table_privs == "SELECT", table_privs
            column_privs = base.scalar(aenv, f"""
                SELECT string_agg(DISTINCT a.privilege_type, ',')
                FROM pg_attribute t CROSS JOIN aclexplode(t.attacl) a
                WHERE t.attrelid = to_regclass('public.schema_migrations')
                  AND a.grantee = '{role}'::regrole;""")
            assert column_privs == "SELECT", column_privs
        finally:
            with contextlib.suppress(RuntimeError):
                base.run_psql(aenv, f"DROP OWNED BY {role};")
            base.run_psql(env, f"DROP ROLE IF EXISTS {role};")
    log("noop-rerun-pins-write-grants-keeps-reads")


def case_history_from_another_line(env):
    """A recorded row the manifest does not list stops the write under the runner's lock, even a retry's; a listed
    row of the other target does not."""
    first, second = [e["file"] for e in _am().load_manifest(REAL_MANIFEST) if e["target"] == "app"][:2]
    database = "nntune_rt_lines"
    with fresh_database(env, database) as (lenv, url):
        def apply(name, by="line-a"):
            return cli(url, ["--file", str(REPO_ROOT / "migrations" / name), "--manifest", str(REAL_MANIFEST),
                             "--applied-by", by, "--expect-database", database])

        assert apply(first).returncode == 0
        _base().run_psql(lenv, "INSERT INTO public.schema_migrations (file, sha256, applied_by) VALUES "
                               f"('{MIRROR_FILES[0][0]}', '{MIRROR_FILES[0][1]}', 'mirror'), "
                               f"('0003_another_line.sql', '{'0' * 64}', 'another line');")
        before = receipt_rows(lenv), catalog_fingerprint(lenv)
        for name in (second, first):
            proc = apply(name)
            assert proc.returncode == 1 and "conflicts with the manifest" in proc.stderr, (name, proc.stderr)
            assert (receipt_rows(lenv), catalog_fingerprint(lenv)) == before, name
        _base().run_psql(lenv, "DELETE FROM public.schema_migrations WHERE file = '0003_another_line.sql';")
        assert apply(second).returncode == 0
        assert "already recorded" in apply(second, "retry").stdout
    log("history-from-another-line-stops-the-write")


def app_schema_pins():
    import migration_history
    import staging_app_schema

    pins = pathlib.Path(staging_app_schema.__file__).with_name(staging_app_schema.PINS)
    return migration_history.decode_json(pins.read_text())


def case_app_schema_pins(env):
    import staging_app_schema

    pinned = app_schema_pins()
    with fresh_database(env, "nntune_rt_app_pins") as (_penv, url):
        made = staging_app_schema.generate(REAL_MANIFEST, _am().connection_env(url), "nntune_rt_app_pins")
    assert made == pinned, ("staging_app_schema.json is not a clean install's schema; regenerate it with "
                            "staging_app_schema.py on an empty PostgreSQL 18 database (see its docstring)")
    log("app-schema-pins-match-a-clean-install")


def case_staging_write_rechecks(env):
    """The staging CLI's write re-checks, under the runner's lock, what another session committed while it waited: a
    later app migration's row, or a change to the recorded prefix's schema, refuses that write, as does a session that
    does not hold the install lock. The install then runs on its one connection to the pinned final state."""
    import staging_app_schema
    import staging_apply
    from staging_api_schema_gate import load_expected

    expected = load_expected(REAL_MANIFEST)
    files = [file for file, _sha, _aliases in expected]
    position = {file: index for index, file in enumerate(files)}
    pins = app_schema_pins()
    database, key = "nntune_rt_staging", _am().ADVISORY_LOCK_KEY
    waiters = ("SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND classid = 0 "
               f"AND objid = {key} AND objsubid = 1 AND NOT granted;")
    with fresh_database(env, database) as (senv, url), tempfile.TemporaryDirectory() as tmp:
        def install(last):
            done, err = [], io.StringIO()
            session = staging_apply.Session(_am().connection_env(url))
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(err):
                try:
                    session.run(staging_apply.ADMIT_SQL)
                    staging_apply.install(session, files[:position[last] + 1], expected, position, pins, REPO_ROOT,
                                          "runtime", database, str(pathlib.Path(tmp) / "progress"), done)
                except staging_apply.StagingApplyError as exc:
                    return done, f"{exc}; {err.getvalue()}"
                finally:
                    session.close()
            return done, ""

        def meanwhile(change):
            """Install the next file while another session holds the runner's lock, commits `change` and lets go."""
            gate = subprocess.Popen(_base().ARGS, stdin=subprocess.PIPE, text=True, env=senv)
            gate.stdin.write(f"SELECT pg_advisory_lock({key});\n")
            gate.stdin.flush()
            with ThreadPoolExecutor(max_workers=1) as pool:
                deadline = time.monotonic() + 60
                while _base().scalar(senv, f"SELECT count(*) FROM pg_locks WHERE objid = {key} AND granted;") != "1":
                    assert time.monotonic() < deadline, "the gate never took the runner's lock"
                    time.sleep(0.05)
                result = pool.submit(install, files[3])
                while _base().scalar(senv, waiters) == "0":
                    assert time.monotonic() < deadline, "the install never waited on the runner's lock"
                    time.sleep(0.05)
                gate.stdin.write(f"{change}\nSELECT pg_advisory_unlock({key});\n")
                gate.stdin.close()
                assert gate.wait(timeout=60) == 0
                return result.result(timeout=120)

        assert install(files[2]) == (files[:3], "")
        # The next file's write, run on a session that does not hold the install lock, refuses and writes nothing.
        sql, *_ = _am().compose(REPO_ROOT / "migrations" / files[3], REAL_MANIFEST, "runtime", expect_database=database,
                                precondition=staging_apply.write_precondition(expected, pins, 3))
        unlocked = subprocess.run(_base().ARGS, input=f"BEGIN;\n{sql}COMMIT;", env=_am().connection_env(url), text=True,
                                  capture_output=True, timeout=60)
        assert unlocked.returncode != 0 and staging_apply.LOCK_LOST in unlocked.stderr, unlocked.stderr[-300:]
        later = expected[4]
        done, refusal = meanwhile("INSERT INTO public.schema_migrations (file, sha256, applied_by) "
                                  f"VALUES ('{later[0]}', '{later[1]}', 'another writer');")
        assert not done and "a later app migration was recorded while it waited" in refusal, refusal
        _base().run_psql(senv, f"DELETE FROM public.schema_migrations WHERE file = '{later[0]}';")
        done, refusal = meanwhile("ALTER TABLE public.users ADD COLUMN runtime_extra int;")
        assert not done and "the schema changed while" in refusal and "table public.users" in refusal, refusal
        _base().run_psql(senv, "ALTER TABLE public.users DROP COLUMN runtime_extra;")
        assert _base().recorded_files(senv) == ",".join(sorted(files[:3])), "nothing was written over either change"
        done, refusal = install(files[-1])
        assert done == files[3:] and not refusal, refusal
        assert not staging_app_schema.drift(pins, len(files), staging_app_schema.read(_am().connection_env(url)))
    log("staging-write-rechecks-what-commits-while-it-waits")


def run(env, test_env):
    assert test_env.get("PGDATABASE") != env.get("PGDATABASE")
    for case in (case_history_from_another_line, case_app_schema_pins, case_staging_write_rechecks,
                 case_mirror_manifest, case_concurrent,
                 case_injected_failures,
                 case_controlled_session, case_application_namespace,
                 case_wrong_expected_database,
                 case_timeout_and_unknown_commit, case_wrappers, case_noop_acl):
        case(env)


if __name__ == "__main__":
    raise SystemExit("run via test_apply_migration_postgres.py")
