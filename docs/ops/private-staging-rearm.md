# Re-arm Kofra private playback on staging (CEIL-PLAY A/B)

This runbook restores the private staging trial setup that Rank 168 withdrew
on 2026-12-03, for one purpose: armed `/play` traffic on
`nntune-stream-staging` against the Kofra bucket `nntune-staging`, measured
with `PRIVATE_PLAYBACK_STAGING_PIPELINED_FIRST_BYTE` unset (run A) and then
`true` (run B). The full trial procedure stays in
[First private staging trial](private-staging-trial.md). This page lists
only what is missing now, with exact values and a rollback for each item.

Start only when no staging write freeze is active and the staging window is
agreed with the other staging holders (headless playback, programmatic
ingest rehearsal). Rank 168 dropped the isolated database, its origin, the
five trial Hyperdrive configs and the six test roles. Do not reuse any of
their IDs.

## 1. Owner and provider items (hard prerequisites)

These need provider access, a recorded approval or possibly new spending, so
the trial operator cannot do them alone.

| Item | Exact requirement | Rollback |
| --- | --- | --- |
| Isolated database, origin and two logins | Setup steps 1–3 of the [trial runbook](private-staging-trial.md#setup-and-trial), including the catalog preflight and ACL preparation | Withdraw access, step 2 of [Retire and recover](private-staging-trial.md#retire-and-recover) |
| `board_approval` reference | Matches `^[A-Za-z0-9._/-]{1,200}$`; required by every `staging-trial-isolated-setup` dispatch (`check`, `grant`, `verify-overlay`) | None; keep the record |
| Five cache-disabled trial Hyperdrive configs | One each for `UPLOAD`, `AUTH`, `PUBLISH`, `ENROLL`, `APP`, all on the new isolated origin | Delete the five configs after `fence` and `retire` |
| Trial schema | `migrations-staging-apply` with `file=private-trial` and the `PRIVATE_TRIAL_SCHEMA_{WRITER,READER}_ROLE` inputs | Retire with the database |

## 2. Secrets (names only)

Present in the `staging` environment and kept as they are:
`KOFRA_S3_RW_ACCESS_KEY_ID`, `KOFRA_S3_RW_SECRET_ACCESS_KEY`,
`KOFRA_S3_RO_ACCESS_KEY_ID`, `KOFRA_S3_RO_SECRET_ACCESS_KEY` (the two pairs
must differ), `ISOLATED_TRIAL_OWNER_URL`, `ISOLATED_TRIAL_AMBIENT_PLAN`,
`ISOLATED_TRIAL_BRANCH_READ`.

To add in the `staging` environment. Rollback: delete each one after
withdrawal.

- `ISOLATED_TRIAL_TARGET`, `ISOLATED_TRIAL_ROLE_SCOPE`,
  `ISOLATED_TRIAL_EXECUTOR_URL`, `ISOLATED_TRIAL_READER_URL`,
  `ISOLATED_TRIAL_WRITER_URL`. `staging-trial-isolated-setup` reads
  `ISOLATED_TRIAL_TARGET` as a secret, not a variable.
- `PRIVATE_TRIAL_IDENTITY_TOKEN` and `SELFHOST_TRIAL_PINS`, for the identity
  probes.
- `PRIVATE_MUSIC_STAGE_FIXTURE`. It is single-use, so stage a fresh value
  for each armed journey.

Worker secrets, checked by name in the Cloudflare dashboard before run A:

- On `nntune-stream-staging` and `nntune-api-staging`:
  `PRIVATE_PLAYBACK_ROOT_KEY` (64 hex), `PRIVATE_PLAYBACK_CUSTODY_SECRET`
  (at least 32 characters) and `PLAY_GRANT_SECRET`, with the same values on
  both Workers.
- On the API only: `PRIVATE_LISTENING_COHORT`,
  `PRIVATE_TRIAL_DATABASE_OID`, `PRIVATE_TRIAL_MIRROR_EVIDENCE`,
  `PRIVATE_TRIAL_UPLOAD_{TARGET,BEARER,PEPPER,PEPPER_VERSION}` and
  `PRIVATE_TRIAL_APP_DB_ROLE`.

Rollback: delete the API-only trial secrets after withdrawal. Keep the shared
playback custody secrets, because headless playback also uses
`PLAY_GRANT_SECRET`.

## 3. Variables

Set these at repository scope. The four arm variables in the second table
must be **absent**, not `false`, for a `bootstrap` or `restore` dispatch:
the gate requires them empty.

| Variable | Run A / run B value | Validated by | Rollback |
| --- | --- | --- | --- |
| `PRIVATE_PLAYBACK_STAGING_S3_BUCKET` | `nntune-staging` | `staging_stream_config.py` `PRIVATE_SETTINGS` | delete |
| `PRIVATE_PLAYBACK_STAGING_S3_CONFIGURATION` | UUIDv4 of the new provider configuration row | `UUID_V4` | delete |
| `PRIVATE_PLAYBACK_STAGING_ROOT_VERSION` | UUIDv4 recorded with the new `PRIVATE_PLAYBACK_ROOT_KEY` | `UUID_V4` | delete |
| `PRIVATE_PLAYBACK_STAGING_ENVIRONMENT` | UUIDv4 of the new isolated environment row | `API_SETTINGS` | delete |
| `PRIVATE_PLAYBACK_STAGING_LIBRARY` | UUIDv4 of the new isolated Library row | `API_SETTINGS` | delete |
| `PRIVATE_TRIAL_{UPLOAD,AUTH,PUBLISH,ENROLL,APP}_DB_STAGING_ID` | The five new Hyperdrive IDs, `[0-9a-f]{32}`, each distinct from `binding_manifest.toml` | `staging_stream_config.py` trial checks | delete |
| `STREAM_SERVICE_STAGING` | `nntune-stream-staging` | API config check | may stay |
| `PRIVATE_PLAYBACK_STAGING_PIPELINED_FIRST_BYTE` | A: **unset**; B: `true` | gate step `Validate the pipelined first-byte selector` | delete |
| `PRIVATE_PLAYBACK_STAGING_READ_OBSERVATION` | unset | gate | delete |

Kofra endpoint and region come from the `staging` environment's
`KOFRA_S3_ENDPOINT=https://s3.kofra.app` and `KOFRA_S3_REGION=us-east-1`,
which are already set. Leave `PRIVATE_PLAYBACK_STAGING_S3_ENDPOINT` and
`PRIVATE_PLAYBACK_STAGING_S3_REGION` unset.

Arm variables: keep them absent for the A/B runs below.

| Variable | A/B value | Rollback |
| --- | --- | --- |
| `PRIVATE_PLAYBACK_STAGING_ENABLED` | absent (the bootstrap dispatch arms it) | delete |
| `PRIVATE_TRIAL_UPLOAD_STAGING_ENABLED` | absent (the bootstrap dispatch arms it) | delete |
| `PRIVATE_MUSIC_STAGING_JOURNEY` | absent | delete |
| `STREAM_STAGING_DEPLOY_ENABLED` | absent (the bootstrap dispatch forces the Stream deploy) | delete |

## 4. Sequence

1. Complete sections 1–3 and the identity probes
   (`private_trial_identity_mode=upload`, then `all`, then `app`) on the
   current protected `main`.
2. Dispatch `staging-trial-provider-preflight` with `mode=kofra` on the
   current `main` tip. Require a pass.
3. **Run A.** With `PRIVATE_PLAYBACK_STAGING_PIPELINED_FIRST_BYTE` unset,
   dispatch `deploy.yml` from protected `main` with
   `private_trial_prepare_mode=bootstrap` and `private_trial_prepare_ref` set
   to the full `main` SHA. Require first-attempt API, Stream and Web success.
   The Stream job summary must show the Kofra bucket and no
   `PRIVATE_PLAYBACK_PIPELINED_FIRST_BYTE`.
4. Prepare the synthetic owner and companion as in
   [Prepare the synthetic accounts and companion](private-staging-trial.md#prepare-the-synthetic-accounts-and-companion-on-protected-staging).
   The companion upload lands in `nntune-staging` and is retained; the app
   has no Kofra delete path.
5. Measure run A (section 5).
6. **Run B.** Set `PRIVATE_PLAYBACK_STAGING_PIPELINED_FIRST_BYTE=true`. If
   `main` has not moved, dispatch the same `bootstrap` again. The rerun must
   be a new run, because the gate requires attempt 1. Confirm that the Stream
   summary shows `PRIVATE_PLAYBACK_PIPELINED_FIRST_BYTE = "true"`, then
   measure again with the same companion and client. If `main` moved, run
   `restore` first and repeat from step 3 on the new tip.
7. Restore (section 6).

## 5. Measurement

Use the same client host, track and range for both runs, and interleave
nothing else on staging during them.

- **Client time to first byte:** at least 30 plays per run. Start each play
  through the API (`POST /v1/plays` for a headless key, or the browser
  playback relay under `/v1/plays/media/`) and time the media request with
  `curl -o /dev/null -w '%{time_starttransfer}'`, using
  `range: bytes=0-0` and a fresh grant per play. Record p50 and p95.
- **Server wall time:** Stream staging logs every invocation at sampling
  1.0. Read the `stream.request.served` `duration_ms` for the same plays.
  Record p50 and p95.
- Record the Stream version ID, deployment ID and `BUILD_SHA` from each
  run's Stream job summary.

The offline harness `workers/stream/tests/fixtures/first_byte_measure.cjs`
gives the expected shape. It runs the same Stream WASM handler against a
disposable HTTPS S3 origin with injected latency.

## 6. Restore and rollback

1. Delete `PRIVATE_PLAYBACK_STAGING_PIPELINED_FIRST_BYTE`,
   `PRIVATE_PLAYBACK_STAGING_READ_OBSERVATION`, the listening cohort and the
   unused `PRIVATE_MUSIC_STAGE_FIXTURE`. Revoke the synthetic owner session
   and drain armed runs.
2. Dispatch `deploy.yml` with `private_trial_prepare_mode=restore` and the
   current full `main` SHA. Require first-attempt API, Stream and Web
   readbacks, with Stream reporting `private_playback_enabled=false`.
3. When no further run is planned, follow
   [Retire and recover](private-staging-trial.md#retire-and-recover). Then
   delete the section 3 variables and the section 2 trial secrets.

`docs/ops.md` (private Stream staging) restores with
`STREAM_STAGING_DEPLOY_ENABLED=true` and a fresh push instead. That path
applies to the push-armed journey. A `restore` dispatch refuses while
`STREAM_STAGING_DEPLOY_ENABLED` is set.
