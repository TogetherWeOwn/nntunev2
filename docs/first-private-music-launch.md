# First private music launch

This procedure is for the first invite-only, music-only release to the owner
and explicitly invited friends and family. Keep public signup, the music-video
interface and live billing outside this release. Use the existing
[private listening controls](ops.md#private-listening-qualification).

Record candidate dispatch readiness in the [pinned candidate template](#pinned-candidate-template).
On an armed push to protected `main`, `deploy.yml` binds the Web, API and
Stream deployments to the same attempt and observes the serving deployments
before and after the private Playwright journey. The journey checks the serving
build through `/api/build` and `/healthz` at both ends. The workflow evaluates
the Playwright evidence against the reviewed contract, requiring cases to pass
without retries. It uploads the attempt-bound receipt only when the evaluator
returns `satisfied`.

Scoped staging access and a live qualifying attempt remain pending. Follow the
[protected staging trial runbook](ops/private-staging-trial.md) for setup,
qualification and cleanup. The admission policy has no approvals, so the
protected job cannot upload a satisfied receipt and the verifier refuses
admission. After successful qualification, the Actions summary exposes the
case names and first-attempt outcomes from that exact attempt as
[contract enrollment review evidence](../ci/staging-admission.md#protected-contract-enrollment-review).
The raw report stays on the runner. Keep enrollment pending until Product
approves applicability and QA separately approves the executable mapping
against the protected live evidence. Enrollment requires a reviewed policy
change. Synthetic receipts are for rehearsal only.

Production preflight requires the separate `PRODUCTION_APP_PROMOTION_ENABLED`
flag. The legacy maintenance bootstrap requires a passing ordinary full journey
and a matching receipt under the approved ordinary contract. An armed private
run skips the ordinary journey. If a reviewed path opens the app lane, the
staging-evidence verifier requires the approved private journey and the exact
staging deployment evidence. That path must also support timely trial cleanup.
Use the [protected first-launch phases](ops/personal-production.md#protected-first-launch-phases)
for the binding-free maintenance artifact, production database and API, and
Access cutover. Keep deployment and release approvals pending in the candidate
record until their evidence is available.
[Staging deploy](../.github/workflows/deploy.yml) ·
[Production preflight](../.github/workflows/deploy-production.yml) ·
[Staging admission policy](../ci/staging-admission-policy.json) ·
[Cancelled production approval rehearsal](ops.md#offline-rehearsal-for-cancelled-production-approval)

## Qualify the candidate

1. Select a full `main` commit SHA and pin its build artifacts. Complete the
   [staging promotion checklist](ops.md#staging-promotion-checklist) using its
   private music E2E box and the shared checks, including the last-good staging
   restore evidence. Record required CI check results and each included PR's
   review clearance on the relevant SHA. Main can keep moving.
2. Pin the successful main-push `deploy.yml` run **and attempt** for that SHA.
   Match successful health proof, actual Web/API/Stream deploy steps, the
   `post-deploy private music journey` and its receipt upload to it. The
   ordinary `post-deploy-e2e` job is skipped while the private arm is set.
   Require matching Web, API and Stream Worker version and deployment IDs at
   both ends of the [private journey](../e2e/README.md#private-music-journey-preparation).
   It must show invite acceptance, upload through Library arrival, play, seek,
   queue, anonymous and unlisted refusal, revoked or expired refusal, and
   video off. Record Product approval of applicability and separate QA approval
   of the executable mapping.
   Run again from the reviewed producer and verifier source if that source or
   the enrolled contract changes. [Admission verifier](../ci/staging-admission.md)
3. Before release review, collect the staging pins from the protected Actions
   run, jobs and attempt-bound artifact. In the supported promotion lane,
   cross-check them against the `verified_private_music_staging` line in
   **Verify candidate deployment and accepted journey receipt**. Stop if the
   verifier refuses, the line is absent, or the SHA, attempt, digests or
   deployment pins differ. Keep the release on the reviewed evidence. If a
   rerun or drift invalidates it, obtain fresh staging evidence and review the
   updated candidate. Complete the protected same-SHA restore and cleanup on
   schedule. After the restore, use its run ID as `staging_restoration_run_id`
   and record the verifier's successful restore pin alongside the accepted
   receipt. An uncovered staging mutation during the evidence window or
   unavailable restore proof keeps promotion pending.
   [Trial cleanup](../e2e/README.md#private-music-journey-preparation)
   For an unusable receipt, use the
   [receipt recovery handoff](#synthetic-handoff-for-an-unusable-receipt).
4. Quiesce launch writes and schema/grant changes. Use the
   [protected read-only database baseline](production-database-bootstrap.md#protected-baseline)
   on the pinned production branch and logical database. Require `empty` and
   confirm there are no live users or member data in the launch scope. Ledger
   and reference rows count as data. An unknown, incomplete or refused result
   stops the release. [Check the saved manifest digest](#check-the-baseline-manifest-offline)
   before carrying the baseline forward. With `rows-present`, use the normal
   fresh backup, isolated restore and exact undo rehearsal for a schema or data
   change.
5. For a verified empty first release, take or qualify a fresh provider snapshot
   of the exact branch and scope before the first schema change, under the
   same write fence. Read back completion, capture time, expiry and coverage
   of the logical database and grants the change relies on. Keep pre-bootstrap
   and pre-schema snapshots distinct when their recovery targets differ. If
   writes could have resumed after the baseline, repeat it and re-qualify the
   snapshot. The empty-first-release path requires no restore rehearsal.
   Reconcile the current migration manifest and ledger and check the
   [post-migration schema inventory](production-database-bootstrap.md#post-migration-schema-inventory)
   before app cutover.
   [Snapshot and metering](production-database-bootstrap.md#snapshot-and-metering)
6. Verify the binding-free maintenance fallback, private Access route and
   backend/media switch-off. Commission an independent cross-family production
   release reviewer to review the exact SHA, staging attempt, database evidence,
   switch-off and watch plan. Require explicit `APPROVE` on those pins and record
   the decision. This is separate from the PR reviewers' source approval.
   Dispatch only through the supported protected workflow with the existing
   environment and credential custodians. [Production release gates](../CONTRIBUTING.md#production-releases)

### Check the baseline manifest offline

Verify the protected baseline job's run, attempt, successful conclusion and
`empty` verdict. The [baseline job](../.github/workflows/deploy-database-baseline.yml)
checks out the run's source SHA. Set `baseline_source_sha` to that full SHA
under **Production baseline**. Use a full local clone containing both pinned
commits and manifest blobs. Define this helper in the Bash shell used for each
step.

```bash
manifest_digest() (
  [[ ${1-} =~ ^[0-9a-f]{40}$ ]] || exit 1
  set -o pipefail
  manifest_hash=$(git --no-replace-objects cat-file blob \
    "${1}:migrations/manifest.toml" | sha256sum) || exit 1
  printf '%s\n' "${manifest_hash%% *}"
)
```

Record the successful output of `manifest_digest "${baseline_source_sha:?}"`
as the manifest digest under **Production baseline**.

To verify the handoff, set `candidate_sha` to the full commit under **Candidate**
and `baseline_manifest_sha256` to the saved digest. Verify the saved digest
against both the protected run's source and the candidate commit.

```bash
(
  baseline_digest=$(manifest_digest "${baseline_source_sha:?}") || exit 1
  candidate_digest=$(manifest_digest "${candidate_sha:?}") || exit 1
  test "$baseline_digest" = "${baseline_manifest_sha256:?}" &&
    test "$candidate_digest" = "$baseline_manifest_sha256"
)
```

For a synthetic rehearsal, keep the candidate, protected run and attempt,
branch, database OID, reader, required catalog objects and successful `empty`
verdict fixed. Compare two saved handoffs against the same candidate.

| Saved manifest digest | Result and next step |
| --- | --- |
| Digest from an earlier manifest revision with the same required catalog objects. | The comparison exits nonzero. Keep baseline evidence pending and migration closed. Read the pinned attempt's job and source SHA and repeat the offline capture. Correct the saved digest only if the verified attempt's digest matches the candidate and the saved value was recorded in error. |
| Digest of the manifest at both `baseline_source_sha` and `candidate_sha`. | The comparison exits zero. With the other baseline evidence verified, carry it forward to snapshot verification. |

Keep the handoff pending if either pinned manifest cannot be read. A digest
match verifies the manifest pin. The protected run's verdict and provenance,
catalog coverage and reader retirement still require their existing evidence.

### Offline handoff example after a rerun

In this synthetic handoff, `deploy.yml` reruns the same `<sha>` under the same
`<run-id>`. The run-level artifact listing can contain receipts from multiple
attempts.

| Artifact name | Handoff disposition |
| --- | --- |
| `staging-admission-<sha>-<run-id>-1-private-music` | Historical evidence from attempt 1, which the rerun superseded. |
| `staging-admission-<sha>-<run-id>-<current-attempt>-private-music` | Use for verification when the run and required jobs identify the current attempt and exactly one artifact has this name. |

If the handoff only identifies the run ID, the attempt records disagree, or
the selected attempt has no unique matching artifact, record **Staging
admission** as Pending and **Dispatch readiness** as Blocked. Resolve the
attempt and artifact from the same protected run before resuming step 3.
The name selects the artifact for verification. The verifier still checks
the archive digest and the receipt's own SHA, run ID and attempt.

If attempt 2 reran only `staging-ingest`, the run can show green while the
private journey and its Web, API and Stream deployments still belong to attempt
1. Record attempt 2, the job that reran and the missing same-attempt jobs in the
candidate record. Keep **Staging admission** Pending and **Dispatch readiness**
Blocked. Follow the [unusable receipt handoff](#synthetic-handoff-for-an-unusable-receipt)
to qualify a complete replacement attempt.

### Synthetic handoff for an unusable receipt

For candidate `<sha>`, record the `deploy.yml` run, attempt, available job
references and fixture pins in the private release record. The examples below
describe evidence failures. Leave any journey case without its own verified
verdict Pending. In each case, record **Staging admission** as Pending and
**Dispatch readiness** as Blocked.

| Receipt failure | What to record and do |
| --- | --- |
| Expired evidence | Record that the selected attempt's artifact expired, even if its journey job passed. Qualify a replacement attempt. |
| Interrupted recording or upload | Record where the attempt stopped. If the run, private journey job, receipt recording or upload ended without success, qualify a replacement attempt even if Actions lists a matching artifact. |
| SHA-256 mismatch | Record the verifier refusal when the downloaded ZIP differs from the Actions digest. Repeat qualification step 3 through the authorized Actions read path if the same artifact and attempt are still eligible. If the mismatch persists or the evidence is no longer eligible, qualify a replacement attempt. |

Keep scheduled [trial cleanup](ops/private-staging-trial.md#retire-and-recover)
on time. For a replacement, reconcile the prior invite, upload, publication
and fixture pins before using
[fresh single-use inputs](ops/private-staging-trial.md#setup-and-trial).

During the next approved staging window, use **Re-run all jobs** only within
GitHub's 30-day rerun window and if the original protected push uses the
`deploy-staging-main` lock. Follow the
[staging rollback procedure](ops.md#staging-deploy-lock-cutover-and-rollback)
before starting the rerun. Pause merges, pushes and other staging reruns,
drain active and queued deploys through post-deploy E2E, and keep the pause
until the rerun finishes and staging serves the pinned SHA. If those conditions
cannot be met, use a fresh protected push to `main` during an approved staging
window and pin its reviewed SHA.

Repeat [qualification steps 1–3](#qualify-the-candidate) on the selected build.
Require successful deployment and journey jobs, a pass without a Playwright
retry for every required case, and the verified receipt from one complete
protected main-push `deploy.yml` attempt.
[Select the replacement receipt by attempt](#offline-handoff-example-after-a-rerun).
Keep the original evidence under its own attempt. Record the selected run,
attempt and artifact digest when the verifier emits matching staging pins.

## Staging rollback rehearsal with launch readback pending

This offline example uses placeholders. The maintenance seed was recorded
earlier. The application candidate's release decision is `Pending` while the
operator checks that fallback before dispatch.

| Record | Example entry |
| --- | --- |
| Staging rollback rehearsal | **Passed.** Push-triggered staging `deploy.yml` run `<staging-run>` had `staging-web` conclude `success` on `<last-good-staging-sha>`. [**Re-run all jobs**](ops.md#staging-deploy-lock-cutover-and-rollback) produced attempt `<attempt>` with `staging-web` at `success`, passing health and the matching SHA from staging `/api/build`. |
| Launch maintenance target | The maintenance seed record pins production Worker ID `<worker-id>` (`nntune-web`), `<maintenance-deployment>` and `<maintenance-version>` at 100%. |
| Launch serving readback | **Missing.** The current launch allocation is unavailable. In the disagreement variant, the latest launch deployment reports 100% on `<other-launch-version>`. |
| Handoff | In either variant, retain the staging pass, leave verification of the maintenance fallback open and keep the release decision `Pending`. |

The next serving readback is the complete deployment history for the pinned
Worker ID (`nntune-web`) in the pinned production account. Confirm that the
current deployment is `<maintenance-deployment>` and serves
`<maintenance-version>` at 100%, then continue the existing fallback checks.
[Protected recovery](ops.md#protected-production-worker-recovery) ·
[Switch-off verification](#switch-off-and-verify)

## Switch off and verify

Before promotion, name the executor and backup and pin the protected control
for each surface. Verify the maintenance seed's Worker, deployment, version,
seed SHA and module digest, including `503`, `Cache-Control: no-store` and
`X-Robots-Tag: noindex` on its isolated path. Freeze Worker, route, DNS and
Access writers as required by [protected recovery](ops.md#protected-production-worker-recovery).

1. Close new admission at the approved Access and invite controls and disable
   new deployments. Keep the private restriction in force. Unsetting
   `PRIVATE_LISTENING_COHORT` by itself returns playback to the paid gate.
2. A failed final smoke uses the same-job restore when the allocation is pinned.
   For a regression during the watch or an interruption at 5%, 50%, or 100%,
   use a fresh `deploy-production.yml` dispatch on `main` with
   `mode=recover-worker`, the promoted `sha` and the original `recovery_run_id`
   (attempt 1). Retain the accepted SHA, original hostname, rollback custody,
   sealed intent, key and writer freeze through readback.
   On an ambiguous result reconcile allocation, reservation and audit before
   any retry. [Protected recovery](https://github.com/TogetherWeOwn/nntunev2/pull/1783)
3. Read back the pinned maintenance version at 100%, private Access denials
   and the maintenance response through an authorized probe.
   From the pinned Worker's deployment history, record the ID of the deployment
   whose recovery marker and preceding rollout history match the selected
   recovery attempt. See the [allocation readback example](ops/first-release-recovery-example.md#evidence-allocation).
   Match the serving deployment ID from the provider readback accompanying
   the probe to that recorded ID.
   If the IDs differ, keep switch-off **Pending** and the writer freeze
   in place. Repeat the authorized maintenance readback for the recorded
   recovery deployment.
   Use the separately approved backend controls to stop new grants and verify
   direct API and media denial, including across existing sessions and a
   previously issued media grant. A signed grant can survive cohort revocation
   until expiry. Keep the service fenced and verify denial before declaring
   switch-off complete.
   Preserve the database and snapshot. Record the job, allocation and denial
   readbacks and then retire the temporary release-window controls.

See the [synthetic post-recovery handoff](ops/first-release-recovery-example.md)
for an example of recording the serving build and the pending release decision.

### Read the recorded rollback attempt before jobs appear

In this example the operator has already identified the exact `recover-worker`
dispatch for the reviewed SHA and original rollout. The recorded rollback is
run `102`, attempt `1`, in the synthetic repository `example/fixture`. Read both
`GET /repos/example/fixture/actions/runs/102/attempts/1` and
`GET /repos/example/fixture/actions/runs/102/attempts/1/jobs`. Confirm the status
response identifies the recorded run and attempt. Both reads succeeded and the
complete jobs response is `{"total_count":0,"jobs":[]}`.

| Actions run status | Verification entry | Next action |
| --- | --- | --- |
| `pending` | **Pending**. Actions has yet to list any jobs. | Repeat the status and jobs reads for `102/1`. |
| `completed` | **Missing required verification**. The terminal run has no recovery job evidence. | Reconcile the missing `recover-worker` evidence for `102/1` under the protected recovery procedure above. |

Keep switch-off **Pending**, the recorded run and attempt, and the writer
freeze in both cases. Do not dispatch another recovery or rerun the workflow
from this readback. Switch-off requires the recovery job, pinned serving
allocation and denial evidence in step 3.

## Watch the first 30 minutes

Assign a named watcher and a backup with recovery access before promotion.
Start the watch at the UTC `completed_at` of the successful **Verify production
serves the promoted build** step in the pinned run and attempt's
`deploy-production` job. Use the attempt-scoped Actions jobs readback
(`actions/runs/{run_id}/attempts/{attempt_number}/jobs`) for that timestamp.
Pair the smoke result with the successful **Pin the final deployment before
final smoke** step in the same job. In the opening readback, use the pinned
production Web Worker's complete deployment history. Match the version tagged
`<sha>-<run-id>-<attempt>` and take the deployment ID from the current 100%
allocation, immediately preceded by the matching 5% and 50% rollout stages
in rollout order. Record the deployment and version IDs, candidate SHA, run ID
and attempt, and job evidence in the private release record.

Keep the start pending if either the smoke or allocation evidence is missing.
Exclude time and observations from staging, preflight, gradual promotion and
earlier release attempts, including attempts of the same SHA. Begin the
opening readback at successful smoke and record it before the first five-minute
boundary, then record UTC and results every five minutes and at close. Each
readback confirms the deployment and version at 100%, the serving Web and API
identities, health/readiness, authorized private listening, expected denials,
and Web/API/Stream errors against the pre-recorded baseline and error
threshold. Keep media probes to the approved synthetic fixture. Record only
outcomes and safe evidence links. The watcher and backup cover the whole
window. The watcher needs usable error and health readbacks even if automatic
alerts are unavailable.

Switch off immediately on build drift, failed health, loss of expected access
control, broken authorized playback or a breached error threshold. Treat lost
coverage as a failed watch and invoke the switch-off plan. Record the trigger,
time, recovery outcome and final allocation. A successful watch has healthy
readbacks throughout and closes at least 30 minutes after the recorded smoke
completion. Record the outcome in the release thread and product log.
[Observability runbook](runbook-observability.md)

### Rehearse the paired backend readback offline

Run `python3 -I -B -m unittest discover -s .github/scripts -p test_production_backend_readback.py -v`
to exercise the [release caller](../.github/scripts/production_backend_readback.py)
with synthetic provider responses. It takes the reviewed candidate SHA, the
reviewed provider account, and a `WorkerPin` for each of `nntune-api` and
`nntune-stream`. Get both Workers' build, version and deployment IDs from
their reviewed publication evidence, independently of the readback. The
existing Web promotion receipt supplies only Web evidence.

The caller requires a silent, uncached reader that returns the decoded
provider result and enforces the supplied monotonic deadline through the
entire request. A match returns exit status 0. A refusal returns 1. Both
print only a verdict and any applicable fixed backend and reason labels.
The rehearsal has no live reader or deploy hook. A match describes serving
allocations at the time of the readback. Health, access and admission use
their existing checks.

### Check the observation record offline

Run `python3 ci/production_observation.py pins.json watch.json` on two private
outcome records. Collect the pins separately from the watch, using the accepted
release record and the protected rollout evidence. The verifier reads local
files and returns success only for a complete, healthy watch. The operator
still confirms that each evidence link resolves and supports the recorded outcome.
Use the [watch start evidence above](#watch-the-first-30-minutes) for
`final_smoke.completed_at`. The offline job link check only matches the
release run ID, so confirm the job and step in the pinned attempt.

Both JSON objects use `schema: 1`. Use UTC timestamps with seconds and a `Z` or
`+00:00` suffix. Private evidence links are same-record anchors of the form
`#evidence-<lowercase-slug>`, pointing to sections of the private release record
with the backing evidence. Keep raw logs, credentials, member identifiers and
provider connection details out of these inputs.

| `pins.json` field | Contents |
| --- | --- |
| `candidate` | Full `sha` and expected `api_sha`, decimal strings `run_id` and `run_attempt`, and UUIDs `promoted_version_id` and `deployment_id` |
| `final_smoke` | Candidate fields except `api_sha`, `allocation_percent` of `100`, `outcome` of `success`, `completed_at`, and `evidence` linking to the same run's Actions job |
| `error_policy` | `recorded_at` before smoke completion and `evidence` for the pre-recorded Web/API/Stream baseline and thresholds |

| `watch.json` field | Contents |
| --- | --- |
| `run_id`, `run_attempt`, `error_policy_evidence` | The pinned run and attempt strings and the pinned error policy link |
| `watcher`, `backup` | Each has a distinct operator `name` (use the canonical handle), `from`, `through`, `recovery_access` of `confirmed` and an `evidence` link for the assignment and access covering the whole watch |
| `closed_at`, `result` | Time of the closing readback and the recorded `satisfied` disposition |
| `samples` | Start the opening readback at successful smoke and record it before the first five-minute boundary. Keep consecutive readbacks at most five minutes apart and the last exactly at `closed_at`, at least 30 minutes after smoke |

Each sample has `observed_at`, `web_sha`, `api_sha`, `promoted_version_id`,
`deployment_id`, `allocation_percent`, `evidence` and a `readbacks` object.
Record `health`, `readiness`, `authorized_playback` and `expected_denials` as
`passed` only when confirmed. Record `web_errors`, `api_errors` and
`stream_errors` as `within-threshold` only when usable readbacks confirm it
against the pinned baseline and thresholds. A missing or unsuccessful check
refuses the record. The [synthetic fixtures](../ci/test_production_observation.py)
show the field values and successful and refused records.

## Pinned candidate template

Copy this into the private release record. Fill the evidence before dispatch
and append the rollout and watch results as they happen. Use private references
for provider targets, custody and baselines. Keep secrets, member identifiers,
raw diagnostics and connection details out of the record. The
[offline verifier fixtures](../ci/test_staging_admission.py) contain synthetic
receipts for rehearsing the staging section only.

Before dispatch, record `<candidate-sha>` under **Candidate** and
`<private-maintenance-seed-evidence>` under **Protected switch-off**. Leave the
rollback artifact reference pending until the original rollout uploads
`production-rollback-intent-<original-rollout-run-id>-1` before shifting traffic.
Add its private link alongside the seed evidence. Protected recovery uses the
sealed intent from attempt 1 of that rollout.

After successful final smoke, the [promotion proof](ops.md#production-promotion-publishes-a-calver-release)
uses the separate `production-promotion-<candidate-sha>-<original-rollout-run-id>-1`
receipt for release publication.

| Item | Pin or evidence to record |
| --- | --- |
| Candidate | Full main SHA, artifact digest(s), exact-head required checks and per-PR review references |
| Staging attempt | `deploy.yml` run URL, run ID, attempt, health and private journey job URLs and conclusions, staging window and disable-deploy timing |
| Staging admission | Artifact name and Actions digest, opening and closing UTC, Web/API/Stream Worker, build SHA, version and deployment IDs, contract/policy/manifest digests, Product and QA references, final verifier job URL and pin match |
| Staging rollback | Last-good SHA, run/attempt, restore and identity readback |
| Production baseline | Protected source SHA, run/attempt and job URL, private provider branch and logical DB/OID reference, manifest digest, read time and `empty` verdict, separate no-live-user/data confirmation, writer fence and custodian |
| Pre-schema snapshot | Private snapshot reference, capture and completion UTC, branch and restore scope, expiry, verification reference and first schema apply boundary |
| Post-migration schema inventory | Successful protected migration run and attempt, launch branch and database OID, reconciled inventory reference, readback time and offline consistency verdict |
| Protected switch-off | Executors and protected controls for Access/invites and API/media, private seed evidence for the verified maintenance Worker/deployment/version/seed SHA/module digest, sealed intent custody reference and original rollout artifact link when published, expected denials and grant expiry boundary |
| Release review and dispatch | Independent reviewer, decision (initially `Pending`, then `APPROVE` or `BLOCK`), UTC and review reference for the pinned SHA and staging attempt, protected workflow and rollout run/attempt, final deployment/version and smoke result |
| Dispatch readiness | Pending while an applicable journey case lacks a verdict or safe evidence reference from the pinned staging attempt, unless qualification identifies a blocker. Record Blocked for a blocker such as a failed applicable case or a [required staging receipt that cannot be verified](../ci/staging-admission.md#synthetic-handoff-when-actions-evidence-is-unavailable). Record Ready only after the [existing qualification steps](#qualify-the-candidate) are satisfied and every applicable case has a passing verdict and safe reference. Cite the evidence or blocker. |
| Health watch and recovery | Watcher, backup, UTC completion of successful final smoke from the pinned rollout job as the watch start, job evidence, closing readback UTC, health and error baseline/threshold, readback schedule and results. Actual disposition pending until the [watch](#watch-the-first-30-minutes) or [switch-off](#switch-off-and-verify) has an outcome. Record the watch result when run and whether recovery was invoked. If used, record the trigger and UTC, recovery attempt and outcome, denial and final allocation readbacks. Link the release thread and product log entries. |

When a scheduled readback is still pending during the watch, name the check
and its scheduled UTC time in the private release handoff. For example, “The
Stream error threshold readback scheduled for 12:15 UTC is `Pending`. The
release disposition is `Pending`.”

### Rehearse the artifact handoff offline

Keep the staging and production run IDs distinct. Each carries its own attempt
number and artifact digest. Retain the complete staging receipt and the
verified staging pins in the candidate record.

| Artifact | File | Handoff |
| --- | --- | --- |
| `staging-admission-<candidate-sha>-<staging-run-id>-<staging-attempt>-private-music` | `staging-admission.json` | The staging verifier binds the candidate SHA to the attempt, serving deployments and contract. The protected rollout uses that same candidate SHA. |
| `production-promotion-<candidate-sha>-<original-rollout-run-id>-1` | `promotion.json` | After final smoke, the receipt records the promoted version UUID. Its `sha` and `run_id` are the existing recovery inputs `sha` and `recovery_run_id` for the successful rollout. |
| `production-rollback-intent-<original-rollout-run-id>-1` | `production-rollback-intent.sealed` | `recover-worker` uses `admit-recovery` to verify and load the original artifact. `prepare-recovery` uses its sealed candidate and maintenance identities with the original custody and checks the current allocation. |

The [staging admission fixture](../ci/test_staging_admission.py) verifies the
private staging pins, and the [first-release handoff fixture](../ci/test-production-maintenance.mjs)
uses the production receipt writer and the existing recovery caller with
synthetic IDs. The fixture checks that recovery receives the original sealed
bytes and prepares the allocation without a write. Keep artifact links and
the protected custody reference in the release record. The current application
promotion preflight is closed.

### Personal-use exit assessment

Complete this assessment in the protected release thread. Use the **Staging
attempt** and **Staging admission** fields above for the same-build evidence.
Record pass or fail only when the protected attempt supplies a case-level
verdict. Cite the case ID and a safe reference to that verdict in the accepted
receipt or protected job evidence. An aggregate job verdict leaves each case
Pending until its own verdict and safe reference are available.
See the [journey assertions](../ci/staging-admission.md#draft-contract-for-the-first-private-music-release).
Record **Paid qualification** separately in the protected release thread.
When the pinned private candidate meets the requirements above, record
**Dispatch readiness** as Ready even if paid qualification is still Pending
under the [paid acceptance checklist](paid-invite-acceptance.md).

For an offline rehearsal, fill a separate copy of the record with synthetic
outcomes and references. Keep the rehearsal Pending if an applicable journey
case lacks a verdict or safe reference. Record the rehearsal as complete once
the synthetic record satisfies the existing pre-dispatch requirements. Use
protected evidence for dispatch readiness in the actual candidate record.

- **Private invite scope:** Pending. Record the approved scope and access window
  for the owner and explicitly invited friends and family.
- **Unresolved issues and applicability:** Pending. Record each open issue or
  evidence gap, whether it applies to this invite scope, its effect on the
  decision and a safe reference. Use the **Staging rollback** and **Protected
  switch-off** fields above for recovery readiness and any known limits.

| Journey outcome | Result | Safe evidence reference |
| --- | --- | --- |
| `invite-acceptance` | Pending | — |
| `upload-to-library` | Pending | — |
| `play` | Pending | — |
| `seek` | Pending | — |
| `queue` | Pending | — |
| `anonymous-refused` | Pending | — |
| `unlisted-refused` | Pending | — |
| `revoked-or-expired-refused` | Pending | — |
| `video-off` | Pending | — |

### Offline handoff example with a skipped step

In this synthetic rehearsal, eight journey cases have passing observations
from one attempt. The operator deliberately skips `seek` when the time
reserved for the manual playback check runs out.

| Handoff item | Synthetic entry |
| --- | --- |
| Journey outcome `seek` | Pending |
| Unresolved issues and applicability | `seek` applies and was deliberately skipped. The manual playback check ran out of time. |
| Rehearsal verdict | Pending. Remaining step is `seek`. In the next offline rehearsal, pause playback, seek mid-track, resume playback and verify it advances from the sought position. |

The offline admission fixture returns `incomplete` and names `seek` as the
only incomplete case.
[Synthetic fixture](../ci/test_staging_admission.py)
