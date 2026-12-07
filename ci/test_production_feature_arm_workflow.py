"""Offline rehearsal of the feature-arm deploy step's reconciliation branch.

Runs the workflow's own deploy script under bash with stubbed Wrangler, Node,
renderer, rm and sleep, so reverting a recovery fix turns this test red.
"""

import os
from pathlib import Path
import subprocess
import tempfile
import time
import unittest

import yaml

ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = ROOT / ".github/workflows/production-feature-arm.yml"
PRIOR = "11111111-1111-4111-8111-111111111111"
NEW = "22222222-2222-4222-8222-222222222222"

STUBS = {
    # Wrangler: deploy activates NEW unless told it never lands; rollback restores the named version.
    "ci/locked-wrangler/npx": f"""#!/bin/bash
echo "$*" >> "$STUB/wrangler.calls"
case "$2" in
  deploy) [[ "$SCENARIO" == late-activation ]] || echo {NEW} > "$STUB/serving"
          [[ "$SCENARIO" == partial-rollout ]] && echo mixed > "$STUB/serving"
          [[ "$SCENARIO" == wrangler-timeout || "$SCENARIO" == late-activation ]] && exit 124
          exit 0 ;;
  rollback) echo "$3" > "$STUB/serving" ;;
esac
""",
    "bin/python3": """#!/bin/bash
if [[ "$1" == -I && "$2" == ci/production-launch-config.py ]]; then
  printf '%s\\n' "$@" > "$STUB/renderer.args"
fi
for ((i = 1; i <= $#; i++)); do
  if [[ "${!i}" == --kofra-secrets-file ]]; then j=$((i + 1)); echo '{}' > "${!j}"; fi
done
echo '{}'
""",
    # Node helper: readback and smoke follow the scenario; prior reports the serving version.
    # In late-activation, the second serving read observes the version Wrangler activated late.
    "bin/node": f"""#!/bin/bash
case "$2" in
  readback:*|mb-readback:*) [[ "$SCENARIO" != readback-fail && "$SCENARIO" != partial-rollout ]] ;;
  smoke:*) [[ "$SCENARIO" != smoke-fail ]] ;;
  custody:*|subsonic-off) ;;
  drop-cohort:*) [[ "$SCENARIO" != drop-cohort-fail ]] ;;
  drop-music-fixture:*) [[ "$SCENARIO" != drop-music-fixture-fail ]] ;;
  restore-fulfilment-cron) [[ "$PRIOR_VERSION" == "$(cat "$STUB/serving")" ]] ;;
  prior-mb) echo "MB_VERSION=$(cat "$STUB/serving")" ;;
  prior) n=$(( $(cat "$STUB/reads" 2>/dev/null || echo 0) + 1 )); echo "$n" > "$STUB/reads"
         [[ "$SCENARIO" == late-activation && "$n" == 2 ]] && echo {NEW} > "$STUB/serving"
         echo "API_VERSION=$(cat "$STUB/serving")" ;;
  *) exit 2 ;;
esac
""",
    # The first removal of the secrets file fails, as in a post-activation unlink error.
    "bin/rm": """#!/bin/bash
if [[ "$SCENARIO" == unlink-fail && "${!#}" == *production-feature-secrets.json && ! -e "$STUB/rm.failed" ]]; then
  touch "$STUB/rm.failed"; exit 1
fi
exec /bin/rm "$@"
""",
    "bin/sleep": "#!/bin/bash\nexit 0\n",
}


def deploy_script(prefix="Deploy the API arm state", job="production"):
    steps = yaml.safe_load(WORKFLOW.read_text())["jobs"][job]["steps"]
    (step,) = [s for s in steps if s.get("name", "").startswith(prefix)]
    assert "${{" not in step["run"]
    return step["run"]


class FeatureArmCredentialScopeTest(unittest.TestCase):
    def test_release_phases_require_trusted_staging_evidence(self):
        jobs = yaml.safe_load(WORKFLOW.read_text())["jobs"]
        self.assertEqual(jobs["preflight"]["outputs"]["verify_staging"],
                         """${{ contains(fromJSON('["app-migrate","api-arm","api-disarm"]'), inputs.phase) }}""")
        job = jobs["staging-evidence"]
        self.assertEqual((job["needs"], job["if"]), ("preflight", "needs.preflight.outputs.verify_staging == 'true'"))
        self.assertEqual(job["environment"], {"name": "staging", "deployment": False})
        checkout, verify = job["steps"]
        self.assertTrue(checkout["uses"].startswith("actions/checkout@"))
        self.assertEqual(checkout["with"], {"fetch-depth": 0, "persist-credentials": False})
        self.assertEqual(verify["run"], "python3 -I ci/staging_admission.py verify-release")
        self.assertEqual(verify["env"].get("DEPLOY_SHA"), "${{ inputs.sha }}")
        self.assertEqual(verify["env"].get("DEPLOY_MODE"), "promote")
        self.assertEqual(verify["env"].get("RELEASE_STAGING_HOLD_SHA"), "${{ vars.RELEASE_STAGING_HOLD_SHA }}")
        self.assertEqual(verify["env"].get("STAGING_RELEASE_RUN_ID"), "${{ inputs.staging_release_run_id }}")
        production = jobs["production"]
        self.assertEqual(production["needs"], ["preflight", "secret-scope", "staging-evidence"])
        self.assertIn("needs.preflight.result == 'success' && needs.secret-scope.result == 'success'", production["if"])
        self.assertIn("needs.staging-evidence.result == 'success'", production["if"])
        trusted_checkout, recheck, candidate_checkout = production["steps"][1:4]
        self.assertEqual(trusted_checkout["with"]["ref"], "${{ github.sha }}")
        self.assertEqual(recheck["run"], "python3 -I ci/staging_admission.py recheck-release-writers")
        self.assertIn('git merge-base --is-ancestor "$DEPLOY_SHA" "$GITHUB_SHA"', candidate_checkout["run"])
        self.assertIn('git switch --detach "$DEPLOY_SHA"', candidate_checkout["run"])
        self.assertEqual(jobs["recover"]["steps"][1], candidate_checkout)
        self.assertIn("needs.preflight.outputs.verify_staging == 'false' && needs.staging-evidence.result == 'skipped'",
                      production["if"])

    def test_mb_verify_builds_the_approved_commit_not_the_main_head(self):
        # A held ancestor runs the MB phases, so the checkout must be the approved commit rather than main's head.
        step = next(s for s in yaml.safe_load(WORKFLOW.read_text())["jobs"]["production"]["steps"]
                    if s.get("name", "").startswith("Verify the MusicBrainz boundary"))
        self.assertIn('test "$(git rev-parse HEAD)" = "$DEPLOY_SHA"', step["run"])
        self.assertNotIn("heads/main", step["run"])
        self.assertNotIn("GH_TOKEN", step["env"])

    def test_cloudflare_env_is_scoped_to_provider_steps(self):
        workflow = yaml.safe_load(WORKFLOW.read_text())
        account = "CLOUDFLARE_ACCOUNT_ID"
        for job_name in ("production", "recover"):
            job = workflow["jobs"][job_name]
            with self.subTest(job=job_name):
                checkout = [s for s in job["steps"] if s.get("uses", "").startswith("actions/checkout@")][-1]
                self.assertEqual((job["environment"], checkout["with"]["ref"]), ("production", "${{ github.sha }}"))
                self.assertEqual(job["env"]["DEPLOY_SHA"], "${{ inputs.sha }}")
                self.assertFalse(any(key.upper().startswith(("CF_", "CLOUDFLARE_"))
                                     for key in workflow.get("env", {}) | job.get("env", {})))
            for step in job["steps"]:
                env = step.get("env", {})
                with self.subTest(job=job_name, step=step.get("name", step.get("uses"))):
                    run = step.get("run", "")
                    if "worker_rust_provenance.py" in run or "worker_tools.py" in run:
                        self.assertFalse(any(key.upper().startswith(("CF_", "CLOUDFLARE_")) for key in env))
                    elif "CLOUDFLARE_API_TOKEN" in env:
                        self.assertEqual(env.get(account), "${{ secrets.PRODUCTION_CLOUDFLARE_ACCOUNT_ID }}")


class FeatureArmReconciliationTest(unittest.TestCase):
    def run_step(self, scenario, remaining=5400, *, worker="api", prior=PRIOR, recover=False, fulfilment=False):
        with tempfile.TemporaryDirectory() as tmp:
            work, stub, runner = Path(tmp, "repo"), Path(tmp, "stub"), Path(tmp, "runner")
            for path in (work / "workers" / worker, stub, runner):
                path.mkdir(parents=True)
            for name, body in STUBS.items():
                target = (work if name.startswith("ci/") else Path(tmp)) / name
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_text(body)
                target.chmod(0o755)
            (stub / "serving").write_text((NEW if recover else PRIOR) + "\n")
            if worker == "mb":
                (work / "ci/production-restore-prior.sh").symlink_to(ROOT / "ci/production-restore-prior.sh")
            env = {
                "PATH": f"{tmp}/bin:/usr/bin:/bin", "HOME": tmp, "STUB": str(stub), "SCENARIO": scenario,
                "RUNNER_TEMP": str(runner), "GITHUB_STEP_SUMMARY": str(runner / "summary"),
                "GITHUB_RUN_ID": "1", "JOB_DEADLINE": str(int(time.time()) + remaining),
                "STATE": "arm", "PRIOR_VERSION": prior, "DEPLOY_SHA": "a" * 40, "API_TOKEN": "deploy-token",
                "API_PRIOR": "", "MB_PRIOR": prior if recover else "", "STREAM_PRIOR": "",
                "DEPLOY_TOKEN": "deploy-token", "PHASE": "mb-deploy",
                "PRODUCTION_SUBSONIC_ENABLED": "false", "PRODUCTION_MB_HYPERDRIVE_ID": "",
                "PRIVATE_PLAYBACK_PRODUCTION_ENABLED": "", "PRODUCTION_API_HYPERDRIVE_ID": "h",
                "PRODUCTION_PROGRAMMATIC_INGEST_AUTH_DB_ID": "a", "PRODUCTION_PROGRAMMATIC_INGEST_WRITER_DB_ID": "w",
                "PRODUCTION_PROGRAMMATIC_INGEST_SMOKE_BEARER": "bearer", "PRODUCTION_ACCESS_CLIENT_SECRET": "secret",
            }
            if fulfilment:
                env.update(REQUEST_FULFILMENT_PRODUCTION_ENABLED="true", PRODUCTION_MB_HYPERDRIVE_ID="b" * 32,
                           PRODUCTION_REQUEST_FULFILMENT_DB_ID="f" * 32)
            prefix = "Deploy the private MusicBrainz Worker" if worker == "mb" else "Deploy the API arm state"
            script = (deploy_script("Restore and confirm", "recover") if recover else deploy_script(prefix))
            result = subprocess.run(["bash", "-c", script], cwd=work, env=env,
                                    capture_output=True, text=True, timeout=60)
            if fulfilment and result.returncode == 0:
                args = (stub / "renderer.args").read_text()
                self.assertEqual(args.count(f"--verified-hyperdrive-id\n{env['PRODUCTION_MB_HYPERDRIVE_ID']}\n"), 1)
                self.assertIn(f"--verified-hyperdrive-id\n{env['PRODUCTION_REQUEST_FULFILMENT_DB_ID']}\n", args)
            calls = (stub / "wrangler.calls").read_text() if (stub / "wrangler.calls").exists() else ""
            return (result.returncode, (stub / "serving").read_text().strip(), calls,
                    (runner / "production-feature-secrets.json").exists(), result.stdout)

    def test_confirmed_arm_exits_clean_without_rollback(self):
        code, serving, calls, leftover, _ = self.run_step("ok")
        self.assertEqual((code, serving, leftover), (0, NEW, False))
        self.assertNotIn("rollback", calls)

    def test_owner_arm_reaches_deploy_with_verified_mirror_and_writer(self):
        code, serving, calls, leftover, _ = self.run_step("ok", fulfilment=True)
        self.assertEqual((code, serving, leftover), (0, NEW, False))
        self.assertIn("wrangler deploy", calls)

    def test_mb_unconfirmed_activation_restores_prior(self):
        for scenario in ("readback-fail", "wrangler-timeout", "partial-rollout"):
            with self.subTest(scenario=scenario):
                code, serving, calls, _, _ = self.run_step(scenario, worker="mb")
                self.assertNotEqual(code, 0)
                self.assertEqual(serving, PRIOR)
                self.assertIn(f"rollback {PRIOR} --name nntune-mb-production", calls)

    def test_first_mb_deploy_has_no_prior_version_and_reserves_recovery_time(self):
        code, _, calls, _, _ = self.run_step("readback-fail", worker="mb", prior="absent")
        self.assertNotEqual(code, 0)
        self.assertNotIn("rollback", calls)
        code, _, calls, _, _ = self.run_step("ok", remaining=1500, worker="mb")
        self.assertNotEqual(code, 0)
        self.assertEqual(calls, "")

    def test_cancelled_mb_deploy_restores_the_mb_worker(self):
        code, serving, calls, _, _ = self.run_step("ok", worker="mb", recover=True)
        self.assertEqual((code, serving), (0, PRIOR))
        self.assertIn(f"rollback {PRIOR} --name nntune-mb-production", calls)

    def test_every_unconfirmed_activation_restores_the_prior_version(self):
        for scenario in ("unlink-fail", "wrangler-timeout", "readback-fail", "smoke-fail", "late-activation",
                         "drop-cohort-fail", "drop-music-fixture-fail"):
            with self.subTest(scenario=scenario):
                code, serving, calls, leftover, out = self.run_step(scenario)
                self.assertEqual(code, 1)
                self.assertEqual(serving, PRIOR)
                self.assertIn(f"rollback {PRIOR} --name nntune-api", calls)
                self.assertIn("three consecutive reads", out)
                # The exit trap retries the removal that failed before reconciliation.
                self.assertFalse(leftover)

    def test_too_little_job_time_refuses_before_activation(self):
        code, serving, calls, _, out = self.run_step("ok", remaining=600)
        self.assertEqual((code, serving, calls), (1, PRIOR, ""))
        self.assertIn("Nothing was activated", out)


class IngestHyperdrivePreflightTest(unittest.TestCase):
    """The provisioning step proves both live role limits before Node can create or accept a config."""

    def run_step(self, logins_ok):
        steps = yaml.safe_load(WORKFLOW.read_text())["jobs"]["production"]["steps"]
        (step,) = [s for s in steps if s.get("if") == "inputs.phase == 'ingest-hyperdrive'"]
        assert "${{" not in step["run"]
        with tempfile.TemporaryDirectory() as tmp:
            calls = Path(tmp, "calls")
            stubs = {"python3": f'echo "python3 $*" >> {calls}; exit {0 if logins_ok else 1}',
                     "node": f'echo "node $*" >> {calls}', "psql": "exit 0", "sudo": f'echo "sudo $*" >> {calls}'}
            for name, body in stubs.items():
                Path(tmp, name).write_text(f"#!/bin/bash\n{body}\n")
                Path(tmp, name).chmod(0o755)
            env = {"PATH": f"{tmp}:/usr/bin:/bin", "HOME": tmp, "GITHUB_STEP_SUMMARY": str(Path(tmp, "summary"))}
            result = subprocess.run(["bash", "-c", step["run"]], cwd=ROOT, env=env, capture_output=True,
                                    text=True, timeout=60)
            ran = [line.split(" ", 1)[0] + " " + line.split()[-1] for line in calls.read_text().splitlines()
                   if not line.startswith("sudo")]
            return result.returncode, ran

    def test_a_failed_login_check_stops_before_provisioning(self):
        code, ran = self.run_step(logins_ok=False)
        self.assertNotEqual(code, 0)
        self.assertEqual(ran, ["python3 verify-logins"])

class HeadlessFlagWiringTest(unittest.TestCase):
    """The headless flag comes only from the production Environment, reaches the pre-deploy verify and the
    deploy on api-arm, and never reaches a disarm."""

    FLAG = "HEADLESS_PLAYBACK_PRODUCTION_ENABLED"
    ARM_ONLY = "${{ inputs.phase == 'api-arm' && vars.HEADLESS_PLAYBACK_PRODUCTION_ENABLED || '' }}"

    def setUp(self):
        self.jobs = yaml.safe_load(WORKFLOW.read_text())["jobs"]

    def step(self, prefix):
        (step,) = [s for s in self.jobs["production"]["steps"] if s.get("name", "").startswith(prefix)]
        return step

    def test_production_needs_the_custody_scope_probe(self):
        probe = self.jobs["secret-scope"]
        self.assertEqual(probe["needs"], "preflight")
        self.assertEqual(probe["permissions"], {})
        self.assertEqual(probe["environment"], {"name": "production-custody-check", "deployment": False})
        self.assertIn("secret-scope", self.jobs["production"]["needs"])
        self.assertEqual(self.jobs["production"]["environment"], "production")
        (step,) = probe["steps"]
        protected_secrets = (
            "PRODUCTION_OWNER_BOOTSTRAP_INVITE_SHA256",
            "PRODUCTION_OWNER_INVITE_ROTATION_SHA256",
            "PRODUCTION_DATABASE_ADMISSION",
            "PRODUCTION_MIGRATOR_URL",
            "PRODUCTION_MUSIC_P1_ADMISSION",
            "PRODUCTION_MUSIC_P1_FIXTURE_PLAN",
            "PRODUCTION_PRIVATE_LISTENING_COHORT",
        )
        expected = " || ".join(f"secrets.{name} != ''" for name in protected_secrets)
        self.assertEqual(step["env"], {"FALLBACK_CUSTODY": "${{ " + expected + " }}"})
        for present, ok in (("true", False), ("false", True), ("", False)):
            result = subprocess.run(["bash", "-c", step["run"]], env={"FALLBACK_CUSTODY": present},
                                    capture_output=True, timeout=30)
            self.assertEqual(result.returncode == 0, ok)

    def test_database_step_scopes_each_owner_and_fixture_secret(self):
        env = self.step("Apply the authorized app database change")["env"]
        for secret, condition in (
            ("PRODUCTION_OWNER_BOOTSTRAP_INVITE_SHA256",
             "(inputs.phase == 'owner-bootstrap' || inputs.phase == 'owner-bootstrap-restore')"),
            ("PRODUCTION_OWNER_INVITE_ROTATION_SHA256",
             "(inputs.phase == 'owner-invite-reissue' || inputs.phase == 'owner-invite-revoke')"),
            ("PRODUCTION_MUSIC_P1_ADMISSION", "inputs.phase == 'music-fixture-admit'"),
            ("PRODUCTION_PRIVATE_LISTENING_COHORT", "inputs.phase == 'music-fixture-admit'"),
        ):
            with self.subTest(secret=secret):
                self.assertEqual(env[secret], "${{ " + condition + f" && secrets.{secret} || '' " + "}}")

    def test_preflight_refuses_the_flag_outside_the_environment(self):
        (guard,) = [s for s in self.jobs["preflight"]["steps"] if "UNPROTECTED_APPROVAL" in s.get("env", {})]
        # Each approval-scoped variable is an independent veto: an `&&` would let one through alone.
        self.assertEqual(guard["env"]["UNPROTECTED_APPROVAL"],
                         "${{ vars.PRODUCTION_FEATURE_ARM_SHA != '' || vars.PRODUCTION_FEATURE_ARM_MODE != '' || "
                         "vars.PRODUCTION_NATIVE_REST_KEYRING_SHA != '' || vars.HEADLESS_PLAYBACK_PRODUCTION_ENABLED != '' || "
                         "vars.PRIVATE_PLAYBACK_PRODUCTION_PIPELINED_FIRST_BYTE != '' || "
                         "vars.PRODUCTION_MB_HYPERDRIVE_ID != '' || vars.PRODUCTION_MB_BRANCH_ID != '' || "
                         "vars.PRODUCTION_MB_DB_NAME != '' || "
                         "vars.PRODUCTION_MB_HYPERDRIVE_ORIGIN_CONNECTION_LIMIT != '' || "
                         "vars.ART_PRODUCTION_ENABLED != '' || vars.PRODUCTION_ART_PUBLIC_ORIGIN != '' || "
                         "vars.PRODUCTION_MB_WORKER_SHA != '' }}")

        for prefix in ("Verify Hyperdrives and record", "Deploy the API arm state",
                       "Reconcile the public artwork route"):
            self.assertEqual(self.step(prefix)["env"]["PRODUCTION_ART_PUBLIC_ORIGIN"],
                             "${{ vars.PRODUCTION_ART_PUBLIC_ORIGIN }}")
        self.assertNotIn("environment", self.jobs["preflight"])
        # The shell guard exits before any GitHub call when the evaluated veto is true, and passes it otherwise.
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "gh").write_text(f"#!/bin/bash\necho \"$*\" >> {tmp}/gh.calls\nexit 1\n")
            Path(tmp, "gh").chmod(0o755)
            for approval, fulfilment in (("true", "false"), ("false", "true"), ("false", "false")):
                env = {"PATH": f"{tmp}:/usr/bin:/bin", "TRUSTED_MAIN": "true", "UNPROTECTED_APPROVAL": approval,
                       "UNPROTECTED_FULFILMENT": fulfilment,
                       "GITHUB_RUN_ATTEMPT": "1", "ENABLED": "true", "DEPLOY_SHA": "a" * 40,
                       "GITHUB_SHA": "a" * 40, "GITHUB_REPOSITORY": "o/r", "GH_TOKEN": "t"}
                calls = Path(tmp, "gh.calls")
                if calls.exists():
                    calls.unlink()
                result = subprocess.run(["bash", "-c", guard["run"]], env=env, capture_output=True, timeout=30)
                with self.subTest(approval=approval, fulfilment=fulfilment):
                    self.assertNotEqual(result.returncode, 0)
                    self.assertEqual(calls.exists(), approval == fulfilment == "false")
        self.assertEqual(guard["env"]["UNPROTECTED_FULFILMENT"],
                         "${{ vars.PRODUCTION_REQUEST_FULFILMENT_SHA != '' || vars.REQUEST_FULFILMENT_PRODUCTION_ENABLED != '' || "
                         "vars.MUSIC_P1_PRODUCTION_FIXTURE_ENABLED != '' }}")

    def test_api_mirror_pins_reach_checks_and_only_the_id_reaches_deploy(self):
        verify = self.step("Verify Hyperdrives and record")["env"]
        deploy = self.step("Deploy the API arm state")
        readback = self.step("Verify the serving API MusicBrainz reader")
        for name in ("PRODUCTION_MB_DB_HOST", "PRODUCTION_MB_DB_LOGIN"):
            self.assertEqual(verify[name], "${{ secrets." + name + " }}")
            self.assertEqual(readback["env"][name], verify[name])
            self.assertNotIn(name, deploy["env"])
        self.assertEqual(verify["PRODUCTION_MB_BRANCH_ID"], "${{ vars.PRODUCTION_MB_BRANCH_ID }}")
        self.assertEqual(readback["env"]["PRODUCTION_MB_BRANCH_ID"], verify["PRODUCTION_MB_BRANCH_ID"])
        self.assertNotIn("PRODUCTION_MB_BRANCH_ID", deploy["env"])
        self.assertEqual(verify["PRODUCTION_MB_HYPERDRIVE_ID"], deploy["env"]["PRODUCTION_MB_HYPERDRIVE_ID"])
        self.assertEqual(verify["PRODUCTION_MB_HYPERDRIVE_ID"], readback["env"]["PRODUCTION_MB_HYPERDRIVE_ID"])
        self.assertIn("api-mb-readback", readback["run"])
        self.assertIn("vars.PRODUCTION_MB_HYPERDRIVE_ID != ''", readback["if"])
        self.assertIn("needs.production.result != 'success'", self.jobs["recover"]["if"])
        self.assertIn('verified+=(--verified-hyperdrive-id "$PRODUCTION_MB_HYPERDRIVE_ID")', deploy["run"])
        self.assertLess(deploy["run"].index('verified+=(--verified-hyperdrive-id "$PRODUCTION_MB_HYPERDRIVE_ID")'),
                        deploy["run"].index('if [[ "$STATE" == arm ]]'))

if __name__ == "__main__":
    unittest.main()
