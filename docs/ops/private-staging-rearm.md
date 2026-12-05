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

The current trial target is the dedicated stock PostgreSQL database. The
PlanetScale two-login path (`staging-trial-isolated-setup`) does not apply
to it.

| Item | Exact requirement | Rollback |
| --- | --- | --- |
| Approval and staging window | A recorded owner or board approval that covers the window and any new spending | None; keep the record |
| C0 capacity | The C0 Access and Tunnel capacity check in [Stock PostgreSQL trial preflight](stock-postgresql-trial-preflight.md#c0-access-and-tunnel-capacity). This run needs five Hyperdrive configs, including `APP`, so require a complete count of **20 existing configs or fewer** against the limit of 25, not the 21 that [Stage C2](private-staging-trial.md#stage-c2-hyperdrive-origin-connection) allows for four | None |
| C1 stock target | A new PostgreSQL container, connector, Tunnel, DNS records, operator and serving Access apps, and origin CA, provisioned with fresh target-bound inputs, plus the reviewed catalog apply, as in [Stage C2](private-staging-trial.md#stage-c2-hyperdrive-origin-connection). Keep a provisioning record in the form of [Start from the provisioning record](private-staging-trial-recovery.md#start-from-the-provisioning-record) | [Retire the attempt by exact ID](private-staging-trial-recovery.md#retire-the-attempt-by-exact-id) |
| Five cache-disabled trial Hyperdrive configs | One each for `UPLOAD`, `AUTH`, `PUBLISH`, `ENROLL`, `APP`, all on the new origin with `caching.disabled=true` | Delete only after the Worker detachment readback in [Confirm containment and stock-target withdrawal](private-staging-trial-recovery.md#confirm-containment-and-stock-target-withdrawal) |
| Runtime logins | The four serving roles, the app role and the cleanup role where issued, through the reviewed stock target script | [Withdraw issued stock runtime logins](private-staging-trial-recovery.md#withdraw-issued-stock-runtime-logins) |

## 2. Secrets (names only)

Present in the `staging` environment and kept as they are:
`KOFRA_S3_RW_ACCESS_KEY_ID`, `KOFRA_S3_RW_SECRET_ACCESS_KEY`,
`KOFRA_S3_RO_ACCESS_KEY_ID`, `KOFRA_S3_RO_SECRET_ACCESS_KEY`. The deploy
gives the read-write pair to the API and the read-only pair to Stream, and
refuses identical pairs. The remaining `ISOLATED_TRIAL_*` secrets pin the
withdrawn PlanetScale branch. The stock target does not use them; leave them
untouched.

To add in the `staging` environment, never at repository scope. Rollback:
delete each one after withdrawal.

- `PRIVATE_TRIAL_IDENTITY_TOKEN` and `SELFHOST_TRIAL_PINS`, bound to the new
  stock target, for the identity probes.
- `PRIVATE_MUSIC_STAGE_FIXTURE`, only if an armed journey is also planned.
  It is single-use. The A/B in section 4 does not need it.

Worker secrets, checked by name in the Cloudflare dashboard before run A:

- On `nntune-stream-staging` and `nntune-api-staging`:
  `PRIVATE_PLAYBACK_ROOT_KEY` (64 hex), `PRIVATE_PLAYBACK_CUSTODY_SECRET`
  (at least 32 characters) and `PLAY_GRANT_SECRET`, with the same values on
  both Workers.
- On the API only: `PRIVATE_LISTENING_COHORT`,
  `PRIVATE_TRIAL_DATABASE_OID`, `PRIVATE_TRIAL_MIRROR_EVIDENCE`,
  `PRIVATE_TRIAL_UPLOAD_{TARGET,BEARER,PEPPER,PEPPER_VERSION}`, and the four
  role pins `PRIVATE_TRIAL_{UPLOAD,AUTH,PUBLISH,ENROLL}_DB_ROLE`. The upload
  route and the identity probes read the role pins.

Rollback: delete every Worker binding whose name starts with
`PRIVATE_TRIAL_` before the restore dispatch (section 6). Wrangler keeps
secrets across deploys, including the API's Kofra writer pair that bootstrap
uploads, and the restoration check refuses any `PRIVATE_TRIAL_` binding.
Keep `PLAY_GRANT_SECRET`, because headless playback also uses it. At final
retirement (section 6, step 5), remove `PRIVATE_PLAYBACK_ROOT_KEY` and
`PRIVATE_PLAYBACK_CUSTODY_SECRET` from both Workers, or put back the
pre-trial bindings if any existed. Keep the root key in protected custody
while the retained companion still needs it.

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

The preflight and bootstrap also require the `staging` environment's
`KOFRA_S3_BUCKET=nntune-staging`, `KOFRA_S3_ENDPOINT=https://s3.kofra.app`
and `KOFRA_S3_REGION=us-east-1`, which are already set. Endpoint and region
come from there. Leave `PRIVATE_PLAYBACK_STAGING_S3_ENDPOINT` and
`PRIVATE_PLAYBACK_STAGING_S3_REGION` unset.

Arm variables: keep them absent for the A/B runs below.

| Variable | A/B value | Rollback |
| --- | --- | --- |
| `PRIVATE_PLAYBACK_STAGING_ENABLED` | absent (the bootstrap dispatch arms it) | delete |
| `PRIVATE_TRIAL_UPLOAD_STAGING_ENABLED` | absent (the bootstrap dispatch arms it) | delete |
| `PRIVATE_MUSIC_STAGING_JOURNEY` | absent | delete |
| `STREAM_STAGING_DEPLOY_ENABLED` | absent (the bootstrap dispatch forces the Stream deploy) | delete |

## 4. Sequence

Dispatch `private-staging-comparison.yml` with its protected `main` SHA and successful Kofra preflight ID.
Set staging secrets `PRIVATE_STAGING_COMPARISON_API` (section 2) and `PRIVATE_STAGING_COMPARISON_FIXTURE` (`track`, `email`).
Set `PRIVATE_STAGING_COMPARISON_WORKERS_READ` and `PRIVATE_STAGING_COMPARISON_LOGS` with scoped read tokens.
After restoration, withdraw all four secrets. If rollback fails, disarm via section 6.

1. Complete sections 1–3 and the identity probes
   (`private_trial_identity_mode=upload`, then `all`, then `app`) on the
   current protected `main`.
2. Dispatch `staging-trial-provider-preflight` from protected `main` with
   `mode=kofra` and its `ref` input set to the full `main` SHA. Require a
   pass.
3. **Run A.** With `PRIVATE_PLAYBACK_STAGING_PIPELINED_FIRST_BYTE` unset,
   dispatch `deploy.yml` from protected `main` with
   `private_trial_prepare_mode=bootstrap` and `private_trial_prepare_ref` set
   to the full `main` SHA. Require first-attempt API, Stream and Web success.
4. Read the serving `nntune-stream-staging` version's bindings read-only,
   through the dashboard or the Workers versions API with a read token. Match
   that version to the Stream job's receipt. Require
   `PRIVATE_PLAYBACK_ENABLED=true` and `PRIVATE_PLAYBACK_S3_BUCKET=nntune-staging`,
   with no `PRIVATE_PLAYBACK_PIPELINED_FIRST_BYTE` binding. Record the version
   ID and the verdict only. The Stream receipt itself records neither the
   bucket nor the selector.
5. Prepare the synthetic owner, cohort and companion as in
   [Prepare the synthetic accounts and companion](private-staging-trial.md#prepare-the-synthetic-accounts-and-companion-on-protected-staging).
   The companion upload lands in `nntune-staging` and is retained; the app
   has no Kofra delete path.
6. Measure run A (section 5).
7. **Run B.** Set `PRIVATE_PLAYBACK_STAGING_PIPELINED_FIRST_BYTE=true`. If
   `main` has not moved, dispatch the same `bootstrap` again. It has to be a
   new run, because the gate requires attempt 1. Repeat step 4, requiring
   `PRIVATE_PLAYBACK_PIPELINED_FIRST_BYTE=true` on the new serving version.
   Then measure again with the same companion and client. If `main` moved,
   restore (section 6, steps 1–4). Re-add the section 2 Worker secrets and
   repeat the step 1 identity probes on the new tip, including `app`, whose
   ledger check proves that the isolated catalog matches the new SHA's
   migrations. Then repeat step 2, then steps 3 and 4. Restore mounts the
   ordinary API database and disables the companion upload route, so
   re-establish the cohort, owner session and companion (step 5) only after
   the new bootstrap serves. Then continue with step 6.
8. Restore (section 6).

**On any failed or cancelled bootstrap**, stop. An earlier job may already
have deployed an armed Worker, for example the API before Stream rechecks
the `main` tip. Contain and restore at once (section 6, steps 1–4) on the
current reviewed tip before any further attempt.

## 5. Measurement

Use the same client host, track and range for both runs, and interleave
nothing else on staging during them.

- **Client response start:** at least 30 plays per run, through the
  browser playback flow. Headless `POST /v1/plays` grants take the legacy R2
  path, and the media relay under `/v1/plays/media/` answers 404 without a
  same-origin fetch and the owner session. Drive the web player in a real
  browser, signed in as the synthetic owner. For each play, read the media
  request's Resource Timing (`responseStart - startTime`). Count a sample only
  when the response is 206 with the expected `Content-Range` and body length.
  Record p50 and p95. This is response-start timing; the offline harness
  times the first body byte.
- **Server wall time:** Stream staging logs every invocation at sampling
  1.0. Read the `stream.request.served` `duration_ms` for the same plays.
  Record p50 and p95.
- Record the Stream version ID, deployment ID and `BUILD_SHA` from each
  run's Stream job summary.

The offline harness `workers/stream/tests/fixtures/first_byte_measure.cjs`
gives the expected shape. It runs the same Stream WASM handler against a
disposable HTTPS S3 origin with injected latency.

## 6. Restore and rollback

1. If a companion was published, first record the approved disposition of
   the retained Kofra companion with the provisioning record. These runs
   publish only the tone B companion, so the tone A cleanup receipt in
   [Retire and recover](private-staging-trial.md#retire-and-recover) does not
   arise. Withdraw no access until this record exists.
2. Delete `PRIVATE_PLAYBACK_STAGING_PIPELINED_FIRST_BYTE` and
   `PRIVATE_PLAYBACK_STAGING_READ_OBSERVATION`. Clear the listening cohort and
   any unused `PRIVATE_MUSIC_STAGE_FIXTURE`. Revoke the synthetic owner
   session and drain armed runs.
3. On `nntune-api-staging` and `nntune-stream-staging`, delete every Worker
   secret whose name starts with `PRIVATE_TRIAL_`, including the Kofra
   writer pair that bootstrap uploaded. On `nntune-stream-staging`, also
   delete the Kofra reader pair, `PRIVATE_PLAYBACK_S3_ENV_ACCESS_KEY_ID` and
   `PRIVATE_PLAYBACK_S3_ENV_SECRET_ACCESS_KEY`. Check by name that none
   remain. The restoration check below does not look for the reader pair.
   The `staging` environment's `KOFRA_S3_*` secrets stay in custody.
4. Dispatch `deploy.yml` with `private_trial_prepare_mode=restore` and the
   current full `main` SHA. Require first-attempt API, Stream and Web
   success, and require the `staging-restoration-evidence` job to pass. It
   confirms that Stream has `PRIVATE_PLAYBACK_ENABLED=false` and that no
   `PRIVATE_TRIAL_` binding remains on the API or Stream.
5. When no further run is planned, retire the stock target:
   [Confirm containment and stock-target withdrawal](private-staging-trial-recovery.md#confirm-containment-and-stock-target-withdrawal),
   then [Withdraw issued stock runtime logins](private-staging-trial-recovery.md#withdraw-issued-stock-runtime-logins)
   for every issued serving, app and cleanup role. Then tear down the stock
   target in the exact-ID order of
   [Retire the attempt by exact ID](private-staging-trial-recovery.md#retire-the-attempt-by-exact-id):
   environment inputs, the five Hyperdrive configs, connector, DNS and Tunnel,
   both Access apps and their service tokens, the origin CA, the PostgreSQL
   container and networks, then the dedicated files. Delete the section 3
   variables and the section 2 trial secrets as part of that order. On both
   Workers, remove the trial `PRIVATE_PLAYBACK_ROOT_KEY` and
   `PRIVATE_PLAYBACK_CUSTODY_SECRET`, or put back their pre-trial bindings,
   and check by name. Keep `PLAY_GRANT_SECRET`. Record the
   outcome for every original ID. If the lead retains the target instead,
   record that retention decision and its end date.

`docs/ops.md` (private Stream staging) restores with
`STREAM_STAGING_DEPLOY_ENABLED=true` and a fresh push instead. That path
applies to the push-armed journey. A `restore` dispatch refuses while
`STREAM_STAGING_DEPLOY_ENABLED` is set.

## 7. One armed journey run (invite to first audio)

This is the push-armed path that `deploy.yml` runs as `post-deploy private
music journey`. It reuses the retained stock target and companion from
sections 1–3, so it needs no `bootstrap` dispatch. The first protected
attempt must pass, so prepare everything that can be prepared before the push.

1. **Window.** Take the staging window with no other staging writer and no
   merge but the push below. Keep the section 3 non-arm variables set and
   the four arm variables absent until step 4.
2. **Base Worker secrets.** Put the shared playback root and custody secrets on
   both Workers, and the four `PRIVATE_TRIAL_*_DB_ROLE` pins and
   `PRIVATE_TRIAL_DATABASE_OID` on the API. Run the `upload`, `all` and `app`
   identity probes on the current `main` tip before arming.
3. **Per-run rows and API secrets.** In the trial database, insert one
   unredeemed email-bound admin invite for a fresh `example.test` recipient
   (`code_hash` is the SHA-256 hex of the code), one `done` ingest job and one
   `ingest:submit` credential. Put `PRIVATE_TRIAL_UPLOAD_TARGET` (that invite,
   job and credential IDs, fresh object, generation, map and session IDs, a
   release title and a fresh release MBID), `PRIVATE_TRIAL_UPLOAD_BEARER`,
   `PRIVATE_TRIAL_UPLOAD_PEPPER`, `PRIVATE_TRIAL_UPLOAD_PEPPER_VERSION` and
   `PRIVATE_TRIAL_MIRROR_EVIDENCE` (same release MBID and title) on the API.
4. **Arm and push.** Set the four arm variables, then merge the PR. Jobs run in
   this order: `gate`, `staging-api`, `staging-stream`, `staging-web`, then
   the journey job. A Worker secret write makes a new deployment, and the
   journey compares each Worker's serving version with the one its deploy job
   recorded at both ends. Write every Worker secret before the API deploy
   step, including `PRIVATE_LISTENING_COHORT`.
5. **Cohort and fixture timing.** The fixture parser accepts `expiresAt` (Unix
   seconds) only when it is later than the moment the journey test parses the
   fixture, shortly after `Qualify private listening` starts, and no more than
   eight minutes after that moment. The journey waits until `expiresAt` and
   then expects refusal, so `PRIVATE_LISTENING_COHORT` must carry the same
   value: write that secret (`owner_user_id` is the owner, `invite_ids` holds
   the new invite, `expires_at` equals the fixture's `expiresAt`) while
   `staging-api` is building, aimed at the journey job start plus about six
   minutes, using the `staging-stream` and `staging-web` durations from the
   previous run. The `PRIVATE_MUSIC_STAGE_FIXTURE`
   environment secret is read when the journey job starts, so write it while
   `staging-web` runs, with an owner session minted a minute or two earlier
   (the upload refuses a session older than the re-authentication window).
6. **Companion admission.** After the fresh upload is admitted to the
   recipient, admit the retained tone B track to the same recipient and
   invite. The journey waits up to 60 seconds for it.
7. **Record and restore.** Record `invite_to_first_audio_ms` from the redacted
   trace and the run, attempt and job links. Then delete
   `PRIVATE_MUSIC_STAGING_JOURNEY`, `PRIVATE_PLAYBACK_STAGING_ENABLED`,
   `PRIVATE_TRIAL_UPLOAD_STAGING_ENABLED` and `STREAM_STAGING_DEPLOY_ENABLED`,
   and follow section 6 steps 1–4 with the `restore` dispatch (the
   restoration-evidence job runs only there; an ordinary push would leave
   Stream armed). Keep the stock target for later runs.
