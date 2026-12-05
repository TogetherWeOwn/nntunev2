"""Regression tests for workflow setup, shell data and deploy cache boundaries."""

from pathlib import Path
import re
import subprocess
import unittest

from test_ci_pnpm_retry import job_level_field, split_jobs, split_steps, step_field, step_level_field

ROOT = Path(__file__).resolve().parents[2]
WORKFLOWS = ROOT / ".github/workflows"


def job(text, name):
    match = re.search(rf"^  {re.escape(name)}:\n(.*?)(?=^  [\w-]+:|\Z)", text, re.M | re.S)
    if not match:
        raise AssertionError(f"missing job {name}")
    return match.group(1)


class WorkflowPolicyHardeningTests(unittest.TestCase):
    def test_pr_size_rechecks_exceptions(self):
        text = (WORKFLOWS / "pr-size.yml").read_text()
        triggers = re.search(r"^on:\n(.*?)(?=^\S)", text, re.M | re.S).group(1)
        self.assertEqual(
            re.findall(r"^  (\w+):", triggers, re.M),
            ["pull_request", "pull_request_review", "schedule", "workflow_dispatch"],
        )
        self.assertRegex(triggers, r"(?m)^  pull_request:\n(?:    #.*\n)*"
                         r"    types: \[opened, synchronize, reopened, labeled, unlabeled\]$")
        self.assertRegex(triggers, r"(?m)^  pull_request_review:\n(?:    #.*\n)*"
                         r"    types: \[submitted, dismissed\]$")
        self.assertIn("    - cron: '17 7 * * 1'", triggers)

    def test_pr_size_concurrency_groups_are_isolated_by_event(self):
        text = (WORKFLOWS / "pr-size.yml").read_text()
        concurrency = re.search(r"(?m)^concurrency:\n((?:  .*\n)+)", text)
        self.assertIsNotNone(concurrency, "missing workflow concurrency block")
        self.assertRegex(
            concurrency[1],
            r"(?m)^  cancel-in-progress: \$\{\{ github\.event_name == 'pull_request' \}\}$",
        )
        group = re.search(r"(?m)^  group: (.+)$", concurrency[1])
        self.assertIsNotNone(group, "missing workflow concurrency group")

        # These expressions only use context lookups and first-truthy fallbacks.
        def expand(match, context):
            values = (context[key.strip()] for key in match[1].split("||"))
            return str(next((value for value in values if value), ""))

        groups = {}
        for number in (42, 43):
            for event in ("pull_request", "pull_request_review", "workflow_dispatch"):
                dispatch = event == "workflow_dispatch"
                context = {
                    "github.ref": "refs/heads/main",
                    "github.event_name": event,
                    "github.event.pull_request.number": None if dispatch else number,
                    "inputs.pr_number": str(number) if dispatch else None,
                }
                rendered = re.sub(
                    r"\$\{\{(.*?)\}\}", lambda match: expand(match, context),
                    group[1].split("${{ github.event_name == ", 1)[0],
                )
                groups[event, number] = rendered.casefold()

        self.assertEqual(len(set(groups.values())), len(groups), groups)

    def test_pr_size_gate_and_tally_keep_context_dispatch_and_permissions(self):
        text = (WORKFLOWS / "pr-size.yml").read_text()
        jobs = split_jobs(text)
        self.assertEqual(set(jobs), {"pr-size-gate", "pr-size-weekly"})
        gate = jobs["pr-size-gate"]
        weekly = jobs["pr-size-weekly"]
        self.assertEqual(job_level_field(gate, "name"), "pr-size-gate")
        self.assertEqual(job_level_field(gate, "if"),
                         "github.event_name == 'pull_request' || github.event_name == 'pull_request_review' || inputs.pr_number != ''")
        self.assertEqual(job_level_field(weekly, "if"),
                         "github.event_name == 'schedule' || (github.event_name == 'workflow_dispatch' && inputs.pr_number == '')")
        self.assertIn("      pr-number: ${{ inputs.pr_number || '' }}", gate)
        self.assertIn('      exclude-extra: ""', gate)
        self.assertRegex(gate, r"(?m)^      advisory-label: true$")
        pins = []
        for name, caller, access in (("pr-size-gate", gate, "write"),
                                     ("pr-size-weekly", weekly, "read")):
            with self.subTest(job=name):
                uses = job_level_field(caller, "uses") or ""
                match = re.fullmatch(
                    rf"TogetherWeOwn/\.github/\.github/workflows/{name}\.yml@([0-9a-f]{{40}})", uses,
                )
                self.assertIsNotNone(match, uses)
                pins.append(match.group(1))
                self.assertEqual(
                    re.findall(r"^      ([\w-]+): (read|write|none)(?: +#.*)?$", caller, re.M),
                    [("contents", "read"), ("issues", access), ("pull-requests", access)],
                )
                self.assertIsNone(job_level_field(caller, "secrets"))
        self.assertEqual(pins[0], pins[1])

    def test_native_rustup_keeps_each_jobs_components_and_targets(self):
        expected = {
            "ci.yml": {
                "rust-test": ("rustfmt,clippy", None),
                "rust-wasm": ("clippy", "wasm32-unknown-unknown"),
                "cargo-deny": (None, None),
                "worker-wasm-budget": (None, "wasm32-unknown-unknown"),
                "api": ("rustfmt,clippy", "wasm32-unknown-unknown"),
                "api-migrations": (None, None),
                "rust-mb": ("rustfmt,clippy", "wasm32-unknown-unknown"),
                "rust-ingest": ("rustfmt,clippy", "wasm32-unknown-unknown"),
                "rust-repair": ("rustfmt,clippy", "wasm32-unknown-unknown"),
                "rust-transcode": ("rustfmt,clippy", "wasm32-unknown-unknown"),
            },
            "coverage.yml": {"coverage": ("llvm-tools-preview", None)},
        }
        for path, jobs in expected.items():
            text = (WORKFLOWS / path).read_text()
            self.assertNotIn("uses: dtolnay/rust-toolchain@", text)
            for name, (components, target) in jobs.items():
                with self.subTest(path=path, job=name):
                    section = job(text, name)
                    command = "rustup toolchain install stable --profile minimal --no-self-update"
                    if components:
                        command += f" --component {components}"
                    if target:
                        command += f" --target {target}"
                    self.assertIn(command + "\n          rustup default stable\n", section)
        deploy = (WORKFLOWS / "deploy.yml").read_text()
        for name in ("staging-api", "staging-mb", "staging-ingest", "staging-stream"):
            with self.subTest(path="deploy.yml", job=name):
                section = job(deploy, name)
                self.assertIn("python3 -I .github/scripts/worker_rust_provenance.py rust", section)
                self.assertNotIn("rustup toolchain install stable", section)

    def test_alerts_deploy_retains_its_separate_gate_queue(self):
        text = (WORKFLOWS / "deploy-alerts-staging.yml").read_text()
        self.assertNotRegex(text, r"(?m)^concurrency:")
        gate = job(text, "gate")
        self.assertIn("group: ${{ github.workflow }}-gate-${{ github.ref }}", gate)
        self.assertIn("cancel-in-progress: false", gate)
        self.assertIn("queue: max", gate)

    def test_disposable_postgres_jobs_use_the_runner_client_and_verified_pooler(self):
        ci = (WORKFLOWS / "ci.yml").read_text()
        pool = job(ci, "billing-pool-fixture")
        for job_id in ("api-migrations", "worker-release-builds"):
            section = job(ci, job_id)
            self.assertIn("psql --version", section)
            self.assertNotIn("apt-get", section)
        self.assertNotIn("sudo", pool)
        self.assertLess(pool.index('valid_package "$digest" "$target"'),
                        pool.index('dpkg-deb --extract "$package" "$prefix"'))
        self.assertIn("pool/main/c/c-ares/libcares2_", pool)
        self.assertIn("pool/main/libe/libevent/libevent-2.1-7t64_", pool)
        self.assertIn('"$prefix/usr/sbin/pgbouncer" -d', pool)

    def test_staging_build_does_not_restore_or_save_package_caches(self):
        deploy = (WORKFLOWS / "deploy.yml").read_text()
        build = job(deploy, "staging-web-build")
        web = job(deploy, "staging-web")
        for section in (build, web):
            self.assertIn("package-manager-cache: false", section)
            self.assertNotRegex(section, r"(?m)^\s+cache:")
            self.assertIn("pnpm install --frozen-lockfile", section)
        self.assertIn("needs: [gate]", build)
        self.assertIn("needs: [gate, staging-web-build, staging-api, staging-stream]", web)
        self.assertIn("needs.staging-web-build.result == 'success'", web)
        self.assertIn("artifact_id: ${{ steps.bundle.outputs.artifact-id }}", build)
        self.assertIn("artifact-ids: ${{ needs.staging-web-build.outputs.artifact_id }}", web)
        self.assertIn("digest-mismatch: error", web)
        self.assertNotIn("run-id:", web)
        self.assertNotIn("run: pnpm build", web)
        self.assertIn("command: deploy --env staging", web)

    def test_staging_web_artifact_includes_the_adapter_server(self):
        deploy = (WORKFLOWS / "deploy.yml").read_text()
        build = job(deploy, "staging-web-build")
        web = job(deploy, "staging-web")
        ci_build = job((WORKFLOWS / "ci.yml").read_text(), "web-build")
        pack = 'bash "$GITHUB_WORKSPACE/.github/scripts/archive_staging_web.sh" "$RUNNER_TEMP/staging-web.tar"'
        self.assertIn(pack, build)
        self.assertIn(pack, ci_build)
        self.assertIn(
            'tar -C .svelte-kit -cf "$1" cloudflare cloudflare-tmp output/server',
            (ROOT / ".github/scripts/archive_staging_web.sh").read_text(),
        )
        unpack = web.index('tar -xf "$RUNNER_TEMP/staging-web/staging-web.tar" -C .svelte-kit')
        deploy_step = web.index("command: deploy --env staging")
        for entry in ("cloudflare-tmp/server.js", "output/server/index.js"):
            self.assertIn(f"test -s .svelte-kit/{entry}", web[unpack:deploy_step])

    def test_staging_separates_portable_jobs_from_x64_worker_builds(self):
        deploy = (WORKFLOWS / "deploy.yml").read_text()
        for job_id in ("gate", "staging-web-build", "staging-web"):
            with self.subTest(job=job_id):
                self.assertEqual(job_level_field(job(deploy, job_id), "runs-on"), "ubuntu-24.04-arm")
        for job_id in ("staging-api", "staging-mb", "staging-ingest", "staging-stream"):
            with self.subTest(job=job_id):
                self.assertEqual(job_level_field(job(deploy, job_id), "runs-on"), "ubuntu-latest")
        journey = job((WORKFLOWS / "e2e-staging.yml").read_text(), "e2e")
        self.assertEqual(job_level_field(journey, "runs-on"),
                         "${{ inputs.post_deploy && 'ubuntu-24.04-arm' || 'ubuntu-latest' }}")

    def test_staging_arm_compatibility_uses_deploy_tool_versions(self):
        deploy = (WORKFLOWS / "deploy.yml").read_text()
        journey = (WORKFLOWS / "e2e-staging.yml").read_text()
        compatibility = (WORKFLOWS / "staging-arm-compatibility.yml").read_text()
        deploy_node = re.search(r'^  NODE_VERSION: "([0-9]+)"$', deploy, re.M)[1]
        deploy_pnpm = re.search(r"^  PNPM_VERSION: ([0-9.]+)$", deploy, re.M)[1]
        journey_node = re.search(r"^          node-version: ([0-9]+)$", journey, re.M)[1]
        steps = split_steps(job(compatibility, "arm-compatibility"))
        pnpm_steps = [step for step in steps
                      if (step_level_field(step, "uses") or "").startswith("pnpm/action-setup@")]
        self.assertEqual(len(pnpm_steps), 1)
        inputs = re.search(r"(?m)^        with:\n((?: {10}[^\n]*(?:\n|$))+)", pnpm_steps[0])
        self.assertIsNotNone(inputs, "missing pnpm/action-setup inputs")
        self.assertEqual(step_field(inputs[1], "version"), deploy_pnpm)
        self.assertEqual(re.findall(r"^          node-version: ([0-9]+)$", compatibility, re.M),
                         [deploy_node, journey_node])

    def test_protected_staging_tip_retries_git_transport_without_repinning(self):
        helper = WORKFLOWS.parent / "scripts/check_staging_main.sh"
        shim = r"""
          sleep() { :; }
          timeout() {
            [[ "$*" == "-k 1s 5s git -c credential.helper= -c http.followRedirects=false --config-env=http.https://github.com/.extraheader=STAGING_GIT_AUTH ls-remote --exit-code --refs https://github.com/TogetherWeOwn/nntunev2.git refs/heads/main" ]] || return 99
            [[ "$STAGING_GIT_AUTH" == "Authorization: Basic eC1hY2Nlc3MtdG9rZW46Zml4dHVyZQ==" ]] || return 98
            echo read >&3
            case "$RESULT" in
              retry) read -r status <&4; [[ "$status" == ok ]] || return 1 ;;
              unavailable) return 1 ;;
            esac
            printf '%s\n' "$OBSERVED"
          }
          export -f timeout sleep
          bash "$1" "$2" 3>&1 4<<< $'failed\nok'
        """
        expected = "a" * 40
        for result, observed, status, reads in (
            ("ok", expected + "\trefs/heads/main", 0, 1),
            ("retry", expected + "\trefs/heads/main", 0, 2),
            ("ok", "b" * 40 + "\trefs/heads/main", 1, 1),
            ("ok", expected + "\trefs/heads/other", 1, 1),
            ("unavailable", "", 1, 3),
        ):
            with self.subTest(result=result, observed=observed):
                proc = subprocess.run(
                    ["/bin/bash", "-c", shim, "shim", str(helper), expected],
                    env={"PATH": "/usr/bin:/bin", "GITHUB_REPOSITORY": "TogetherWeOwn/nntunev2",
                         "GH_TOKEN": "fixture", "RESULT": result, "OBSERVED": observed},
                    capture_output=True, text=True, timeout=5,
                )
                self.assertEqual(proc.stdout.splitlines().count("read"), reads)
                self.assertEqual(proc.returncode, status, proc.stdout)

    def test_shell_uses_environment_data_not_source_interpolation(self):
        ci = (WORKFLOWS / "ci.yml").read_text()
        for script in ("check_web_bundle_budget.py", "test_check_web_bundle_budget.py"):
            self.assertIn(f'python3 "$GITHUB_WORKSPACE/.github/scripts/{script}"', ci)
        production = (WORKFLOWS / "deploy-production.yml").read_text()
        self.assertNotIn("wrangler@", production)
        self.assertIn('version="$("$shim/npx" wrangler --version)"', production)
        self.assertIn('test "$version" = "${WRANGLER_VERSION:?}"', production)
        self.assertIn('printf \'%s\\n\' "$shim" >> "$GITHUB_PATH"', production)
        deploy = (WORKFLOWS / "deploy.yml").read_text()
        self.assertEqual(deploy.count('./check_hyperdrive_cache.sh --config-id "$HYPERDRIVE_ID_STAGING"'), 2)
        self.assertNotIn('--config-id "${{ vars.', deploy)
        leaks = (ROOT / ".github/scripts/gitleaks_history.sh").read_text()
        self.assertIn('if [ "$GITHUB_EVENT_NAME" = pull_request ]; then', leaks)
        self.assertIn('base="refs/remotes/origin/${GITHUB_BASE_REF}"', leaks)
        self.assertNotIn('${{ github.base_ref }}', leaks)

    def test_gitleaks_history_scan_uses_the_fixture_options(self):
        leaks = (ROOT / ".github/scripts/gitleaks_history.sh").read_text()
        self.assertIn("run: bash .github/scripts/gitleaks_history.sh",
                      job((WORKFLOWS / "gitleaks.yml").read_text(), "gitleaks"))
        self.assertIn("GITLEAKS_LOG_OPTS='--text --diff-merges=first-parent HEAD'", leaks)
        scan_name = "# Scan the full history\n"
        fixture_name = "# Self-test history scanning\n"
        self.assertLess(leaks.index(scan_name), leaks.index(fixture_name))
        scan, fixture = leaks.split(scan_name, 1)[1].split(fixture_name, 1)
        for name, step in (("scan", scan), ("fixture", fixture)):
            with self.subTest(step=name):
                self.assertEqual(step.count('"$GITLEAKS_BIN" git '), 1)
                self.assertEqual(step.count('--log-opts='), 1)
                self.assertIn('--log-opts="$GITLEAKS_LOG_OPTS" --ignore-gitleaks-allow', step)

    def test_local_workflows_use_the_same_source_revision(self):
        for path, callee in (("deploy.yml", "e2e-staging.yml"), ("deploy-production.yml", "release.yml")):
            with self.subTest(path=path):
                text = (WORKFLOWS / path).read_text()
                self.assertIn(f"uses: $/.github/workflows/{callee}\n", text)
                self.assertNotIn(f"uses: ./.github/workflows/{callee}", text)

    def test_candidate_evidence_uses_staging_without_a_deployment(self):
        production = (WORKFLOWS / "deploy-production.yml").read_text()
        evidence = job(production, "staging-evidence")
        self.assertIn("    environment:\n      name: staging\n      deployment: false\n", evidence)
        without_presence_checks = re.sub(
            r"secrets\.PRODUCTION_(?:CLOUDFLARE_(?:API_TOKEN|ACCOUNT_ID)"
            r"|EDGE_API_TOKEN|ACCESS_CLIENT_(?:ID|SECRET)|ROLLBACK_(?:CUSTODY|INTENT_KEY)"
            r"|CF_WEB_ANALYTICS_TOKEN) != ''",
            "", evidence,
        )
        self.assertEqual(
            sorted(re.findall(r"secrets\.([A-Z_]+)", without_presence_checks)),
            ["CF_ACCESS_CLIENT_ID", "CF_ACCESS_CLIENT_SECRET", "STAGING_BASE_URL"],
        )
        self.assertIn("persist-credentials: false", evidence)
        self.assertIn('python3 -I ci/staging_admission.py "$mode"', evidence)
        self.assertNotIn("environment:", job(production, "preflight"))
        self.assertIn("      name: production\n", job(production, "deploy-production"))
        self.assertIn("needs: [preflight, staging-evidence]", job(production, "deploy-production"))

    def test_snapshot_spike_is_build_and_recall_only(self):
        text = (WORKFLOWS / "mb-snapshot-spike.yml").read_text()
        self.assertRegex(text, r"(?m)^  workflow_dispatch:$")
        self.assertNotRegex(text, r"(?m)^  (pull_request|pull_request_target|push):")
        self.assertIn("permissions:\n  contents: read", text)
        self.assertNotRegex(text, r"(?m)^\s*(stage|environment|workflow_call):")
        self.assertNotRegex(text, r"\b(secrets|inputs\.stage|CLOUDFLARE_\w+|wrangler)\b")

        spike = job(text, "spike")
        self.assertIn("persist-credentials: false", spike)
        for command in ("bash workers/mb/spike/measure.sh", "python3 workers/mb/spike/recall.py"):
            self.assertRegex(spike, rf"(?m)^[ \t]+{re.escape(command)}[ \t]+")
        self.assertRegex(spike, r"(?m)^ {10}name: mb-snapshot-spike-results$")
        for retired in ("stage.sh", "lifecycle.py", "bench.py", "live-archive"):
            self.assertNotIn(retired, text)

        for helper in ("stage.sh", "lifecycle.py", "test_lifecycle.py"):
            self.assertFalse((ROOT / "workers/mb/spike" / helper).exists())
        ci = (WORKFLOWS / "ci.yml").read_text()
        self.assertNotIn("spike/test_lifecycle.py", ci)
        self.assertNotIn("spike/live-archive", ci)

    def test_regression_suite_is_a_required_ci_step(self):
        ci = (WORKFLOWS / "ci.yml").read_text()
        self.assertIn("python3 .github/scripts/test_workflow_policy_hardening.py", job(ci, "public-text"))
        self.assertIn("public-text", job(ci, "ci-ok"))

    def test_staging_apply_is_agent_dispatchable_and_pinned(self):
        # The authorized agent dispatches this workflow by hand after board
        # approval; it must pin the exact ref, target only staging, never
        # print its credential, and record the receipt as evidence.
        text = (WORKFLOWS / "migrations-staging-apply.yml").read_text()
        triggers = re.search(r"^on:\n(.*?)(?=^\S)", text, re.M | re.S).group(1)
        self.assertIn("workflow_dispatch:", triggers)
        for event in ("pull_request", "push", "schedule"):
            self.assertNotIn(event + ":", triggers)
        for name in ("ref:", "file:", "applied_by:", "board_approval:", "mode:"):
            self.assertIn(name, triggers)
        self.assertIn("group: migrations-staging-apply", text)
        self.assertIn("cancel-in-progress: false", text)
        apply = job(text, "apply")
        self.assertIn("    environment:\n      name: staging\n", apply)
        self.assertIn("ref: ${{ inputs.ref }}", apply)
        # Two checkouts: dispatch-supplied ref as data only, the workflow's
        # own ref as the only executed code.
        self.assertIn("path: data", apply)
        self.assertIn("path: trusted", apply)
        self.assertIn("ref: ${{ github.sha }}", apply)
        self.assertEqual(apply.count("persist-credentials: false"), 2)
        self.assertIn("staging_apply.py", apply)
        self.assertIn("--expect-database", apply)
        self.assertIn("nntunev2_staging", apply)
        self.assertIn("secrets.PLANETSCALE_MIGRATOR_URL_STAGING", apply)
        # The credential is env-only: no echo of the secret and no GITHUB_ENV
        # hand-off of a derived URL (masking would not cover a modified copy).
        self.assertNotIn('echo "$PLANETSCALE', apply)
        self.assertNotIn("$GITHUB_ENV", apply)
        # Main-branch dispatch guard: the trusted code runs only from the
        # protected branch, so a dispatch from any other branch is refused
        # before the checkouts or the credential are reached.
        self.assertIn("WORKFLOW_REF: ${{ github.ref }}", apply)
        self.assertIn('"$WORKFLOW_REF" != "refs/heads/main"', apply)
        self.assertIn("must be dispatched from refs/heads/main; refusing", apply)
        # All driver invocations use -E and -s (no PYTHON* environment and
        # no user site directory) so dispatch-supplied environment cannot
        # reach the trusted driver; any bare python3 invocation fails here.
        self.assertEqual(
            apply.count("python3 -E -s trusted/.github/scripts/staging_apply.py"),
            2,
        )
        self.assertIn("python3 -EsB trusted/.github/scripts/request_fulfilment_database.py staging", apply)
        self.assertEqual(apply.count("python3 "), 3)
        # all-pending walks manifest order and refuses on the first failure.
        self.assertIn("all-pending", apply)
        # The evidence step runs only once apply has started: a refused
        # dispatch (validation, checkout or verify failure) stops before
        # the credential is reached, while a started apply that fails
        # still records evidence.
        self.assertIn("if: always() && steps.apply.conclusion != 'skipped'", apply)

    def test_staging_overlays_require_a_protected_single_dispatch(self):
        text = (WORKFLOWS / "migrations-staging-apply.yml").read_text()
        apply = job(text, "apply")
        self.assertIn(
            'if [[ ( "$MIGRATION_FILE" == private-trial || "$MIGRATION_FILE" == programmatic-ingest )'
            ' && "$APPLY_MODE" == single ]]; then',
            apply,
        )
        self.assertIn(
            "steps.apply.conclusion != 'skipped' && inputs.file != 'private-trial'"
            " && inputs.file != 'programmatic-ingest'",
            apply,
        )
        self.assertIn(
            "inputs.file != 'programmatic-ingest' && secrets.PLANETSCALE_MIGRATOR_URL_STAGING || ''",
            apply,
        )
        self.assertIn(
            "inputs.file == 'programmatic-ingest'"
            " && secrets.PLANETSCALE_PROGRAMMATIC_INGEST_MIGRATOR_URL_STAGING || ''",
            apply,
        )
        for name in ("deploy.yml", "deploy-production.yml"):
            deploy = (WORKFLOWS / name).read_text()
            self.assertNotIn("staging_trial_schema", deploy)
            self.assertNotIn("staging_programmatic_ingest_schema", deploy)
            self.assertNotIn("migrations-staging-apply.yml", deploy)

    def test_isolated_trial_setup_uses_protected_dispatch_and_dedicated_credentials(self):
        name = "staging-trial-isolated-setup.yml"
        text = (WORKFLOWS / name).read_text()
        triggers = re.search(r"^on:\n(.*?)(?=^\S)", text, re.M | re.S).group(1)
        self.assertEqual(re.findall(r"^  (\w+):", triggers, re.M), ["workflow_dispatch"])
        self.assertIn("default: check", triggers)
        self.assertIn("group: migrations-staging-apply", text)
        setup = job(text, "setup")
        self.assertIn("github.ref == 'refs/heads/main' && github.ref_protected && github.workflow_sha == github.sha", setup)
        self.assertIn("    environment:\n      name: staging\n      deployment: false\n", setup)
        self.assertIn('"$REVIEWED_REF" == "$GITHUB_SHA"', setup)
        self.assertIn('test "$(git rev-parse HEAD)" = "$GITHUB_SHA"', setup)
        self.assertIn("persist-credentials: false", setup)
        self.assertIn('staging_trial_role_lifecycle.py "$OPERATION" --isolated', setup)
        self.assertEqual(set(re.findall(r"secrets\.(\w+)", setup)),
                         {f"ISOLATED_TRIAL_{key}" for key in
                          ("TARGET", "ROLE_SCOPE", "OWNER_URL", "EXECUTOR_URL", "READER_URL", "WRITER_URL",
                           "AMBIENT_PLAN", "BRANCH_READ")})
        self.assertIn("default: ''", triggers)
        self.assertIn("if: ${{ !endsWith(inputs.operation, '-ambient') }}", setup)
        self.assertIn("if: ${{ endsWith(inputs.operation, '-ambient') }}", setup)
        self.assertIn("AMBIENT_PLAN_SHA256: ${{ inputs.ambient_plan_sha256 }}", setup)

    def test_staging_readback_is_observation_only(self):
        text = (WORKFLOWS / "migrations-staging-readback.yml").read_text()
        triggers = re.search(r"^on:\n(.*?)(?=^\S)", text, re.M | re.S).group(1)
        self.assertIn("workflow_dispatch:", triggers)
        for event in ("pull_request", "push", "schedule"):
            self.assertNotIn(event + ":", triggers)
        self.assertIn('"$WORKFLOW_REF" == refs/heads/main', text)
        self.assertIn("contents: read", text)
        self.assertIn("environment:\n      name: staging\n      deployment: false", text)
        self.assertEqual(text.count("persist-credentials: false"), 2)
        self.assertIn("ref: ${{ inputs.ref }}", text)
        self.assertIn("ref: ${{ github.sha }}", text)
        self.assertIn("git -C data rev-parse HEAD", text)
        self.assertIn("git -C trusted rev-parse HEAD", text)
        self.assertEqual(text.count("staging_apply.py readback"), 1)
        self.assertEqual(text.count("staging_apply.py audit"), 1)
        self.assertIn("staging_apply.py audit --trusted-root trusted --data-root data", text)
        self.assertIn("AUDIT_RECEIPT: ledger-audit-receipt.json", text)
        self.assertIn("path: ledger-audit-receipt.json", text)
        self.assertIn("default: readback", text)
        self.assertEqual(text.count("if: ${{ inputs.mode == 'audit' }}"), 2)
        self.assertEqual(text.count("if: ${{ inputs.mode == 'readback' }}"), 2)
        for forbidden in ("staging_apply.py apply", "apply_migration.py", "all-pending", "--record-only", "$GITHUB_ENV"):
            self.assertNotIn(forbidden, text)
        self.assertIn("path: readback-receipt.json", text)
        self.assertIn("if-no-files-found: error", text)
        self.assertIn("group: migrations-staging-apply", text)
        self.assertIn("if: ${{ inputs.mode != 'purge-census' }}", text.split("Check out trusted code")[0])
        self.assertIn('test "$REF_PROTECTED" = true', text)
        self.assertIn('test "$WORKFLOW_SHA" = "$TRUSTED_REF"', text)
        census = text.split("- name: Observe staging purge census", 1)[1]
        self.assertEqual(census.count("if: ${{ inputs.mode == 'purge-census' }}"), 2)
        self.assertIn("staging_apply.py purge-census", census)
        self.assertNotRegex(census, r"secrets\.|--data-root")
        self.assertIn("path: purge-census-receipt.json", census)

    def test_provider_preflight_refuses_untrusted_triggers_and_isolates_credentials(self):
        text = (WORKFLOWS / "staging-trial-provider-preflight.yml").read_text()
        triggers = re.search(r"^on:\n(.*?)(?=^\S)", text, re.M | re.S).group(1)
        self.assertEqual(re.findall(r"^  (\w+):", triggers, re.M), ["workflow_dispatch"])
        self.assertRegex(triggers, r"(?m)^      ref:\n[^\n]+\n        type: string\n        required: true$")
        self.assertRegex(triggers, r"(?m)^      scope_sha256:\n[^\n]+\n        type: string\n        required: false$")
        self.assertEqual(re.findall(r"^permissions:\n((?:  [^\n]+\n)+)", text, re.M), ["  contents: read\n"])
        self.assertEqual(re.findall(r"^  ([\w-]+):\n", text.split("\njobs:\n", 1)[1], re.M), ["preflight", "kofra"])
        preflight = job(text, "preflight")
        admission = re.search(r"    if: >-\n(.*?)\n    runs-on:", preflight, re.S).group(1)
        self.assertEqual(" ".join(admission.split()),
                         "${{ inputs.mode == 'versioned' && github.event_name == 'workflow_dispatch' && "
                         "github.repository == 'TogetherWeOwn/nntunev2' && "
                         "github.ref == 'refs/heads/main' && github.ref_protected && "
                         "github.workflow_sha == github.sha && github.run_attempt == 1 }}")
        self.assertIn("environment:\n      name: staging\n      deployment: false", preflight)
        self.assertIn('[[ "$REVIEWED_REF" =~ ^[0-9a-f]{40}$ && "$REVIEWED_REF" == "$GITHUB_SHA" ]]', preflight)
        self.assertIn('[[ "$SCOPE_SHA256" =~ ^[0-9a-f]{64}$ ]]', preflight)
        probe_step = "- name: Run the bound disposable provider probe\n"
        setup, probe_and_report = preflight.split(probe_step)
        probe, report = probe_and_report.split("- name: Report provider preflight outcome\n")
        before_probe = text.split(probe_step)[0]
        self.assertNotIn("secrets.", before_probe + report)
        self.assertIn("ref: ${{ github.sha }}\n          persist-credentials: false", setup)
        self.assertIn('test "$(git rev-parse HEAD)" = "$GITHUB_SHA"', setup)
        self.assertIn("cargo build --locked --manifest-path workers/ingest/Cargo.toml", setup)
        self.assertIn("--no-default-features --features fixture-provider-preflight", setup)
        self.assertIn('"$WASM_BINDGEN_BIN" --target nodejs', setup)
        match, settings = probe.split("          PRIVATE_TRIAL_PREFLIGHT_SCOPE_SHA256:", 1)
        self.assertEqual(" ".join(match.split()), "id: provider_probe env: PRIVATE_TRIAL_PREFLIGHT_PROVIDER_MATCH: >- "
                         "${{ (vars.PRIVATE_PLAYBACK_STAGING_S3_BUCKET != 'nntune-staging' && "
                         "vars.PRIVATE_PLAYBACK_STAGING_S3_ENDPOINT != '' && "
                         "vars.PRIVATE_PLAYBACK_STAGING_S3_ENDPOINT == secrets.PRIVATE_PLAYBACK_STAGING_S3_ENDPOINT && "
                         "vars.PRIVATE_PLAYBACK_STAGING_S3_REGION != '' && "
                         "vars.PRIVATE_PLAYBACK_STAGING_S3_REGION == secrets.PRIVATE_PLAYBACK_STAGING_S3_REGION) || "
                         "(vars.PRIVATE_PLAYBACK_STAGING_S3_BUCKET == 'nntune-staging' && "
                         "vars.KOFRA_S3_BUCKET == 'nntune-staging' && vars.KOFRA_S3_ENDPOINT != '' && "
                         "vars.KOFRA_S3_ENDPOINT == secrets.PRIVATE_PLAYBACK_STAGING_S3_ENDPOINT && "
                         "vars.KOFRA_S3_REGION != '' && "
                         "vars.KOFRA_S3_REGION == secrets.PRIVATE_PLAYBACK_STAGING_S3_REGION) }} "
                         "PRIVATE_TRIAL_PREFLIGHT_BUCKET: ${{ vars.PRIVATE_PLAYBACK_STAGING_S3_BUCKET == "
                         "'nntune-staging' && vars.KOFRA_S3_BUCKET || 'nntunev2-private-fixtures-staging' }}")
        self.assertNotIn("vars.", settings)
        self.assertEqual(re.findall(r"secrets\.(\w+)", settings), [
            "PRIVATE_TRIAL_PREFLIGHT_SCOPE", "PRIVATE_TRIAL_PREFLIGHT_S3",
            "PRIVATE_PLAYBACK_STAGING_S3_ENDPOINT", "PRIVATE_PLAYBACK_STAGING_S3_REGION",
        ])
        self.assertIn("PRIVATE_TRIAL_PREFLIGHT_SCOPE_SHA256: ${{ inputs.scope_sha256 }}", probe)
        self.assertIn('--provider-dispatch "$RUNNER_TEMP/trial-provider-preflight/nntune_ingest.js" 2>/dev/null', probe)
        self.assertEqual(report.split("        run: |\n", 1)[0],
                         "        if: ${{ always() }}\n"
                         "        continue-on-error: true\n"
                         "        env:\n"
                         "          PROBE_OUTCOME: ${{ steps.provider_probe.outcome }}\n")
        self.assertNotRegex(probe + report, r"(?m)^      - ")
        self.assertNotIn("continue-on-error", before_probe + probe)
        kofra = job(text, "kofra")
        self.assertIn("inputs.mode == 'kofra'", kofra)
        self.assertIn("github.ref_protected && github.workflow_sha == github.sha && github.run_attempt == 1", kofra)
        self.assertIn("group: deploy-staging-main", kofra)
        self.assertIn("--if-none-match '*'", kofra)
        self.assertIn("(PreconditionFailed)", kofra)
        self.assertIn('sha256sum "$probe_dir/readback"', kofra)
        self.assertNotIn("delete-object", kofra)
        self.assertNotRegex(text, r"upload-artifact|\b(?:wrangler|psql)\b")

    def test_codeql_reports_on_every_pull_request(self):
        # The code_scanning ruleset waits for CodeQL on every PR; a path filter
        # leaves Rust/docs-only PRs waiting forever.
        text = (WORKFLOWS / "codeql.yml").read_text()
        triggers = re.search(r"^on:\n(.*?)(?=^\S)", text, re.M | re.S).group(1)
        self.assertIn("  pull_request:\n", triggers)
        self.assertNotRegex(triggers, r"(?m)^\s+paths(-ignore)?:")


if __name__ == "__main__":
    unittest.main()
