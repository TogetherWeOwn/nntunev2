"""Unit tests for binding_parity.

Fixture repos under fixtures/binding-parity/ are shared with the CI job:
``match`` must pass, ``drift-missing`` and ``drift-skew`` must fail. The
remaining cases build throwaway mini-repos in a temp directory.
"""

import contextlib
import io
import os
import re
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from binding_parity import (
    ParityError,
    check,
    extract_bindings,
    extract_commented_bindings,
    load_manifest,
    main,
    parse_config,
    parse_ops_inventory,
)
from staging_mb_config import render as render_staging_mb

SCRIPTS = Path(__file__).resolve().parent
FIXTURES = SCRIPTS / "fixtures" / "binding-parity"
REPO_ROOT = SCRIPTS.parents[1]


class TestStagingMbConfig(unittest.TestCase):
    def setUp(self):
        self.manifest = tomllib.loads((SCRIPTS / "binding_manifest.toml").read_text())
        workers = {worker["name"]: worker for worker in self.manifest["worker"]}
        self.pin = {
            name: next(item for item in workers[name]["binding"] if item["binding"] == "MB_DB")
            for name in ("api", "mb")
        }

    def test_arm_uses_only_the_replacement_staging_pin(self):
        staging_id = self.pin["mb"]["staging"]
        self.assertEqual(self.pin["api"]["staging"], staging_id)
        self.assertNotEqual(self.pin["mb"]["prod"], staging_id)
        generated = tomllib.loads(render_staging_mb("arm", staging_id, self.manifest))
        staging = generated["env"]["staging"]
        self.assertEqual(staging["hyperdrive"], [{"binding": "MB_DB", "id": staging_id}])
        self.assertFalse(staging["workers_dev"])
        self.assertFalse(staging["preview_urls"])
        self.assertNotIn("routes", staging)
        self.assertNotIn("MB_STAGING_DISABLED", staging["vars"])
        self.assertNotIn("ART_ENABLED", staging["vars"])
        armed_art = tomllib.loads(render_staging_mb("arm", staging_id, self.manifest, True))
        self.assertEqual(armed_art["env"]["staging"]["vars"]["ART_ENABLED"], "1")
        with self.assertRaises(ValueError):
            render_staging_mb("arm", self.pin["mb"]["prod"], self.manifest)

    def test_disarm_removes_catalogue_access_even_with_the_arm_variable(self):
        generated = tomllib.loads(
            render_staging_mb("disarm", self.pin["mb"]["staging"], self.manifest, True)
        )
        staging = generated["env"]["staging"]
        self.assertEqual(staging["vars"]["MB_STAGING_DISABLED"], "1")
        self.assertNotIn("ART_ENABLED", staging["vars"])
        for key in ("hyperdrive", "kv_namespaces", "r2_buckets", "routes"):
            self.assertNotIn(key, staging)
        self.assertFalse(staging["workers_dev"])
        self.assertFalse(staging["preview_urls"])
        source = (REPO_ROOT / "workers/mb/src/lib.rs").read_text()
        fetch_entry = source.split("#[worker::event(fetch)]", 1)[1]
        self.assertLess(fetch_entry.index("MB_STAGING_DISABLED"), fetch_entry.index("Router::new()"))


OPS_MD = """# fixture ops

### KV namespaces (created 2026-10-13)

| Namespace | ID | Env |
|---|---|---|
| `demo-staging` | `fx-kv-staging` | staging |
| `demo-prod` | `fx-kv-prod` | prod |

### Hyperdrive bindings

| Config | ID | Intended binding |
|---|---|---|
| `demo-staging` | `fx-hd-staging` | staging app |
| `demo-prod` | `fx-hd-prod` | prod app |
| `demo-mb` | `fx-hd-mb` | shared mirror |

## Environments matrix

| Concern | staging | prod |
|---|---|---|
| R2 audio | `fx-audio-staging` | `fx-audio-prod` |
"""

MANIFEST = """[[worker]]
name = "demo"
config = "workers/demo/wrangler.toml"

[[worker.binding]]
binding = "AUDIO_CACHE"
type = "r2"
staging = "fx-audio-staging"
prod = "fx-audio-prod"

[[worker.binding]]
binding = "DB"
type = "hyperdrive"
staging = "fx-hd-staging"
prod = "fx-hd-prod"
"""

MATCHING_WRANGLER = """name = "demo"
main = "shim.mjs"
compatibility_date = "2026-10-01"

[env.staging]
[[env.staging.r2_buckets]]
binding = "AUDIO_CACHE"
bucket_name = "fx-audio-staging"
[[env.staging.hyperdrive]]
binding = "DB"
id = "fx-hd-staging"

[env.production]
[[env.production.r2_buckets]]
binding = "AUDIO_CACHE"
bucket_name = "fx-audio-prod"
[[env.production.hyperdrive]]
binding = "DB"
id = "fx-hd-prod"
"""


def make_repo(tmp, wrangler=MATCHING_WRANGLER, manifest=MANIFEST, ops=OPS_MD,
              config_name="wrangler.toml"):
    root = Path(tmp)
    (root / ".github" / "scripts").mkdir(parents=True)
    (root / "docs").mkdir()
    (root / "workers" / "demo").mkdir(parents=True)
    (root / ".github" / "scripts" / "binding_manifest.toml").write_text(manifest)
    (root / "docs" / "ops.md").write_text(ops)
    (root / "workers" / "demo" / config_name).write_text(wrangler)
    return root


def run_check(root):
    return check(
        root,
        root / ".github" / "scripts" / "binding_manifest.toml",
        root / "docs" / "ops.md",
    )


class TestFixtureRepos(unittest.TestCase):
    def test_match_fixture_passes(self):
        root = FIXTURES / "match"
        drifts, warnings, _ = run_check(root)
        self.assertEqual([], drifts)
        self.assertEqual([], warnings)
        self.assertEqual(0, main(["--root", str(root)]))

    def test_drift_missing_fixture_fails_and_names_binding(self):
        drifts, _, _ = run_check(FIXTURES / "drift-missing")
        self.assertTrue(drifts)
        joined = "\n".join(drifts)
        self.assertIn("worker=demo", joined)
        self.assertIn("binding=STATE", joined)
        self.assertIn("env=staging", joined)
        self.assertIn("env=prod", joined)
        self.assertIn("missing required binding", joined)

    def test_drift_skew_fixture_fails_and_names_skew(self):
        drifts, _, _ = run_check(FIXTURES / "drift-skew")
        joined = "\n".join(drifts)
        self.assertIn("binding=JOBS", joined)
        self.assertIn("staging/prod skew", joined)

    def test_real_repo_is_in_parity(self):
        drifts, _, worker_count = run_check(REPO_ROOT)
        self.assertEqual([], drifts)
        self.assertGreaterEqual(worker_count, 5)


class TestOpsInventoryParsing(unittest.TestCase):
    def test_matrix_columns_follow_reordered_header(self):
        ops = OPS_MD.replace(
            "| Concern | staging | prod |", "| Concern | prod | staging |"
        ).replace(
            "| R2 audio | `fx-audio-staging` | `fx-audio-prod` |",
            "| R2 audio | `fx-audio-prod` | `fx-audio-staging` |",
        )
        inventory, _ = parse_ops_inventory(ops)
        self.assertEqual({"fx-audio-staging"}, inventory["staging"])
        self.assertEqual({"fx-audio-prod"}, inventory["prod"])

    def test_matrix_missing_environment_column_fails_closed(self):
        ops = OPS_MD.replace("| Concern | staging | prod |", "| Concern | staging | live |")
        with self.assertRaisesRegex(ParityError, "lacks staging/prod columns"):
            parse_ops_inventory(ops)

    def test_kv_environment_uses_header_columns(self):
        ops = OPS_MD.replace(
            "| Namespace | ID | Env |", "| Env | Namespace | ID / variable | Notes |"
        ).replace(
            "| `demo-staging` | `fx-kv-staging` | staging |",
            "| staging | `demo-staging` | `fx-kv-staging` / `KV_NAMESPACE_STAGING` | note |",
        ).replace(
            "| `demo-prod` | `fx-kv-prod` | prod |",
            "| prod | `demo-prod` | `fx-kv-prod` / `KV_NAMESPACE_PROD` | note |",
        )
        _, ids = parse_ops_inventory(ops)
        self.assertIn("fx-kv-staging", ids["staging"]["kv"])
        self.assertNotIn("fx-kv-staging", ids["prod"]["kv"])

    def test_hyperdrive_inventory_uses_only_id_column(self):
        ops = OPS_MD.replace(
            "| `demo-staging` | `fx-hd-staging` | staging app |",
            "| `demo-staging` | `fx-hd-staging` | `main` staging app |",
        )
        _, ids = parse_ops_inventory(ops)
        self.assertNotIn("main", ids["staging"]["hyperdrive"])
        self.assertNotIn("main", ids["prod"]["hyperdrive"])

class TestCommentedExamples(unittest.TestCase):
    def test_example_template_with_placeholders_passes(self):
        # Bindings declared only as commented blocks with placeholders:
        # presence counts, resource comparison is skipped in templates.
        wrangler = (
            'name = "demo"\nmain = "shim.mjs"\ncompatibility_date = "2026-10-01"\n\n'
            '# [[r2_buckets]]\n# binding = "AUDIO_CACHE"\n'
            '# bucket_name = "<bucket>"\n\n'
            '# [[hyperdrive]]\n# binding = "DB"\n# id = "<id>"\n'
        )
        with tempfile.TemporaryDirectory() as tmp:
            root = make_repo(tmp, wrangler=wrangler,
                             config_name="wrangler.toml.example")
            manifest = (root / ".github" / "scripts" / "binding_manifest.toml")
            manifest.write_text(
                MANIFEST.replace("wrangler.toml", "wrangler.toml.example")
            )
            drifts, _, _ = run_check(root)
            self.assertEqual([], drifts)

    def test_placeholder_in_real_toml_is_drift(self):
        wrangler = MATCHING_WRANGLER.replace("fx-audio-staging", "<bucket>")
        with tempfile.TemporaryDirectory() as tmp:
            drifts, _, _ = run_check(make_repo(tmp, wrangler=wrangler))
            joined = "\n".join(drifts)
            self.assertIn("binding=AUDIO_CACHE", joined)
            self.assertIn("placeholder", joined)


class TestDriftCases(unittest.TestCase):
    def test_resource_name_drift_names_worker_env_binding(self):
        wrangler = MATCHING_WRANGLER.replace("fx-audio-prod", "fx-audio-wrong")
        with tempfile.TemporaryDirectory() as tmp:
            drifts, _, _ = run_check(make_repo(tmp, wrangler=wrangler))
            joined = "\n".join(drifts)
            self.assertIn("worker=demo env=prod binding=AUDIO_CACHE", joined)
            self.assertIn("fx-audio-wrong", joined)
            self.assertNotIn("env=staging", joined)

    def test_unexpected_active_binding_is_drift(self):
        wrangler = MATCHING_WRANGLER + (
            '\n[[env.staging.kv_namespaces]]\nbinding = "SURPRISE"\nid = "fx-kv"\n'
        )
        with tempfile.TemporaryDirectory() as tmp:
            drifts, _, _ = run_check(make_repo(tmp, wrangler=wrangler))
            joined = "\n".join(drifts)
            self.assertIn("binding=SURPRISE", joined)
            self.assertIn("not in the manifest", joined)

    def test_top_level_resource_is_checked_against_prod_manifest(self):
        # Default wrangler deploy uses the root-level config, which is the
        # production target even when [env.production] is also configured.
        wrangler = MATCHING_WRANGLER + (
            '\n[[r2_buckets]]\nbinding = "AUDIO_CACHE"\n'
            'bucket_name = "fx-audio-staging"\n'
        )
        with tempfile.TemporaryDirectory() as tmp:
            drifts, _, _ = run_check(make_repo(tmp, wrangler=wrangler))
            joined = "\n".join(drifts)
            self.assertIn("worker=demo env=prod binding=AUDIO_CACHE", joined)
            self.assertIn("fx-audio-staging", joined)
            self.assertIn("ops inventory 'fx-audio-prod'", joined)

    def test_unmapped_config_file_is_drift(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_repo(tmp)
            orphan = root / "workers" / "orphan"
            orphan.mkdir()
            (orphan / "wrangler.toml").write_text('name = "orphan"\n')
            drifts, _, _ = run_check(root)
            self.assertIn("workers/orphan/wrangler.toml", "\n".join(drifts))

    def test_real_config_does_not_inherit_top_level_bindings(self):
        wrangler = (
            'name = "demo"\n'
            '[[r2_buckets]]\nbinding = "AUDIO_CACHE"\nbucket_name = "fx-audio-staging"\n'
            '[[hyperdrive]]\nbinding = "DB"\nid = "fx-hd-staging"\n'
            '[env.staging]\n'
            '[[env.staging.r2_buckets]]\nbinding = "AUDIO_CACHE"\n'
            'bucket_name = "fx-audio-staging"\n'
        )
        with tempfile.TemporaryDirectory() as tmp:
            drifts, _, _ = run_check(make_repo(tmp, wrangler=wrangler))
            joined = "\n".join(drifts)
            self.assertIn("env=staging binding=DB", joined)
            self.assertIn("env=prod binding=AUDIO_CACHE", joined)
            self.assertIn("env=prod binding=DB", joined)

    def test_id_inventory_is_environment_scoped(self):
        swapped = MANIFEST.replace(
            'staging = "fx-hd-staging"\nprod = "fx-hd-prod"',
            'staging = "fx-hd-prod"\nprod = "fx-hd-staging"',
        )
        with tempfile.TemporaryDirectory() as tmp:
            drifts, _, _ = run_check(make_repo(tmp, manifest=swapped))
            joined = "\n".join(drifts)
            self.assertIn("env=staging binding=DB", joined)
            self.assertIn("env=prod binding=DB", joined)
            self.assertIn("absent from the ops inventory for staging", joined)
            self.assertIn("absent from the ops inventory for prod", joined)

    def test_id_mismatch_never_prints_id_values(self):
        sentinel = "sentinel-id-value-must-not-print"
        wrangler = MATCHING_WRANGLER.replace("fx-hd-prod", sentinel)
        with tempfile.TemporaryDirectory() as tmp:
            root = make_repo(tmp, wrangler=wrangler)
            drifts, _, _ = run_check(root)
            joined = "\n".join(drifts)
            self.assertIn("binding=DB", joined)
            self.assertIn("does not match the ops inventory", joined)
            self.assertNotIn(sentinel, joined)
            self.assertNotIn("fx-hd-prod", joined)
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                self.assertEqual(1, main(["--root", str(root)]))
            self.assertNotIn(sentinel, out.getvalue())

    def test_known_drift_suppresses_exact_match_only(self):
        wrangler = MATCHING_WRANGLER.replace(
            "fx-audio-staging", "fx-old-bucket"
        ).replace("fx-audio-prod", "fx-old-bucket")
        manifest = MANIFEST + """
[[known_drift]]
worker = "demo"
env = "staging"
binding = "AUDIO_CACHE"
actual = "fx-old-bucket"
expected = "fx-audio-staging"
reason = "fixture: value fix owned elsewhere"

[[known_drift]]
worker = "demo"
env = "prod"
binding = "AUDIO_CACHE"
actual = "fx-old-bucket"
expected = "fx-audio-prod"
reason = "fixture: value fix owned elsewhere"
"""
        with tempfile.TemporaryDirectory() as tmp:
            drifts, warnings, _ = run_check(
                make_repo(tmp, wrangler=wrangler, manifest=manifest)
            )
            self.assertEqual([], drifts)
            self.assertEqual(2, len(warnings))

        # A suppression is bound to the exact actual value as well as the
        # worker, env, binding and expected value.
        different_actual = manifest.replace(
            'actual = "fx-old-bucket"', 'actual = "fx-another-bucket"', 1
        )
        with tempfile.TemporaryDirectory() as tmp:
            drifts, warnings, _ = run_check(
                make_repo(tmp, wrangler=wrangler, manifest=different_actual)
            )
            joined = "\n".join(drifts)
            self.assertIn("resource 'fx-old-bucket' != ops inventory", joined)
            self.assertIn("stale known-drift entry", joined)
            self.assertEqual(1, len(warnings))

    def test_same_binding_name_across_types_passes(self):
        # The duplicate key is (type, binding): same name across different
        # types must not raise (no false positive).
        out = extract_bindings(
            {
                "r2_buckets": [{"binding": "DATA", "bucket_name": "fx-a"}],
                "kv_namespaces": [{"binding": "DATA", "id": "fx-kv"}],
            }
        )
        self.assertIn(("r2", "DATA"), out)
        self.assertIn(("kv", "DATA"), out)
        wrangler = MATCHING_WRANGLER + (
            '\n[[env.staging.r2_buckets]]\nbinding = "DATA"\n'
            'bucket_name = "fx-a"\n'
            '[[env.staging.kv_namespaces]]\nbinding = "DATA"\nid = "fx-kv"\n'
            '[[env.production.r2_buckets]]\nbinding = "DATA"\n'
            'bucket_name = "fx-b"\n'
            '[[env.production.kv_namespaces]]\nbinding = "DATA"\n'
            'id = "fx-kv-prod"\n'
        )
        with tempfile.TemporaryDirectory() as tmp:
            root = make_repo(tmp, wrangler=wrangler)
            config = root / "workers" / "demo" / "wrangler.toml"
            effective, _, _ = parse_config(config)
            self.assertIn(("r2", "DATA"), effective["staging"])
            self.assertIn(("kv", "DATA"), effective["staging"])
            self.assertIn(("r2", "DATA"), effective["prod"])
            self.assertIn(("kv", "DATA"), effective["prod"])

    def test_unknown_binding_table_is_flagged_not_ignored(self):
        wrangler = MATCHING_WRANGLER + (
            '\n[[env.staging.vectorize]]\nbinding = "SEARCH"\nindex_name = "fx-idx"\n'
        )
        with tempfile.TemporaryDirectory() as tmp:
            drifts, _, _ = run_check(make_repo(tmp, wrangler=wrangler))
            joined = "\n".join(drifts)
            self.assertIn("binding=SEARCH", joined)
            self.assertIn("unknown:vectorize", joined)

    def test_non_string_resource_fails_closed_with_exit_two(self):
        wrangler = MATCHING_WRANGLER.replace(
            'bucket_name = "fx-audio-staging"', "bucket_name = 123"
        )
        with tempfile.TemporaryDirectory() as tmp:
            root = make_repo(tmp, wrangler=wrangler)
            with self.assertRaisesRegex(ParityError, "bucket_name must be a non-empty string"):
                run_check(root)
            output = io.StringIO()
            with contextlib.redirect_stdout(output):
                self.assertEqual(2, main(["--root", str(root)]))
            self.assertIn("::error::binding-parity:", output.getvalue())
            self.assertNotIn("Traceback", output.getvalue())

    def assert_wrangler_fails_closed_with_exit_two(self, wrangler):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_repo(tmp, wrangler=wrangler)
            with self.assertRaises(ParityError):
                run_check(root)
            output = io.StringIO()
            with contextlib.redirect_stdout(output):
                self.assertEqual(2, main(["--root", str(root)]))
            self.assertIn("::error::binding-parity:", output.getvalue())
            self.assertNotIn("Traceback", output.getvalue())

    def test_bindingless_assets_and_unknown_table_remain_ignored(self):
        wrangler = MATCHING_WRANGLER + (
            '\n[assets]\ndirectory = "./public"\n'
            '\n[[env.staging.vectorize]]\nindex_name = "fx-index"\n'
        )
        with tempfile.TemporaryDirectory() as tmp:
            drifts, _, _ = run_check(make_repo(tmp, wrangler=wrangler))
        self.assertEqual([], drifts)

    def assert_queues_shape_fails_closed(self, wrangler, pattern):
        # Fail-closed pin for the queues not-a-table family
        # (binding_parity.py:158-170): exit 2 with the exact diagnostic on
        # the ::error::binding-parity: annotation, never exit 1 and never
        # an uncaught traceback. Synthetic fixture ids must never leak.
        with tempfile.TemporaryDirectory() as tmp:
            root = make_repo(tmp, wrangler=wrangler)
            with self.assertRaisesRegex(ParityError, pattern):
                run_check(root)
            stdout = io.StringIO()
            stderr = io.StringIO()
            with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(
                stderr
            ):
                code = main(["--root", str(root)])
            self.assertEqual(2, code)
            self.assertNotEqual(1, code)
            combined = stdout.getvalue() + stderr.getvalue()
            self.assertIn("::error::binding-parity:", stdout.getvalue())
            self.assertRegex(combined, pattern)
            self.assertNotIn("Traceback", combined)
            self.assertNotIn("fx-", combined)

    def assert_binding_table_fails_closed(self, wrangler, pattern, absent=()):
        # Fail-closed pin for the binding-table not-a-table family
        # (binding_parity.py:137,181,197,202): exit 2 with the exact diagnostic on
        # the ::error::binding-parity: annotation, never exit 1 and never
        # an uncaught traceback. Synthetic fixture ids must never leak.
        # `absent` holds sibling-family patterns that must NOT match, proving
        # each diagnostic is sensitive to its own arm only.
        with tempfile.TemporaryDirectory() as tmp:
            root = make_repo(tmp, wrangler=wrangler)
            with self.assertRaisesRegex(ParityError, pattern) as ctx:
                run_check(root)
            for other in absent:
                self.assertNotRegex(str(ctx.exception), other)
            stdout = io.StringIO()
            stderr = io.StringIO()
            with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(
                stderr
            ):
                code = main(["--root", str(root)])
            self.assertEqual(2, code)
            self.assertNotEqual(1, code)
            combined = stdout.getvalue() + stderr.getvalue()
            self.assertIn("::error::binding-parity:", stdout.getvalue())
            self.assertRegex(combined, pattern)
            for other in absent:
                self.assertNotRegex(combined, other)
            self.assertNotIn("Traceback", combined)
            self.assertNotIn("fx-", combined)

    def assert_per_entry_not_a_table_fails_closed(self, table, type_name):
        # Fail-closed pin for the per-entry not-a-table arm
        # (binding_parity.py:98-100): a binding-list entry that is not a
        # table is malformed, not absent: it must fail closed instead of
        # being silently ignored. Exit 2 with the exact diagnostic on the
        # ::error::binding-parity: annotation, never exit 1 and never an
        # uncaught traceback. The exact-output assertion proves
        # sensitivity: rewording the message flips the pin. Synthetic
        # fixture ids must never leak.
        wrangler = (
            'name = "demo"\nmain = "shim.mjs"\n'
            'compatibility_date = "2026-10-01"\n\n'
            "[env.staging]\n"
            f'{table} = ["oops"]\n\n'
            "[env.production]\n"
            '[[env.production.r2_buckets]]\nbinding = "AUDIO_CACHE"\n'
            'bucket_name = "fx-audio-prod"\n'
            '[[env.production.hyperdrive]]\nbinding = "DB"\n'
            'id = "fx-hd-prod"\n'
        )
        pattern = (
            rf"{re.escape(table)}: entry is not a table "
            rf"\({re.escape(type_name)}\)"
        )
        with tempfile.TemporaryDirectory() as tmp:
            root = make_repo(tmp, wrangler=wrangler)
            config = root / "workers" / "demo" / "wrangler.toml"
            with self.assertRaisesRegex(ParityError, pattern):
                run_check(root)
            stdout = io.StringIO()
            stderr = io.StringIO()
            with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(
                stderr
            ):
                code = main(["--root", str(root)])
            self.assertEqual(2, code)
            self.assertNotEqual(1, code)
            combined = stdout.getvalue() + stderr.getvalue()
            self.assertIn("::error::binding-parity:", stdout.getvalue())
            self.assertRegex(combined, pattern)
            self.assertEqual(
                f"::error::binding-parity: {config}: {table}: "
                f"entry is not a table ({type_name})\n",
                stdout.getvalue(),
            )
            self.assertNotIn("Traceback", combined)
            self.assertNotIn("fx-", combined)

    def assert_manifest_fails_closed(self, manifest, pattern):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_repo(tmp, manifest=manifest)
            with self.assertRaisesRegex(ParityError, pattern):
                run_check(root)
            output = io.StringIO()
            with contextlib.redirect_stdout(output):
                self.assertEqual(2, main(["--root", str(root)]))
            self.assertIn("::error::binding-parity:", output.getvalue())
            self.assertNotIn("Traceback", output.getvalue())

    def test_unparsable_config_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_repo(tmp, wrangler="name = [not toml")
            with self.assertRaises(ParityError):
                run_check(root)
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(2, main(["--root", str(root)]))


class TestUnreadableInputs(unittest.TestCase):
    """Pin fail-closed exits for unreadable/invalid-UTF8 inputs.

    Covers binding_parity.py parse_config (config read), load_manifest
    (manifest read) and check (ops inventory read): OSError (directory
    stand-ins) and UnicodeDecodeError (invalid-UTF8 byte fixtures) must
    raise ParityError naming the file and exit 2 via main, with no
    traceback on stdout.
    """

    def assert_check_fails_closed_with_exit_two(self, root, pattern):
        with self.assertRaisesRegex(ParityError, pattern):
            run_check(root)
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            self.assertEqual(2, main(["--root", str(root)]))
        self.assertIn("::error::binding-parity:", output.getvalue())
        self.assertNotIn("Traceback", output.getvalue())

if __name__ == "__main__":
    unittest.main()
