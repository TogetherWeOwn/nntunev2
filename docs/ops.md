# NNTune v2 operations

Provisioned resource metadata for staging + prod, as of 2026-10-16.
**Never commit tokens, passwords, database URLs, or personal login identities.**
Secret values live in GitHub Actions secrets, Cloudflare, and the host's secure
credential storage. Resource IDs below are non-credential binding metadata;
the full account ID stays in `CLOUDFLARE_ACCOUNT_ID`, not this public document.
The `gitleaks` gate scans credentials but is not a personal-data policy check.

Every UNDO block is a rollback reference only. **No deletion, credential revocation,
resource mutation, or spend increase is authorized by this documentation update.**
An authorized executor must satisfy the applicable approval/retention gates first.

## Cloudflare

- Account: owner account (short prefix `209cf7dd`).
- Workers Paid + R2 Paid entitlements: confirmed by the host executor on
  2026-10-13; not independently billing-verified by the operator MCP token.

### R2 buckets (core buckets created 2026-10-13; scratch metadata verified 2026-10-17)

Read-only Cloudflare R2 metadata GETs on 2026-10-17 confirmed both reported
scratch buckets exist and each has one enabled object-expiration rule:
`expire-ingest-scratch-after-7-days`, prefix `ingest-scratch/`, age
`604800` seconds (seven days), action `deleteObjectsTransition`. The staging
and production bucket names match the inventory below. No lifecycle rule on
either bucket expires objects outside that prefix. The observed archive-bucket
lifecycle is only the enabled `Default Multipart Abort Rule`, age `604800`
seconds, with no prefix condition; it aborts incomplete multipart uploads and
does not expire stored objects.

The provisioned layout is **one bucket per concern per environment**, not one
shared bucket. Object key prefixes describe cache scope *within* those buckets;
they do not replace the environment boundary. Worker configs and cache/MusicBrainz
ADRs must use the exact names below. There is no bucket named `nntunev2-art`.
The MB documentation/example references are reconciled here; remaining
integration prerequisites on sibling branches are:

| Owning PR | Required reconciliation |
|---|---|
| [#2](https://github.com/TogetherWeOwn/nntunev2/pull/2), cache ADR | Physical audio/art buckets are separate per environment; prefixes live inside them. |
| [#14](https://github.com/TogetherWeOwn/nntunev2/pull/14), scaffold | Replace placeholders only when activating the correct consumer bindings. |
| [#10](https://github.com/TogetherWeOwn/nntunev2/pull/10), ingest | The real `workers/ingest/wrangler.toml` now uses the per-environment queue names with a live `[[queues.consumers]]` stanza in every environment. Do not enable the staging lane until the runbook gate clears (TWO-1660 search intake); see "Operator runbook: enabling staging-mb / staging-ingest" below. |
| `workers/mb/wrangler.toml`, MB art cache | Staging binds `nntunev2-art-staging`. Both production configs bind `nntunev2-art-prod`. |
| [#11](https://github.com/TogetherWeOwn/nntunev2/pull/11), E2E | Supply the two pending Access client secrets before enabling the staging URL; see the Access section. |

Their owners must coordinate these fixes at the next permitted review round and
recheck actual bindings before deployment. This runbook does not change those
branches or certify a deploy. Scratch storage is separate from archive buckets.
The two scratch buckets are isolated by environment, and their live lifecycle
rules were verified on 2026-10-17 as described above. Read-only Worker metadata
showed no active production NNTune Worker deployment; the active staging
`nntune-web-staging` version has no R2 bindings, and no ingest Worker is
currently deployed. Thus neither archive bucket is bound as scratch storage by
a deployed NNTune Worker. This check inspects Worker configuration only; it did
not enumerate bucket objects or rule out out-of-band S3/API clients. Do not use
archive buckets as scratch storage.

| Bucket | Env | Intended consumer |
|---|---|---|
| `nntunev2-audio-staging` | staging | stream Worker audio cache |
| `nntunev2-audio-prod` | prod | stream Worker audio cache |
| `nntunev2-art-staging` | staging | MusicBrainz Worker artwork cache |
| `nntunev2-art-prod` | prod | MusicBrainz Worker artwork cache |
| `nntunev2-archive-staging` | staging | reserved archive capacity; no Worker consumer configured |
| `nntunev2-archive-prod` | prod | reserved archive capacity; no Worker consumer configured |
| `nntunev2-ingest-scratch-staging` | staging | ingest repair scratch; live `ingest-scratch/` object expiry verified 2026-10-17 at 604800 seconds |
| `nntunev2-ingest-scratch-prod` | prod | ingest repair scratch; live `ingest-scratch/` object expiry verified 2026-10-17 at 604800 seconds |
| `nntunev2-private-fixtures-staging` (planned, versioned S3) | staging | private synthetic uploads and encrypted Stream qualification |

The archive buckets were requested at provisioning time. They are not evidence
of an implemented archival pipeline and must not be bound to a Worker by default.
Do not create unsuffixed replacement buckets or delete these resources to reconcile
an example config; align the examples with this inventory instead.

UNDO (decommissioning reference, not an instruction to execute):
`DELETE /accounts/<acct>/r2/buckets/<name>`, one per bucket, only after authorized
consumer removal and data-retention checks. Never delete cached/archive data as
part of a documentation fix.

#### Audio-bucket R2 lifecycle and track-pointer TTL (reported 2026-10-19)

Reported R2 lifecycle rules per audio bucket, from checked-in manifests plus
prior observations in this runbook's R2 section above. The scratch 7-day
`ingest-scratch/` rule and the archive `Default Multipart Abort Rule` recorded
in `docs/ops.md` are the only live bucket-lifecycle observations in this
runbook, so no live bucket-lifecycle GET is recorded here for either audio
bucket:

| Bucket | Reported R2 lifecycle rules |
|---|---|
| `nntunev2-audio-staging` | none reported — no object-expiry or multipart-abort rule recorded for this bucket in `docs/ops.md` or `docs/cache-policy.md`; `workers/stream/wrangler.toml:47-49` declares only the staging `AUDIO_CACHE` binding |
| `nntunev2-audio-prod` | none reported — same evidence as staging; `workers/stream/wrangler.toml:34-36,59-61` declare only the prod `AUDIO_CACHE` bindings |

No `lifecycle` field appears in the checked-in Worker/app Wrangler manifests
(`workers/stream/wrangler.toml`, `workers/mb/wrangler.toml`,
`workers/repair/wrangler.toml`, `workers/transcode/wrangler.toml`,
`workers/ingest/wrangler.toml`,
`workers/api/wrangler.toml.example`, `apps/web/wrangler.toml`) — lifecycle is
Cloudflare-side, not a Wrangler field, per the audio bucket sources in
`docs/cache-policy.md` — and the only `lifecycle` string in those manifests is
the scratch-prefix cleanup comment at
`workers/ingest/wrangler.toml:117-123`. "None reported" records the
verified absence of any reported rule for these two audio buckets
(`workers/stream/wrangler.toml:47-49,59-61`); it does not assert the live
Cloudflare-side state, which remains unverified for the audio buckets.
Physical-bucket and binding alignment stays with the owning lanes per the
reconciliation table in `docs/ops.md` (R2 section above); this subsection
records lifecycle status only and changes no bucket, binding, TTL, or header
behavior.

Timed `track/<id>` pointer freshness is application behavior, distinct from R2
lifecycle per the TTL section of `docs/cache-policy.md`: entries serve fresh
for `CACHE_FRESH_TTL_SECS = 300` (`workers/stream/src/cache.rs:33`), then
stale for `CACHE_SWR_WINDOW_SECS = 3_600` (`workers/stream/src/cache.rs:38`)
while owing background revalidation, then hard-miss past 3,900 s of age
(`get_track_at` returns `None` past fresh + SWR at
`workers/stream/src/cache.rs:312-316`, within
`workers/stream/src/cache.rs:287-319`; `workers/stream/src/play.rs:528`
falls through to the miss path and re-fetches upstream;
`workers/stream/README.md:157-168` documents HIT, STALE, and MISS). Untimed
`put_track` entries never go stale (`workers/stream/src/cache.rs:175-199`
writes `stored_at_secs: None`, served fresh at
`workers/stream/src/cache.rs:305`).

### Queues (metadata GET-verified 2026-10-17)

Read-only Cloudflare Queues API list/get and consumer-list responses on
2026-10-17 confirmed the reported DLQ names and IDs. Both queues were created
2026-10-16. The API reported `settings.message_retention_period = 345600`
seconds (4 days) for each; this is the observed setting, not an assumption from
the default. Cloudflare documents four days as the default DLQ retention when
there is no active consumer ([DLQ documentation](https://developers.cloudflare.com/queues/configuration/dead-letter-queues/)); both API responses also reported zero consumers. A consumer-list GET for each queue returned an empty list.

| Queue | ID | Env | Observed retention | Consumers |
|---|---|---|---|---|
| `nntunev2-ingest-staging` | `c9e6afdea0ca487c8d20f799a052b045` | staging | 345600 seconds (4 days) | 0 |
| `nntunev2-ingest-prod` | `2bf7e1a0edd347c9aada2afbc0c24ae5` | prod | 345600 seconds (4 days) | 0 |
| `nntunev2-ingest-dlq-staging` | `e7ab1d4b284f44f094c5fe62f9bf96a5` | staging DLQ | 345600 seconds (4 days) | 0 |
| `nntunev2-ingest-dlq-prod` | `e9d0a9f5549249df9eebaa5c00951328` | prod DLQ | 345600 seconds (4 days) | 0 |

**Routing alignment; the enablement gate is the runbook, not the names.** The
real `workers/ingest/wrangler.toml` uses the per-environment queue names in
the table above, with a live `[[queues.consumers]]` stanza (plus matching
`dead_letter_queue`) in every environment — the consumer goes live the moment
its environment deploys. No queue or message was changed or consumed; do not
enable the staging lane until the "Operator runbook: enabling staging-mb /
staging-ingest" gate below clears (TWO-1660 search intake).

UNDO: API `DELETE /accounts/<acct>/queues/<queue_id>` after authorized
consumer removal and pending-message checks.

### KV namespaces (created 2026-10-13)

| Namespace | ID | Env |
|---|---|---|
| `nntunev2-config-staging` | `1d4f21508a214ebfa8ff7b594989d6f6` | staging |
| `nntunev2-config-prod` | `9664ceed71464521bb6baae2d9374006` | prod |

Shared use: each namespace above backs three bindings (`INGEST_STATE`,
`INGEST_PAYLOADS`, `MB_CACHE`) with disjoint key prefixes
(`ingest:checkpoint:`/`ingest:verify:`, `nzb:sha256:`, `mb:lookup:`/
`mb:release-recordings:`); see the Worker bindings KV row. No separate
namespaces are provisioned; a future split keeps binding names unchanged.

UNDO: API `DELETE /accounts/<acct>/storage/kv/namespaces/<id>` after authorized
consumer removal and data-retention checks.

### DNS (zone `nntune.com`, id `97e268d5c1d540d42545ed8ab386b9c4`)

- `staging.nntune.com` → `AAAA 100::`, proxied, TTL auto (placeholder;
  created by the host as part of the 2026-10-21 cutover).
  Placeholder address (`100::` is reserved discard space): it routes the
  hostname to the edge so the Worker routes below serve it. The
  placeholder stays — routes need the hostname to resolve to the edge,
  unlike a Workers custom domain that would replace it. Provisioning
  does not establish that the application is deployed.
- Staging route split (same host by design: the session cookie is
  SameSite=Lax, so the frontend and the API must be same-site over
  HTTPS): the web Worker owns the `staging.nntune.com/*` catch-all
  (`apps/web/wrangler.toml`) and the api Worker owns the more specific
  `staging.nntune.com/v1/*`, `staging.nntune.com/healthz` and
  `staging.nntune.com/api/test-codes` routes (generated by the
  `staging-api` lane in
  `.github/workflows/deploy.yml`); the most specific route wins. The
  Access app below gates the hostname, so both Workers sit behind it.
- `v2-staging.nntune.com` → `AAAA 100::`, proxied, TTL auto.
  Record ID `97670fbad3e38106c28f71d1df89175e`.
  Superseded staging hostname: delete this record once staging is
  verified serving on `staging.nntune.com` behind Access.
- v1 retired 2026-10-21: the old v1 `staging.nntune.com` records
  (`A 135.148.42.223`, `AAAA`) were deleted and v2 replaces v1 on this
  hostname now. The v1 service is not in use; there is nothing to
  preserve.
- After the public edge cutover, both production hosts serve the homepage. Sign-in and other `www` page requests use the apex. Confirm owner enrollment and `401 invalid_invite` before dispatching `open_public_edge=true`. The apex policy disables Access enforcement and preserves the original policies. Then set the repo variable `PRODUCTION_PUBLIC_EDGE_OPEN=true` to start the scheduled public smoke. Use `recover-public-edge` with the accepted SHA, after clearing that variable, to restore Access and remove the cutover's `www` records before withdrawing the first-launch apex.

UNDO: API `DELETE /zones/<zone>/dns_records/<record_id>` for the
superseded `v2-staging` placeholder only, after cutover verification;
never delete the live `staging.nntune.com` placeholder or any later
serving record.

### Cloudflare Access (staging)

- App: `NNTune v2 staging (nntunev2-staging)`, self-hosted.
- App ID: `785bf815-f579-4768-a1d2-4de7ce19d086`.
- Domain: `staging.nntune.com` (re-pointed from `v2-staging.nntune.com`
  in the 2026-10-21 cutover; app ID and both policies unchanged);
  session duration `24h`.
- Owner OTP via IdP `a290d6fa-9235-4ce3-921f-0c9a67916c20`.
  Owner email remains private. Allow policy ID:
  `c2b44297-bab4-4117-a486-57c9421d6a73`.
- Agent QA service-token policy (`non_identity`):
  `3333d7dd-3c14-4b54-8cd2-abc2f4a827f6`, referencing existing service token
  `efe71168-f5e9-4f42-83bf-340473e76e01` (ID only, not credentials).
  Reused at provisioning; no existing key was rotated.
- Created by the host executor; app metadata and both policy types independently
  GET-verified on 2026-10-13. This is configuration verification, not an end-to-end
  login or staging application smoke test.
- **E2E wiring is pending:** [PR #11](https://github.com/TogetherWeOwn/nntunev2/pull/11)
  consumes `CF_ACCESS_CLIENT_ID` and `CF_ACCESS_CLIENT_SECRET`. Neither name is
  present in the repository-secret inventory checked on 2026-10-13
  (re-checked 2026-10-21: still absent, and `STAGING_BASE_URL` plus
  `QA_AUTH_TOKEN` are likewise unset — names only, never values). Referencing
  the QA token's resource ID above does not provide its client credentials.
  Before enabling `STAGING_BASE_URL` for that workflow, its owner must arrange
  authorized secure injection and verify both credentials are available to the
  job. Do not bypass Access, publish values, or rotate the shared token for this
  docs correction; credential distribution remains a separate gated operation.

UNDO: delete only this Access app during authorized decommissioning. Do not delete
or rotate the shared QA service token, and never remove the gate from a live app.

### CI API token + GitHub secrets

- Account-owned token `nntunev2-ci`, created fresh by the host executor.
- Account-scoped Edit/Write groups: Workers Scripts, Workers R2 Storage, Queues,
  Workers KV Storage, Hyperdrive. Workers Routes is scoped to `nntune.com` only.
  No D1 or Pages permissions.
- Host executor verified the account-token metadata as `active` with exactly
  those six groups. `/user/tokens/verify` is not the verification path used for
  this account-owned token. Operator MCP did not independently recheck token IAM.
- Repo secrets `CLOUDFLARE_API_TOKEN` + `CLOUDFLARE_ACCOUNT_ID` set on 2026-10-13
  at `18:46:25Z`; secret-name/update-time metadata independently re-listed.
  No secret value was read for this documentation update.

UNDO: revoke only token `nntunev2-ci` and remove its two repo secrets during
authorized decommissioning, after removing dependent deploy workflows.

## PlanetScale Postgres

The host executor's **2026-10-13 ~19:40Z consolidation receipt supersedes** the
original separate staging branch and the earlier PS-10/PS-40 allocations.
Sizing, billing, branch deletion, and SQL privilege tests below are host-reported,
not independently checked against PlanetScale by this documentation update.
Existing TWO databases were not touched.

- Organization: `togetherweown`; region: AWS `us-east-1`; Postgres `18.6` as
  recorded at initial provisioning.
- `nntunev2` / `main`: shared **PS-5 single-node** cluster. Staging now uses the
  PostgreSQL database **`nntunev2_staging`** on this branch, not a separate branch.
- The separate PlanetScale `staging` branch was deleted by the host executor.
  The host reports it was empty (zero tables) and required no data migration;
  this update did not independently inventory schema objects. The latest receipt records
  that removed PS-DEV branch as $5/month, correcting the earlier $0 statement.
- **MusicBrainz lifecycle, updated 2026-11-07:** the former `nntunev2-mb`
  cluster was deleted on 2026-11-06. Its small test seed was not a completed
  MusicBrainz import. App databases and production were untouched. Its MB
  Hyperdrive config was deleted and `HYPERDRIVE_ID_MB` removed; the cleanup
  receipt reports no environment override. Never restore the retired config ID.
- After the snapshot alternative failed its interactive latency criterion,
  the owner permitted a conditional replacement: **PS-5 only, ≤$10/month all-in,
  curated CC0 10-table subset, one branch, no development branch or extra
  replicas**. The 2026-11-07 setup receipt reports one main branch, zero replicas
  and a 50 GiB storage auto-grow cap. It reports no import, new Hyperdrive
  binding, variable restoration or consumer enablement. Provisioning is not
  import completion, serving readiness or runtime activation.
- The earlier **$10 combined monthly compute** statement is historical, not a
  current bill. The separate app database has a reported $5/month compute line;
  it is not the replacement mirror's invoice. Mirror estimates of $6.9–8.8/month
  remain estimates. A storage cap does not cap backups, transfer or every
  billable dimension. Record the mirror's first actual invoice and all-in total.
  A larger SKU requires measured PS-5 latency failure and a fresh spend decision.
- The replacement import plan is one manual trusted-host CC0 ETL → validated
  COPY run, with TLS, least privilege and elapsed-time/row-count evidence.
  Native validator source/digest/architecture/ABI provenance and security/release
  acceptance remain prerequisites; no unvalidated COPY or Container fallback.
  The old ~100 GB capacity target and synthetic-fixture-only recreation recipe
  are not this replacement plan. Runtime activation is separately gated; see
  [ADR 0007's amendment](adr/0007-mb-mirror.md#2026-11-07-amendment-retirement-and-conditional-bounded-replacement).
- **Launch remains gated:** prod will get its own clean PostgreSQL database on
  the main cluster, with resize/split assessed then. The current prod Hyperdrive
  still targets `postgres`; it is not evidence that the clean launch database
  has been created or approved for migration. Do not enable the production app
  binding or write application data to this current `postgres` target. Before
  launch use, the authorized workflow must create the clean database, apply and
  re-test its grants/isolation, and verify the prod config is repointed to it.

### Database roles and migrator wiring

The latest host receipt reports database-level app isolation: staging roles
cannot CONNECT to the prod database and prod roles cannot CONNECT to staging;
negative cross-connect tests returned `permission denied`. It also reports
runtime = CRUD without DDL, read-only = SELECT only, and migrator owns schema
`public`. These are **host-tested app-role properties**, not fresh SQL tests by
this documentation update, nor evidence of separate compute/failure domains.

- Staging uses new runtime/migrator roles for `nntunev2_staging` on `main`.
  The old staging-branch role names and URL-file inventory are superseded;
  use the authorized secure wiring, not credentials from the deleted branch.
  Exact replacement role names were not included in the receipt, and this
  update does not attest to old credential revocation or secure-store retirement.
- Repo secret `PLANETSCALE_MIGRATOR_URL_STAGING` was updated to the new migrator
  URL. GitHub name/update-time metadata was independently re-listed:
  **2026-10-13 `19:37:40Z`**. No secret value was read.
- **Production migrator secret intentionally not set.** Its deployment remains
  deferred to the gated production workflow. This is not a missing-credentials
  blocker and does not authorize a production migration or creation of the
  clean launch database.
- The migration owner must preserve and re-test the role matrix as schemas and
  tables are added and whenever the clean launch database is created, including
  default privileges, runtime DDL denial, read-only
  write denial, and bidirectional cross-database CONNECT denial. The earlier
  seven-role `select 1` probe predates consolidation and is not current proof.
- MB migrator/runtime/read-only roles were originally provisioned separately.
  Those receipts predate the former cluster's deletion and do not attest to
  replacement roles. **Replacement MB grants remain unverified here**; neither
  app-isolation results nor the old read-only binding claim prove them. Apply
  the following checks to the replacement through its authorized evidence path
  before import or activation.
- Exact checks still required against the MB database using the authorized
  read-only verification path: establish the database/schema and effective role
  identity without exposing connection details; run a representative `SELECT`
  against a required mirror table; inspect effective table/schema privileges and
  default privileges; and confirm representative `INSERT`/`UPDATE`/`DELETE`,
  sequence-write, and schema/table DDL privileges are denied. A denial must be
  established from the effective role's actual privilege result or a safely
  rolled-back, non-mutating authorization check; do not attempt a write that
  could change data. Sequence probes are not non-mutating: `nextval` consumes
  values even when the surrounding transaction rolls back, so sequence-write
  denial must come from privilege inspection (for example
  `has_sequence_privilege`), never from a rolled-back `nextval` probe.
  No check above was run here, so neither SELECT success nor
  write/DDL denial is claimed.
- Authorized follow-up: the Operator should use the existing secure host-side
  read-only verification path to run and return the checks above, reporting only
  date, environment/database and role labels, check expressions/categories, and
  outcomes. Do not send or record URLs, passwords, tokens, hostnames, or personal
  login identities; do not alter grants or roles. Update this evidence only from
  that direct result, keeping host-reported statements clearly distinguished.

### Staging migrations

The scheduled/CI deploy path never applies `migrations/*.sql`. The task owner
applies staging migrations **before** merge. Obtain explicit approval of
the exact DDL for the staging apply from the independent reviewers required
by the PR's risk tier. Record the approval and commit before dispatching the
[`migrations-staging-apply` workflow](../.github/workflows/migrations-staging-apply.yml) with the exact
40-hex commit `ref`, the migration `file`, and an `applied_by` identity.
In the dispatch form's `board_approval` field, enter the recorded public-safe
approval reference on a single line of at most 200 characters. The workflow checks out
that exact ref as data only (migration bytes and manifest) and runs
the trusted `.github/scripts/apply_migration.py` from the workflow's
own ref — never code from the dispatch-supplied ref — with
`--expect-database nntunev2_staging` and a `verify-full`
URL. So long as the `staging` environment's deployment-branch policy
restricts deployments to the protected branch (`main`) — and the
workflow additionally refuses dispatches not from `main` — the
migrator credential
(`PLANETSCALE_MIGRATOR_URL_STAGING`, the `staging` environment secret)
is read only inside the job and never reaches the agent. Any
manifest/sha mismatch refuses exactly as the migrator does. Mode
`all-pending` selects app migrations through `file` from the pinned manifest
in manifest order. Include the pending app migrations in that range in the
approval. The migrator skips matching records and refuses on the first
failure. The recorded `schema_migrations` row lands in the job
summary. Link that receipt in the PR before merging. Only a row from a
successful apply counts as merge evidence. On a failed run, rows are
diagnostic, and the receipt and effects must be reconciled before retrying
(an older row for the same filename is not proof that the failed apply landed). The workflow logs the
required `board_approval` input in the job summary for audit. Prerequisites
before the first dispatch: (a)
`PLANETSCALE_MIGRATOR_URL_STAGING` must be scoped to the `staging`
environment, and (b) the `staging` environment's deployment-branch
policy must restrict deployments to the protected branch (`main`) so
the trusted checkout can only run reviewed workflow code; the
workflow declares `environment: staging` and refuses dispatches not
from `main`. Copying an existing value
into an environment scope needs an authorized admin holding that value.
Applies go through `.github/scripts/apply_migration.py`, which
verifies the file bytes against `migrations/manifest.toml` and writes a
`public.schema_migrations(file, sha256, applied_at, applied_by)` row **in
the same transaction** as the migration effects. A single exact outer
`BEGIN; ... COMMIT;` envelope is validated lexically and removed only
in memory: its boundary commands are never executed, and the receipt
still hashes the complete original file. Strings, quoted identifiers,
nested comments and dollar-quoted bodies are distinguished from SQL
boundaries. Nested/multiple/early boundaries, other transaction forms
(including savepoints, rollback and chaining), psql commands, malformed
quotes/comments and unsupported lexical forms refuse before connecting.
`--record-only` does not bypass this check and is **not** a workaround
for unsupported files or a way to certify unexecuted DDL; it remains
only for separately verified, authorized historical backfill.
Every invocation requires `--expect-database <name>`
(matching the `DATABASE_URL` database and checked again inside the
transaction against `current_database()` — a URL pointed at the wrong
database creates and records nothing), and the apply refuses while an
earlier same-target manifest entry is unrecorded, so history cannot be
skipped or reordered. The tracking table's DDL pins its write
privileges to the table owner on every apply — its rows are deploy
proof — and the staging gate fails closed while any other role holds
a write grant on it. The staging deploy's read-only schema gate
(`.github/scripts/staging_api_schema_gate.py`) compares those rows with
the manifest's `app` entries — file name plus sha256 — and fails closed
on a missing, unlisted, sha-mismatched or double-applied migration. That
comparison, not PR text, is the source of truth for what staging has:
merging a migration that staging lacks turns `staging-api` red until it
is applied and recorded.

#### Private trial schema

Use `python3 .github/scripts/staging_trial_role_lifecycle.py grant --target
planetscale:nntunev2/main/nntunev2_staging@16500` with separately issued
`nntune_trial_reader` and `nntune_trial_writer` logins. Supply the preflight
scope below, independently verified `PRIVATE_TRIAL_DIRECT_HOST` and
`PRIVATE_TRIAL_ROUTED_HOST`, and protected `PRIVATE_TRIAL_{OWNER,EXECUTOR,READER,WRITER}_URL`
values. The database owner supplies CONNECT, role fencing and staging drain.
The schema and table executor reads the ledger, grants the application ACL
and installs the lock guards. Trial logins must lack access to all other
connectable databases, including templates. Use `verify` before binding
and `verify-overlay` after applying the overlay. After disarming and unbinding,
use `fence`, withdraw overlay grants with their owner, then use `retire`.

For an authorized private trial, dispatch `migrations-staging-apply` from
protected `main` with `file=private-trial`, `mode=single`, the reviewed full
commit and the usual approval and operator inputs. The review covers the
overlay recipe and the locator, publication and admission SQL it reads.
The protected driver requires those files to match the reviewed ref and
checks the recorded 0063 app baseline before installing the overlay.
Configure `PRIVATE_TRIAL_SCHEMA_WRITER_ROLE` and
`PRIVATE_TRIAL_SCHEMA_READER_ROLE` in the protected staging Environment
with the already provisioned caller and reader roles. The overlay grants
those roles access only to its three new tables. Existing base-table
permissions, protected caller routing and serving arms are managed separately.

Before adding application grants to newly issued trial logins, use the
manual `staging-trial-role-preflight` workflow from protected `main`. The
staging Environment custodian supplies `PRIVATE_TRIAL_ROLE_PREFLIGHT_SCOPE`
as JSON with `database_oid`, `issuer_oid`, `reader` and `writer`. Each login
entry is a two-element list of the canonical SQL role name and catalog OID.
Use the independently verified staging database OID. Set `issuer_oid` to
zero for roles with no inbound membership, or to the authorized CREATEROLE
issuer's OID for ADMIN-only membership with SET and INHERIT disabled.

The preflight uses the existing staging migrator credential for a read-only
catalog query and binds the session to the recorded 0063 staging baseline.
Both new logins need NOINHERIT, direct staging CONNECT and schema `public`
USAGE. The check refuses effective CREATE or TEMP on staging and CONNECT to
any other connectable non-template database, including through PUBLIC's default
privileges. It also refuses role escalation, object ownership, application
relation and sequence privileges, and executable application SECURITY DEFINER
routines. The summary reports only verdicts. Keep the scope secret
unset until the issuer has verified the logins and remove it after the readback.
Role issuance and revocation need a separately authorized route. Before
setting the two overlay variables, verify both routed logins and their exact
application grants. After the overlay, recheck its effective ACLs before the trial.

The [publication-lock contract](../scripts/private_trial_publication_locks.sql)
supplies the five base-table lock grants separately. It is opt-in and has no
workflow dispatch. Verify the exact staging catalog and dedicated writer OID
from the role preflight. Use a separately authorized executor and confirm
its effective role owns all five tables and has USAGE and CREATE on `public`.
Use the same executor for withdrawal. In the verified session set
`nntune.private_trial_writer_oid` to that numeric
OID and `nntune.private_trial_lock_action` to `grant`, then run the script
with psql `ON_ERROR_STOP`. The transaction takes bounded exclusive table
locks before checking the ACLs. It binds the five `UPDATE (id)`
grants to statement triggers that reject the writer's updates, including
when using `SET ROLE`. Read back the writer's effective update privileges
and the enabled guards on `users`, `sessions`, `invite_codes`, `ingest_jobs`
and `tracks`, and confirm the reader has no update privileges. Keep the
writer's role membership at the preflight baseline for the trial window.
Confirm there are no outbound memberships or inbound memberships with SET
or INHERIT after granting and before reversal. Verify the companion
publication reads, inserts and storage routine grants separately.

For withdrawal, disarm the trial and unbind its credentials, then remove both
overlay variables. Keep the original scope in custody. Through the same role
route, fence both exact logins and drain their sessions. If the publication
lock contract was applied, run it with the same pinned writer OID and
`nntune.private_trial_lock_action` set to `revoke` before retiring the role.
The transaction verifies that UPDATE access is gone before dropping the guards.
If residual UPDATE access causes a refusal, keep both logins fenced. Identify
and remove the separate grant supplying that access through the authorized
route, then retry `revoke` with the guards still installed.
Revoke the remaining scoped grants and verify role and session absence after
retiring them. Reconcile any dependent overlay receipt with the schema owner
before issuing a replacement pair. A fresh role alone cannot reuse a
conflicting prior overlay receipt.

The overlay applies in one transaction. The job summary records its bundle
SHA-256. The admission table comment records the bundle and chosen roles so
an identical retry skips the DDL and any conflicting prior install fails.
Ordinary staging and production deploys do not invoke the overlay. It leaves
the app migration ledger and serving arms unchanged.

For disposal of a dedicated PostgreSQL instance and its private trial routes,
follow [Retire the attempt by exact ID](ops/private-staging-trial-recovery.md#retire-the-attempt-by-exact-id)
and see the synthetic [Stage C disposal preview](staging-trial-disposal.md).

For a separately authorized observation, `migrations-staging-readback` accepts
an exact data commit, app migration basename and expected SHA256, dispatched
from protected `main` under the same staging environment policy. It checks the
manifest and bytes, then reads one matching ledger row without applying or
bootstrapping anything. Its summary and `staging-ledger-readback-<run>-<attempt>`
Actions artifact contain the four observed fields and observation provenance.
List artifacts for the run with GitHub's Actions artifacts API, select the exact
run-and-attempt name, and download its ZIP via the artifact API; verify its run,
producer, digest and expiry before reading the single receipt member. A fresh
observation is not the original apply receipt and does not by itself satisfy the
successful-apply merge evidence requirement above. The route does not authorize
its own dispatch or any staging access.

The optional `audit` mode instead compares the complete app ledger snapshot
against the pinned manifest through the selected cutoff, rejecting missing,
conflicting or later entries. Its sanitized `staging-ledger-audit-<run>-<attempt>`
artifact is an observation, not an allocation reservation, an apply receipt or
proof of an exclusive writer window. The default `readback` mode remains a
single-row observation. Neither mode establishes admission expiry, writer drain,
unknown-outcome reconciliation or crash-safe zero-idle restoration; these
remain prerequisites for an authorized staging window, not claims of this route.

`purge-census` stays disabled until reviewed code pins the independently approved SELECT-only
staging app endpoint and role (no ledger/runtime fallback) and the purge owner's exact guard
head/digest. No guard ref is checked out. The receipt reports `user_cache_grants` (all rows)
and `provider_owners_without_account_evidence` (distinct provider owners without a vault marker,
passkey or session, even a revoked one). Role, deletion fence, age, challenges and magic links do
not affect the count. Before relying on it, confirm both predicates against the exact final reviewed
`0051_purge_legacy_provider_credentials.sql`. This is not proof of vault markers, locked-guard success
or caller drain.

After separate dispatch approval, retrieve `staging-purge-census-<run>-<attempt>` (seven days)
from a successful protected `main` job. Match `purge-census-receipt.json` to its run/job/attempt,
trusted revision and reviewed guard. Unknown, stale or nonzero is NO-GO. A merge produces no receipt.

Every actual runner database child session overrides caller `PGOPTIONS`
with `search_path=public,pg_catalog`, `standard_conforming_strings=on`,
90-second statement/idle-in-transaction and 10-second lock timeouts.
Both sessions use `--no-psqlrc`, verified TLS off localhost and the
expected-database guard inside their transaction. The order is:

1. **Transaction A:** guarded, advisory-locked tracking-table bootstrap
   and table/column ACL enforcement; commits independently, including on an already-recorded
   invocation. These ACL writes are intentional, not a read-only no-op.
2. **Transaction B:** advisory lock, database/history/checksum guards,
   migration effects and append-only receipt, committed atomically per file.

Failure in B does not undo A, nor does a later file undo any successful
prefix of earlier files. The advisory lock covers one file transaction,
**not the whole migration window**. Operators must still arrange the
separately authorized exclusive window and quiesce writers/importers;
this runner does not provide that coordination. SQL effects that are not
transactional in PostgreSQL (for example sequence advancement or external
function side effects) are not made transactional by the runner. No
history deletion, automatic destructive rollback or all-files atomicity
is provided. If a timeout or disconnect leaves commit outcome unknown,
reconcile the exact original-file checksum receipt and expected catalog/
effects using the authorized evidence path before a retry; do not infer
rollback from a missing client acknowledgement or use record-only to
repair it. `--dry-run` proves composition only, never successful apply.
A code merge alone authorizes no live operation. A successor runner needs
fresh exact-source and deployment-evidence review; older runner evidence
is not transferable.

**Trust boundary.** The runner consumes trusted, reviewed migration bytes
bound to a manifest entry; it does not make untrusted SQL safe. The lexical
outer-envelope validator is neither an arbitrary-SQL sandbox nor proof that
session settings stay unchanged: the startup pin of the session settings
above is controlled for the A/B transactions, but opaque routine bodies
(for example function or `DO` bodies) are not generally inspected, so SQL
inside them can still run and alter session state. Approving manifest bytes
therefore means reviewing the SQL's actual behavior, including any session
changes, not just its envelope. PostgreSQL non-transactional effects stay
non-transactional, as described above.

Rows keep the name a migration was **applied under**. When a PR branch
renumbers a file that staging already has, the rename must be
**byte-identical** — change the filename only, not even the header
comment — and its manifest entry records the original name with the
entry's own sha as
`renamed_from = [{ file = "<old>", sha256 = "<same sha>" }]`; the gate
then recognises the old row as that entry's apply. The migrations gate
and staging loader reject an alias whose sha differs from the entry's.
The `migrations-staging` PR check additionally proves each new alias's
actual old Git blob has those bytes: copying today's hash onto a
historical name is not provenance.

Source lineage is separate. A file created, renamed, edited and renamed
again within a PR records every differing-byte edge on its **final**
manifest entry as structured `source_rename_history` tables:

```toml
# Within the final [[migration]] entry:
[[migration.source_rename_history]]
parent = "<full 40-character parent commit ID>"
commit = "<full 40-character child commit ID>"
old_path = "migrations/0001_example.sql"
new_path = "migrations/0002_example.sql"
old_sha256 = "<SHA-256 of the actual old blob at parent>"
new_sha256 = "<SHA-256 of the actual new blob at commit>"
```

These six fields describe source evidence only. They never satisfy an
applied migration or an ordered prior, enter backfill rows, or allow a
history-only name to be applied. Keep byte-identical `renamed_from`
identities separate; do not reclassify existing applied aliases. Both
alias and source metadata are append-only against the pinned common
merge base of the target and PR head. Target-only additions after divergence
are not PR deletions; no merge from the target is required to hide them.
Neither field permits editing/removing a base migration, changing its target,
renumbering it, bypassing numbering/search-path rules, or relaxing hashes.

A confirmed-unapplied byte-identical renumber needs a source-only record
in the trusted checker, pinned to the repository, PR, reviewed Git parent,
paths, digest and target. Both passes require exact Git lineage and an
unchanged accepted prefix; neither accepts a new applied alias for the
recorded identity, even in a different PR. Trigger a fresh PR event after
the checker lands; rerunning a prior event tests its original integration commit. If the slot
changes, reconcile the new path with the checker owner before retrying.

The secretless PR gate pins the tested integration commit and runs the
resolver blob from its first parent. It loads the checker and its imports
from a separate checkout of that **tested base SHA**. The validated second
parent supplies the source head and manifest. That checkout retains full
Git history and serves only as evidence through `--root`. Python isolated mode (`-I`)
excludes the working directory, `PYTHONPATH` and user-site imports, then
adds only the trusted checker directory. The checker runs outside both
checkouts with no API token in its environment; Git ignores global/system
configuration and disables hooks and filesystem-monitor commands. The
PR tree cannot supply Git's local configuration, which checkout creates.
The checked-out head supplies the manifest while pinned Git objects supply
SQL bytes and ancestry. A PR predating the checker can therefore be
validated without executing its Python files. Missing trusted checker code,
manifest, pinned Git objects or API evidence fails closed: there is no
fallback to PR code and no missing-file pass. This compatibility boundary
does not grant old heads an exception to the manifest or lineage contract.

The secretless PR gate retains **both** coverage sources: complete,
paginated net PR-file mappings and every per-parent Git rename in the
pinned base-to-head ancestry. Net mappings are not invented direct
historical edges. The collector hashes actual old/new blobs and final
bytes, tracks commit/path identities through ordinary intervening edits,
and resolves every edge to exactly one final entry. An ambiguous merge,
independent lineage reusing a ledger name, missing intermediate/tail,
unreachable/forged evidence, invalid path/type, or truncated API/Git
input refuses. New metadata is proved in the PR that adds it; immutable
base metadata retains that proof after squash merge, even though the
original PR commits need not remain ancestors of the new default head.
The API collector retains projected metadata before and after a complete
file-list attempt, including every page and non-migration record. Both
samples must agree on PR number, repository IDs/names, refs, commits and
file count. An observed head change or retarget fails; it never adopts a
live head. Git must prove the original event base B0 is the tested first
parent or its ancestor. A recorded effective base B1 must equal or descend
from the event base in the same repository/ref. It must also equal or
descend from the tested first parent, unless Git proves it trails that
parent and shares its exact `migrations/` tree and unique merge base with H.
Every observed base must equal or descend from the preceding observation
across brackets and attempts. An observed rewind or divergent transition fails.
B1 need not be an ancestor of H. Its immutable object must be available in the full data
checkout; missing objects or ambiguous ancestry fail, with no mutable-ref
fetch or trust-pin substitution. Missing or incompatible first-parent code
fails the check.

Validation independently runs the existing verifier on **both B0/H and
B1/H**, each with its own unique merge-base manifest baseline. Only the
second pass reconciles complete API migration coverage against the Git net
diff; B1 never exempts chronological edges or history required by B0/H.
Equal metadata brackets are not a transactional snapshot or proof against
arbitrary ABA: pinned Git coverage rejects migration substitutions, but
makes no independent authenticity claim for unrelated non-migration fields.
The selected attempt, both projections, retained pages and both validation
outcomes are retained as bounded Actions evidence for seven days. Handled
validation errors retain each pass as `verified`, `failed` or `not_run`, plus
a diagnostic capped at 1024 characters, without changing the nonzero exit.
This fixed two-pass summary is emitted even when the shared evidence budget
is exhausted; it performs no further Git or API reads. Process-launch or
acquisition failures still fail the job; only evidence produced before that
failure can be uploaded, never invented outcomes for a checker that did not run.

`migration_history.py` declares hard bounds: 512 commits, 2048 edges,
fewer than 3000 API files, 3000 migration paths per snapshot/diff,
2 MB per input/blob, 8 MB per raw API/Git response, 128 MB aggregate
API/Git output, 100000 lineage states, 250000 event references, and
20 seconds per Git command. Acquisition allows at most three whole
attempts, 15 seconds per API request and a 60-second collection window;
only a bracket mismatch retries, discarding all prior pages. Structural,
identity, authorization, byte/cap or ancestry failures are hard failures.
Retries and both history passes share one 180-second deadline/output
allowance inside the five-minute job. Exceeding a bound refuses rather
than truncates evidence. Full verification runs on GitHub Actions.

Inside the existing advisory-locked apply transaction, rows under any
historical source name are **deny-only** evidence: any non-permitted
identity refuses before SQL or a ledger insert, including `--record-only`.
Conflicts and duplicate current/alias rows are checked **before** an
already-applied no-op, for the selected entry and earlier same-target
priors. A good current row cannot hide conflicting history. Staging still
requires exactly one current or genuine byte-identical alias row per app
entry; differing historical rows, current-plus-history, duplicate aliases,
unknown rows and missing entries fail exactly as before.

If staging has no historical conflicting row, use the normal authorized
apply/proof route for the exact current bytes. If any conflicting row
exists, stop that apply and obtain a separately reviewed forward-repair
or environment decision. Never reset a database, rewrite/delete ledger
rows, bless changed bytes with `--record-only`, or generate fake backfill
rows to make a gate green. Source metadata is not staging proof or a
release/deployment authorization.

Tracking began with the 2026-11-03 backfill
(`docs/ops/schema-migrations-backfill-2026-11-03-app.sql` and
`-mirror.sql`, generated by
`.github/scripts/schema_migrations_backfill.py` from the frozen
operator-verified staging state). The three pre-merge applies from
#917 and #922 are recorded by the sibling `-premerge-917.sql` /
`-premerge-922.sql` files, applied only when each PR merges (or
equivalently via `apply_migration.py --record-only`), so the gate is
green immediately after the app backfill. A future shared mirror would couple
staging and production reads; the replacement is not activated and these
historical backfill files do not prove its migration state. A production
backfill or table creation requires a separate approved
[production release task](../CONTRIBUTING.md#production-releases). Production
applies use the same `apply_migration.py` path once their gate opens.

### Admin bootstrap (owner promotion)

Migration 0028 adds `users.role` (`member` default). The admin API can
change roles only for an existing admin, and an admin can never change
their own role through it. The [protected owner invitation](ops/personal-production.md)
can create the first admin during signup.

Production first launch keeps `PRODUCTION_INVITES_REQUIRED=true` and issues
the owner's email-bound invitation. The owner redeems it and enrolls a passkey. If the
owner is still a member after signup, apply any pending app migrations with
`app-migrate`, then run the protected `production-feature-arm` phase
`owner-bootstrap` on the reviewed main SHA. The phase refuses a ledger with
pending migrations. Use the same backup, restore rehearsal, database
admission window and migrator credential custody as `app-migrate`; the
admission must also carry `"phase": "owner-bootstrap"` (or
`"owner-bootstrap-restore"`), so one window cannot authorize the other. Add
`PRODUCTION_OWNER_BOOTSTRAP_INVITE_SHA256` to the production Environment
for this phase only. The workflow's `secret-scope` job runs without an
Environment. It refuses repository or organization secrets with custody names
that the production job could otherwise resolve as fallbacks.
Each invitation can promote once, and its audit row records the invitation.
Use the digest of the redeemed launch invitation or its protected replacement.
Confirm the owner has redeemed it and enrolled a passkey. The transaction verifies the redeemed
email-bound invitation, the enrolled passkey and the absence of another
admin, then records only the role change and its audit. Withdraw the digest
and migrator custody after the run. If it needs undo before the new admin
issues any invites, use the same protected procedure with
`owner-bootstrap-restore` and a fresh review and a backup taken at least
five minutes after the promotion, whose rehearsal restore shows the
promotion's audit row. The protected restore only undoes the account's latest
role change. Both phases write `user.role_changed` with
`via=protected-owner-bootstrap` and the invite ID. Confirm the role and audit
state using read-only queries after either run.

If the routed API's first-owner invitation expired unused, run
`owner-invite-reissue` with its own backup, restore rehearsal and reviewed
database admission. Set `PRODUCTION_OWNER_INVITE_ROTATION_SHA256` in the
production Environment to the original digest and the fresh replacement digest,
separated by a colon. Keep the replacement plaintext in approved custody for
the bound recipient. The transaction inherits the original email and issues a
24-hour invite only if that address has no account or live invite and the
database has no admin. A replay preserves the expiry.

To undo an unredeemed replacement, dispatch `owner-invite-revoke` with a fresh
phase-specific admission and the same two digests. Confirm the original row
and affected invite state by digest after either phase, then withdraw custody.
The owner redeems the replacement with their usual email and passkey flow
before `owner-bootstrap`.

To promote an existing staging account, run the reviewed operator step in
one transaction (replace the email and use epoch seconds for `at`):

```sql
BEGIN;
LOCK TABLE users IN SHARE ROW EXCLUSIVE MODE;
-- Precondition: exactly one row, currently a member.
SELECT id, role FROM users WHERE email = '<owner-email>';
-- The audit insert reads from the promotion itself, so no promotion
-- (zero rows updated: already an admin, or no such account) means no
-- audit row — the log can never record a change that did not happen.
-- Exactly one row must be inserted; otherwise ROLLBACK and investigate.
WITH promoted AS (
  UPDATE users SET role = 'admin'
  WHERE email = '<owner-email>' AND role = 'member'
  RETURNING id
)
INSERT INTO audit_log (user_id, action, ok, source_ip, at, subject_user_id, details)
SELECT id, 'user.role_changed', TRUE, 'ops-bootstrap', <epoch-seconds>, id,
       jsonb_build_object('old', 'member', 'new', 'admin', 'via', 'ops-bootstrap')
FROM promoted;
COMMIT;
```

(`user_id` is the promoted account: for this one operator-run change
there is no acting user, and `details.via` records that it was the
staging bootstrap.) The owner then signs in normally. After any applicable
protected production bootstrap or restore, routine role changes go through
`PUT /v1/admin/users/{id}/role`, which writes its own audit row.

The protected staging signup journey doesn't need a staging owner. Its
fixture step (`.github/scripts/staging_signup_invites.py`) creates
`staging-signup-issuer` once ever, with an audit row, and issues the
journey invites from it. This staging admin has no passkey, and its email
field is not an address, so no sign-in request can name it. Because it
counts as an admin,
staging can't use the bound owner invite. Promote a staging owner with
the operator step above. If the issuer is later demoted or deleted, or
gets a passkey, the step fails and names that check. It never promotes
or recreates the issuer.

### Admin-issued invites

Migration 0033 extends `invite_codes` (surrogate row id, issuer, kind,
optional email binding, required expiry, redemption and revocation
stamps) and adds `users.invited_by`. Signed-in admins manage invites
through the role-gated admin API: `POST /v1/admin/invites` issues one
invite (optionally bound to an email; per-invite expiry 1–30 days, or
the `invite_default_expiry_days` setting), `GET /v1/admin/invites`
(with `/status/{active|expired|redeemed|revoked}` and
`/issuer/{user_id}` filters) lists lifecycle state, and
`POST /v1/admin/invites/{id}/revoke` revokes an unredeemed invite.
The plaintext code is returned exactly once, in the issue response;
only its hash is stored, and audit rows (`invite.issued`,
`invite.redeemed`, `invite.revoked`) reference the invite by row id —
code material is never stored, logged, or audited. A code is consumed
atomically inside signup completion only, so an abandoned signup
leaves it redeemable, a committed revocation beats an in-flight
redemption, and deleting the redeemed account never frees the code.
Signup requires a valid invite and reports expired, used, revoked and inactive-issuer refusals.
Member-kind invites require current paid coverage at issuance and redemption,
including when the issuing member later becomes an admin. Admin-kind invites
from current admins are exempt from the paid-plan requirement.
Signup refuses issuerless codes except for the protected owner
invitation. Private first launch keeps `PRODUCTION_INVITES_REQUIRED=true`
through owner enrollment. Verify that the live API requires invites
before removing Cloudflare Access. See the
[protected first-launch runbook](ops/personal-production.md).

`POST /v1/admin/invites/batch` accepts a JSON object with `count` (1–50)
and optional `expires_in_days` (the same bounds and default as single issue).
Batch invites are not email-bound and don't consume member-window quota.
The entire batch and its per-invite audits commit together. The one-time
`201` response is `private, no-store` and contains `expires_at` (epoch
seconds) and `codes` (an array of plaintext codes). If the response is lost,
issuance may have committed: check the invite list, and don't retry automatically.

`GET /v1/admin/users/{id}/invite-tree` is a private/no-store browser-admin
read. It returns `user_id`, nullable `inviter_id`, up to 50 direct
`invitee_ids` (bytewise ascending), and nullable `next_cursor`. Continue
with `?cursor=<next_cursor>` on the same user; a stale or unrelated
cursor returns 422. A missing node returns 404; a deleting admin or
selected user is refused with 409. Hard deletion clears the recorded
edge. The read never consults the invite ledger or writes audit events.

### Hyperdrive bindings

| Config | ID / GitHub variable | Current PostgreSQL database | Intended binding |
|---|---|---|---|
| `nntunev2-staging` | `61c87403f119430bbc3a7f571df47002` / `HYPERDRIVE_ID_STAGING` | `nntunev2_staging` on app `main` | staging app, new runtime role (host-reported) |
| `nntunev2-prod` | `d38a229748f6452bb417c6d33d277a8d` / `HYPERDRIVE_ID_PROD` | `postgres` on app `main` | reserved prod app; clean launch DB deferred |
| `nntunev2-mb` (retired) | `1c6460d5112448888031973c87f671bc` **deleted, never reuse** | retired origin | unavailable |
| `nntunev2-mb-staging` | `f446a99b2ae147549049d6d02298eb48` / `HYPERDRIVE_ID_MB` **unset by default** | Phase A staging mirror | staging catalogue read role only |
| `nntune-mb-production` | `PRODUCTION_MB_HYPERDRIVE_ID` after protected provisioning | same mirror origin | dedicated production catalogue read role |

The three-config GET inventory from 2026-10-13 is historical. The 2026-11-06
cleanup supersedes its MB entry: deletion was followed by GET 404, and the
repository variable was removed with no environment override reported. App
staging/prod configs were untouched by that cleanup. Their older metadata
reported a shared app origin with different users/databases, caching enabled
and `origin_connection_limit = 60`; verify current settings at deployment.
A metadata GET is not an ongoing SQL connectivity or privilege test.

That default of 60 is unsafe for any login with its own `CONNECTION LIMIT`.
Hyperdrive keeps idle pooled sessions open up to its cap. In the Rank 158
Window 3 rehearsal, the default pool used up the 4-connection auth login and the
ingest route returned 503. Every Hyperdrive config for a capped login must
set `origin_connection_limit` strictly below that role's limit, with at least
one connection of headroom, because the cap is soft and can overshoot by one.
The rehearsal passed with role limits of 6 and pools of 5. For the production
ingest logins, the [reviewed connection plan](../ci/production-ingest-connection-plan.json)
holds both numbers. The
[feature-arm workflow](../.github/workflows/production-feature-arm.yml) checks
it twice. `verify-logins` requires each live role's limit to match the plan,
and `ingest-hyperdrive` and `api-arm` run it before refusing any Hyperdrive
whose cap is absent or not below that limit by the headroom. Repair a config
made earlier with the default cap by changing only its cap in place
(`wrangler hyperdrive update <id> --origin-connection-limit 5`). That keeps
the ID serving and rollback versions bind. Then re-dispatch
`ingest-hyperdrive` so the workflow reads it back.

The [protected mirror reader plan](ops/personal-production.md#protected-musicbrainz-reader)
uses separate uncached pools and read logins on the same origin. Both readers
share compute and availability with replay. Production binding needs its own
protected admission and new config ID.

The two app pools share one PS-5 single-node cluster, alongside direct
migrator/admin connections; they do **not** have independent branch allowances.
Before deploy/import, the owning lanes must validate the combined connection
budget and cache freshness against the actual origin limits. Database CONNECT
isolation does not isolate CPU, connections, storage/I/O, maintenance, or outages,
and the app single-node allocation must not be described as highly available.

App auth reads require cache-disabled Hyperdrive: the API reads sessions,
credentials, users, challenges and vaults with plain `SELECT`s through the
`HYPERDRIVE` binding (`workers/api/src/worker_entry.rs`), which Hyperdrive
caches by default (60s + 15s stale-while-revalidate, never invalidated by
writes). The staging/prod app configs (`HYPERDRIVE_ID_STAGING`,
`HYPERDRIVE_ID_PROD`) MUST be updated with
`wrangler hyperdrive update <id> --caching-disabled` before the API serves
traffic; query caching is intended only for a newly verified MB config, not
for the deleted config. Deploy checklist (with
`CLOUDFLARE_API_TOKEN`/`CLOUDFLARE_ACCOUNT_ID` exported):
`workers/api/check_hyperdrive_cache.sh --config-id $HYPERDRIVE_ID_STAGING`
(and prod) must report `caching.disabled=true`. The gate fails closed
(exit 3) without credentials; `--allow-skip` is only for secret-less CI
and MUST NOT be used in real deploys. The Worker additionally refuses to
serve traffic without `HYPERDRIVE_CACHING_DISABLED=1` for that env — set
it only after the gate passes for that Hyperdrive config (runtime
attestation, fail-closed generic 500 otherwise).
Template and contract:
`workers/api/wrangler.toml.example`, `workers/api/README.md`.

UNDO: consolidation is not reversed by reusing the deleted branch's URLs or by
blindly restoring the old PS-40 resize command. The authorized host executor's
consolidation receipt records per-step rollback; consult it with current data,
backup/retention requirements, credential-version fences, and spend authority.
No resize, split, role change, branch recreation, deletion, or credential rotation
is authorized here. Decommissioning would require consumer removal and the
applicable data-retention gate before deleting configs, roles, or databases.

## Cost basis

Public list prices and cost-as-function-of-usage formulas for Workers,
R2, KV, Queues, Analytics Engine and PlanetScale Postgres are in
[`docs/cost-basis.md`](cost-basis.md) (checked 2026-10-17). The first
measured staging bill (2026-10-13 → 2026-10-17) is recorded in section 10
of that document; plug later staging volumes into the same formulas for
updated estimates. That historical staging bill and the separate app compute
line do not measure the replacement MB mirror. Its first actual invoice must
record all-in compute, storage, backup and transfer charges against the
**≤$10/month** ceiling; modeled mirror costs are not measured billing.

### MB unavailable: deployment and runtime evidence

With `HYPERDRIVE_ID_MB` unset, `.github/workflows/deploy.yml` records
`staging-mb` as `configured=false`, `deployed=false`, `outcome=unconfigured`.
Ingest deploy requires `staging-mb.outputs.deployed == 'true'` in that same
run; otherwise it skips rather than binding an unavailable MB service. This
is not permission to treat transient matching failures as successful ingest.
The unrelated web/API e2e journey remains independent of MB. The static
contract in `e2e/tests/workflows.spec.ts` protects these deployment guards;
a green skipped lane is never deployment or runtime-health evidence.

The 2026-11-06 staging-only runtime receipt reports the MB Worker still deployed
with its deleted `MB_DB` binding, artwork R2 and cache KV retained; MB lookups
remain unavailable. Ingest had no service, queue or Hyperdrive bindings,
including no `MB_API`; both staging ingest queues had zero consumers. This is
a dated observation, not a fresh production inventory or evidence about queued
jobs. No Worker, bucket or KV deletion, MB-only ownership, licence clearance or
zero-cost claim follows. Replacement provisioning does not restore those bindings.

## Environments matrix

Binding names are chosen in Worker configs; resource names must match this table.

| Concern / intended consumer | staging | prod |
|---|---|---|
| R2 audio / stream Worker | `nntunev2-audio-staging` | `nntunev2-audio-prod` |
| R2 artwork / MB Worker | `nntunev2-art-staging` | `nntunev2-art-prod` |
| R2 archive / reserved, no consumer | `nntunev2-archive-staging` | `nntunev2-archive-prod` |
| Ingest scratch (bucket existence and 7-day lifecycle verified 2026-10-17) | `nntunev2-ingest-scratch-staging` (`ingest-scratch/`; 604800-second expiry) | `nntunev2-ingest-scratch-prod` (`ingest-scratch/`; 604800-second expiry) |
| Ingest Queue | `nntunev2-ingest-staging` | `nntunev2-ingest-prod` |
| Ingest DLQ / no consumer observed (Cloudflare metadata GET 2026-10-17; 345600 seconds observed, matching documented 4-day default with no active consumer) | `nntunev2-ingest-dlq-staging` (`e7ab1d4b284f44f094c5fe62f9bf96a5`) | `nntunev2-ingest-dlq-prod` (`e9d0a9f5549249df9eebaa5c00951328`) |
| Config KV | `nntunev2-config-staging` | `nntunev2-config-prod` |
| Stream NNTP pool (DO class) | `NntpPool` | `NntpPool` |
| Repair jobs (DO class) | `RepairContainer` | `RepairContainer` |
| Transcode jobs (DO class) | `TranscodeContainer` | `TranscodeContainer` |
| Stream meter (AE dataset) | `nntune_meter` | `nntune_meter` |
| Ingest meter (AE dataset) | `nntune_ingest_meter` | `nntune_ingest_meter` |
| Stream service (ingest `NNTP_POOL` cross-script target) | `nntune-stream-staging` | `nntune-stream` |
| API service (Web `SESSION_API` target) | `nntune-api-staging` | `nntune-api` |
| Repair service (ingest `REPAIR_CONTAINER` target) | `nntune-repair-staging` | `nntune-repair` |
| Transcode service (ingest `TRANSCODE_CONTAINER` target) | `nntune-transcode-staging` | `nntune-transcode` |
| MB service (ingest `MB_API` target; per-env `name` committed in `workers/mb/wrangler.toml:24,:61,:80`) | `nntune-mb-staging` | `nntune-mb-production` |
| Hostname | `staging.nntune.com` (+ Access; web catch-all + api `/v1/*`, `/healthz`, `/api/library` and `/api/test-codes` routes) | `nntune.com` and `www.nntune.com` serve the public home after the public edge cutover. Other `www` page requests use the apex. |
| App Hyperdrive variable | `HYPERDRIVE_ID_STAGING` | `HYPERDRIVE_ID_PROD` |
| App PlanetScale branch / PostgreSQL database | `nntunev2` / `main` / `nntunev2_staging` | same `main` cluster / currently `postgres`; clean launch DB deferred |
| MB Hyperdrive variable | `HYPERDRIVE_ID_MB` unset; MB unavailable | MB lane not enabled; shared mirror is intended topology only |
| Migration secret | `PLANETSCALE_MIGRATOR_URL_STAGING` | intentionally deferred to gated workflow |

## Binding parity check

CI job `binding-parity` (part of `ci-ok`) discovers Wrangler TOML, JSON and
JSONC configs recursively under `workers/` and `apps/`, then diffs mapped TOML
configs against this inventory for staging and prod. JSON/JSONC configs are
reported when unmapped and fail closed if mapped until parser support is added.
Required bindings per Worker are mapped
in `.github/scripts/binding_manifest.toml`, and
`python3 .github/scripts/binding_parity.py` fails on a missing binding,
staging/prod skew, or a resource name absent from the matrix or tables
above, naming the Worker, environment and binding. Resource-name drift
that predates the value-alignment work (see the reconciliation table
near the top of this document) is recorded as exact-match
`[[known_drift]]` manifest entries; delete each entry when its
wrangler value is aligned — the check fails on a stale entry. Changing
the binding values themselves, and KV key parity, are separate lanes
and out of scope for this check.

## Worker bindings

Intended consumer bindings per environment. Resource names must match the
tables above. Where a committed config still carries a stale name, the
reconciliation table in the R2 section governs: align the config to this
table, never the reverse. IDs below are non-credential binding metadata;
no database URLs or secret values are recorded here. Non-storage bindings
(Durable Object, Analytics Engine, service) are out of scope of
this table; they are inventoried with per-environment values and committed
config sources in the Non-storage bindings inventory below.

| Worker (config source) | Binding | Type | staging | prod | ID / variable |
|---|---|---|---|---|---|
| `stream` (`workers/stream/wrangler.toml`) | `AUDIO_CACHE` | R2 | `nntunev2-audio-staging` | `nntunev2-audio-prod` | name-bound, no ID |
| `ingest` (`workers/ingest/wrangler.toml`) | `AUDIO_PUBLISH` | R2 | `nntunev2-audio-staging` | `nntunev2-audio-prod` | name-bound, no ID; write-only publication binding (same buckets as `AUDIO_CACHE`), bucket name mirrored in the `AUDIO_BUCKET_NAME` var |
| `mb` (`workers/mb/wrangler.toml`) | `ART_CACHE` | R2 | `nntunev2-art-staging` | `nntunev2-art-prod` | name-bound, no ID |
| `mb` | `MB_DB` | Hyperdrive | Phase A mirror, off by default | retired | staging `f446a99b2ae147549049d6d02298eb48` / `HYPERDRIVE_ID_MB`; historical prod `1c6460d5112448888031973c87f671bc` **deleted, never reuse** |
| `api` (`workers/api/wrangler.toml.example`) | `HYPERDRIVE` | Hyperdrive | `nntunev2-staging` | reserved: do not enable; clean launch DB deferred | staging `61c87403f119430bbc3a7f571df47002` / `HYPERDRIVE_ID_STAGING`; prod `d38a229748f6452bb417c6d33d277a8d` / `HYPERDRIVE_ID_PROD` |
| `api` (`workers/api/wrangler.toml.example`) | `MB_DB` | Hyperdrive | Phase A mirror, off by default | retired | staging `f446a99b2ae147549049d6d02298eb48` / `HYPERDRIVE_ID_MB`; historical prod `1c6460d5112448888031973c87f671bc` **deleted, never reuse** |
| `ingest` (`workers/ingest/wrangler.toml`) | `LIBRARY_DB` | Hyperdrive | intended app `nntunev2-staging` | reserved: do not enable; clean launch DB deferred | same IDs / variables as `api`; prod must remain disabled until the clean launch DB is ready |
| `ingest` | `INGEST_QUEUE` (producer) | Queue | `nntunev2-ingest-staging` | `nntunev2-ingest-prod` | staging `c9e6afdea0ca487c8d20f799a052b045`; prod `2bf7e1a0edd347c9aada2afbc0c24ae5` |
| `mb` / `ingest` (shared reserved namespace) | `MB_CACHE` / `INGEST_STATE` / `INGEST_PAYLOADS` | KV | reserved `nntunev2-config-staging` | reserved `nntunev2-config-prod` | staging `1d4f21508a214ebfa8ff7b594989d6f6`; prod `9664ceed71464521bb6baae2d9374006`; all three bindings share the single reserved namespace per env (dedicated namespaces not provisioned). Keys disjoint by prefix: `ingest:checkpoint:`/`ingest:verify:` (`workers/ingest/src/checkpoint.rs`), `nzb:sha256:` (`workers/ingest/src/dispatch.rs:31`), `mb:lookup:`/`mb:release-recordings:` (`workers/mb/src/lib.rs`). Sharing couples quota/blast radius; accepted for staging; split later without code change |

Known config drift (tracked in the R2 reconciliation table, fixed by the
owning lanes, not here): the ingest queue names are aligned — the real
`workers/ingest/wrangler.toml` declares the per-environment producer, consumer
and DLQ names above. Committed declarations do not prove live consumers: the
2026-11-06 staging receipt reported none on either staging queue, and this
update makes no production-consumer claim. Do not add a nested `[[queues.consumers.dead_letter_queue]]` table: Wrangler
rejects that shape, so it will not configure dead-letter routing.

### Non-storage bindings inventory (DO, Analytics Engine, service)

Every non-storage binding with its owning worker, per-environment value,
and committed config source (file with line ranges; code constants where
they pin the name). No secret values and no uncommitted IDs are recorded
here: Analytics Engine datasets and service/DO names below are all
committed in the cited Wrangler configs. The Environments matrix above
carries the same per-environment values; this table adds the owning
worker and the exact config source for each row.

| Binding | Type | Owning worker | staging | prod | Committed config source |
|---|---|---|---|---|---|
| `NNTP_POOL` (class declaration) | Durable Object | `stream` | class `NntpPool` | class `NntpPool` | `workers/stream/wrangler.toml:22-24` (top-level), `:44-46` (staging), `:56-58` (production); migration tag `v1` `:26-28`; code `workers/stream/src/runtime.rs:44`, `workers/stream/src/routes.rs:14` |
| `NNTP_POOL` (cross-script use) | Durable Object | `ingest` → `stream` | script `nntune-stream-staging` | script `nntune-stream` | staging omits it (`workers/ingest/wrangler.toml:195-202`: target `nntune-stream-staging` does not exist); prod `workers/ingest/wrangler.toml:259-262` (per-env resolution follows the stream worker names in `workers/stream/wrangler.toml:43,55`) |
| `METER` | Analytics Engine | `stream` | dataset `nntune_meter` | dataset `nntune_meter` | `workers/stream/wrangler.toml:38-40` (top-level), `:50-52` (staging), `:62-64` (production); code `workers/stream/src/observability.rs:23` |
| `INGEST_METER` | Analytics Engine | `ingest` | dataset `nntune_ingest_meter` | dataset `nntune_ingest_meter` | `workers/ingest/wrangler.toml:136-139` (top-level), `:212-214` (staging), `:272-274` (production); code `workers/ingest/src/metering.rs:16-18` |
| `REPAIR_CONTAINER` | service | `ingest` → `repair` | service `nntune-repair-staging` | service `nntune-repair` | staging omits it (`workers/ingest/wrangler.toml:195-202`: target does not exist); top-level `:141-145`, production `:276-278`; target names `workers/repair/wrangler.toml:15` (prod default), `:50` (staging), `:69` (prod); contract note `:3-6`; code `workers/ingest/src/repair.rs:24` |
| `TRANSCODE_CONTAINER` | service | `ingest` → `transcode` | service `nntune-transcode-staging` | service `nntune-transcode` | staging omits it (`workers/ingest/wrangler.toml:195-202`: target does not exist); top-level `:147-152`, production `:280-282`; target names `workers/transcode/wrangler.toml:15` (prod default), `:51` (staging), `:71` (prod); contract note `:3-9`; code `workers/ingest/src/transcode.rs:85` |
| `MB_API` | service | `ingest` → `mb` | service `nntune-mb-staging` | service `nntune-mb-production` | `workers/ingest/wrangler.toml:154-158` (top-level), `:216-221` (staging), `:284-286` (production); per-env names committed in `workers/mb/wrangler.toml:24` (top-level), `:61` (staging), `:80` (production); code `workers/ingest/src/matching.rs:30` |
| `REPAIR_JOBS` | Durable Object | `repair` | class `RepairContainer` | class `RepairContainer` | `workers/repair/wrangler.toml:33-35` (top-level), `:61-63` (staging), `:80-82` (production); migration tag `v1` `:37-39`; Container class/image/sizing `:23-31`, `:52-60`, `:71-79`; code `workers/repair/src/runtime.rs:33` |
| `TRANSCODE_JOBS` | Durable Object | `transcode` | class `TranscodeContainer` | class `TranscodeContainer` | `workers/transcode/wrangler.toml:34-36` (top-level), `:63-65` (staging), `:83-85` (production); migration tag `v1` `:38-40`; Container class/image/sizing `:23-32`, `:53-62`, `:73-82`; code `workers/transcode/src/runtime.rs:34` |

Notes, all referencing (not changing) owning-lane state:

- The real ingest config carries per-environment values for its
  cross-script and service targets: staging binds only `MB_API` to
  `nntune-mb-staging` (`workers/ingest/wrangler.toml:216-221`) and omits
  `NNTP_POOL`, `REPAIR_CONTAINER` and `TRANSCODE_CONTAINER` (`:195-202`),
  while the top-level and production sections restate the full prod shape
  (`:108-115`, `:141-158`, `:259-286`). Stream, repair and transcode have
  explicit per-env `name` overrides committed in their configs, so their
  per-environment resolution follows the target workers' committed names
  above; mb likewise commits per-env names (`workers/mb/wrangler.toml:24`,
  `:61`, `:80`), which ingest's per-env `MB_API` targets name directly.
- The repair and transcode Workers are not yet deployed: their config
  headers (`workers/repair/wrangler.toml:11-13`,
  `workers/transcode/wrangler.toml:11-13`) require Cloudflare Containers on
  the existing plan (no new spend) with deploy as a later operator action.
  Until then the `REPAIR_CONTAINER` and `TRANSCODE_CONTAINER` target names
  are reserved, not live — which is why the ingest staging section omits
  those bindings: Cloudflare fails a deploy whose service-binding target
  does not exist.
- Deploy order is stream, mb, repair and transcode (once Containers are
  enabled) before ingest. Ingest reaches the per-user `NntpPool` object
  through the cross-script `NNTP_POOL` binding
  (`workers/stream/wrangler.toml:4-8`); its staging section declares only
  the `MB_API` service binding to `nntune-mb-staging`
  (`workers/ingest/wrangler.toml:216-221`, mb-first), re-adding
  `NNTP_POOL`, `REPAIR_CONTAINER` and `TRANSCODE_CONTAINER` per environment
  once each target Worker deploys (see the operator runbook below).

## Worker build tools

The api, mb, ingest and transcode Workers use the ordinary tool pins in
`.github/worker-toolchain.json`. Stream and repair share a second profile
because their lockfiles select the same `worker` and `wasm-bindgen` releases.
Stream uses the workspace lockfile. Each of the other five has its own.
The Actions-only helper
`.github/scripts/worker_tools.py install` prepares worker-build and
wasm-bindgen-cli by checking their exact-version crate archives against the
manifest, unpacking bounded regular files into fresh directories and using
`cargo install --path` with each shipped lockfile and `--locked`. Package
identity must match the selection. Cargo runs from the repository, not the
download directory. The helper also prepares checksum-verified esbuild and
wasm-opt executables; only the selected regular executable is read from
each binary archive. No npm
package scripts are run. Cargo has no stable native release-age filter or
blanket build-script/proc-macro refusal; exact pins, registry/archive checks
and credential-free Actions builds do not eliminate that residual trust.

The helper exports absolute `WASM_BINDGEN_BIN`, `ESBUILD_BIN` and
`WASM_OPT_BIN` paths and a fresh `XDG_CACHE_HOME`. It refuses Cloudflare
environment variables. The committed Wrangler build commands invoke only
`worker-build --release -- --locked`; prepare the canonical tools first.
On the shared host, run Wrangler from the Worker directory so the
`worker-build` shim selects the version from the nearest `Cargo.lock`.
For a lane without that shim, prepare the exact manifest pin under a
lane-local Cargo `--root` and prepend its `bin` directory to that lane's
`PATH`. Keep tool installs out of Wrangler commands and shared Cargo roots.
Run full builds under the
[Actions verification contract](../CONTRIBUTING.md#verification-github-actions-first).

The staging lanes prepare tools and build before any Cloudflare credential
step. Before worker-build's own metadata lookup, they run `cargo metadata
--locked --format-version 1` and reject lockfile changes after each build.
This preflight matters because worker-build's initial metadata lookup does
not receive its forwarded build flags. Each captures the release build log
and runs `worker_tools.py
check-build <log>` to require all three resolved overrides and an empty
worker-build download cache. A failed build or verification prevents upload.
The generated upload configs omit `[build]` entirely, so the supported
`deploy --env staging --var BUILD_SHA:<sha>` command consumes the prebuilt
entry point without running another custom build. The committed local
configs retain their installed-binary build command. Existing configuration,
Hyperdrive, schema, ingest-enable and deployment outcome gates remain in
force. Production workflow and secret scope are unchanged.

The required `worker-release-builds` CI job checks the canonical pins
against each Worker's lockfile and rejects inline tool installs in Wrangler
configs. It builds and dry-runs Stream, Repair and Transcode through their
committed configs without deployment credentials or container rollouts.
Its negative tests cover changed archives, missing overrides,
fallbacks, cache contents and workflow/config agreement. After building,
`check_worker_upload.py` runs the actual config generators and pinned
Wrangler upload argv with `--dry-run`, including both API mirror states.
Poisoned build tools refuse any second build; a restored custom-build
negative control must invoke that refusal. No live deployment is performed.
The CLI reuses the web lockfile, with lifecycle scripts disabled and a
three-day resolution age policy; existing lock entries are not a
retrospective publication audit. No lifecycle-script exemption is granted.
Retain the exact-head Actions job link and build-log artifact with review
evidence; a skipped staging lane is not deployment evidence.

For the staging API, keep `redact_query_string = true` under
`[env.staging.observability]` in the deploy workflow's generated TOML. The
upload check also reads the pinned Wrangler CLI's `--outfile` multipart body
and requires `observability.redact_query_string` to be the boolean `true`
in the `metadata` part for both mirror states. It never prints or publishes
that body. This catches a CLI that accepts the TOML but drops the setting on
upload. Confirming the effective setting requires deployed staging readback.
The same CI job exercises an offline verifier with a synthetic
invocation record. The normalized fixture has `kind`, `worker`, `probe_id`,
`method` and `url` fields. The verifier requires a GET invocation from the
staging API Worker, a per-run probe ID supplied independently of the record,
and the exact query-free synthetic URL. It reports only a verdict or a fixed
failure reason.

The protected production workflow checks redaction in a Wrangler `deploy`
dry run and reads the production web Worker's effective settings before
promotion. Observability is a Worker-level setting. Wrangler `versions
upload` omits it, so the workflow first applies the reviewed block with the
[script settings API][worker-settings]. A version rollback keeps it.
A future production API lane must verify its own effective
redaction before issuing production Subsonic credentials.

[worker-settings]: https://developers.cloudflare.com/api/resources/workers/subresources/scripts/subresources/settings/methods/edit/

Before any real Subsonic credentials are provisioned, the authorized
operator must read back query-string redaction in the deployed staging API
Worker's observability settings and verify it in that Worker's invocation log:

1. Through the existing staging Access policy, send a read-only
   `GET /v1/plans?redaction_probe=synthetic-only`. Include no application
   session, authorization header or Subsonic credentials. An application
   `401` is expected without a session; an Access denial is not a probe.
2. Match the request by time, method and path in the **staging API Worker**
   invocation logs. Do not use a web Worker event or treat a missing event
   as a pass. The matching event must contain no query string. The API's
   `/v1/*` route still matches with a query; its exact `/healthz` route does
   not.

Repeat both checks after relevant uploads or mount/configuration changes,
which can change the effective setting. Record the deployed SHA and outcome,
not the raw URL or log event. Keep raw request URLs and query strings out
of application log fields independently, per the
[logging standard](logging-standard.md).

## Private listening qualification

`PRIVATE_LISTENING_COHORT` is an optional API Worker setting. Leave it unset
on default builds. An explicitly configured cohort uses `owner_user_id`, up
to eight `invite_ids`, and a shared `expires_at` in Unix seconds. Use the
existing administrator account and email-bound single invites it issued in
the same environment. Carry only ledger IDs in configuration. Keep invite
links and actual cohort configuration in private custody. Signup always requires a valid invite.
The cohort setting restricts Library, catalogue and play grants to the named
cohort while set. Regular account and billing routes retain their own access
rules. Unset the cohort setting to use the regular paid playback gate.
When the deadline expires, the cohort setting continues to refuse Library
and playback until a qualified configuration change restores access.

Open `/admin/invites/issue`, choose **Single invite**, enter the recipient's
email, and use **Create invite** and **Signup link**. Find the resulting row
ID in `/admin/invites`. In `/signup`, use **Email**, **Invite code (if you
have one)** or the prefilled link, **Create account with passkey**, **Email
code**, then **Finish creating account**. The owner uses `/login`. Verify the
Library with `library-item`, its **Refresh** action and the explicit access
refusal message after revocation. Observe `GET /api/library` and
`POST /v1/plays` with a synthetic Library track.

Test anonymous and unlisted sessions, absent and refused invites, the cohort
deadline, and revocation by removing a ledger ID while retaining the cohort
setting. Before redemption the invite ledger's existing **Revoke** action
also refuses enrollment. Already signed play grants can remain valid until
their expiry, up to 15 minutes. Confirm an empty payment history and no
Stripe credentials for the synthetic cohort. Keep the music-video interface
off. Exclude payment checkout, paid renewal/grace, member-issued invitations,
real media delivery, range/seek behavior and consumption metering from this
access-only evidence. Run the existing paid signup-arrival case with the
cohort setting absent, since it expects the Billing destination. Preserve the
same serving build identity when qualifying the two configurations.
Apply the existing staging promotion checklist to any release candidate.

## Isolated PR test sites

Label the same-repository PR `test-site-build` and record its current head and
successful `deploy-test-site` build run. The artifact expires after one day.
The deployment requires an exact-head GitHub approval from an organization
member or a reviewed entry in [the test-site policy](../ci/test-site-admission.json)
on protected `main`. A policy entry records the independent review and binds
the PR number, full head SHA, lane and build run. A new head or build requires
fresh admission. An unresolved member change request blocks either path.

Dispatch `deploy-test-site.yml` on `main` for the reviewed source:

```sh
gh workflow run deploy-test-site.yml -R TogetherWeOwn/nntunev2 --ref main \
  -f lane="pr${pr}" -f pr="$pr" -f sha="$head_sha" -f build_run="$build_run"
```

Keep the deploy job's `SMOKE PASS` line with the PR evidence. It identifies the
`workers.dev` site and deployed SHA. After recording proof, dispatch
`test-site-sweep.yml` on `main` with `only=ts-nntunev2-pr<N>` and verify the
removal log. The hourly sweep also cleans up closed, merged, idle or expired
sites. Each NNTune site has a disposable PlanetScale database and runtime
login, Hyperdrive, R2, a queue, KV and Worker-local secrets.

Both workflows use the staging environment's
`TEST_SITE_CLOUDFLARE_API_TOKEN` for the Cloudflare account with the test
subdomain. It can manage Worker scripts, R2, Queues, KV and Hyperdrive, and
explicitly has KV read permission for the sweep inventory. The workflows
publish with empty routes and use workers.dev for the site hostname.

## Staging promotion checklist

Promotion is `main` HEAD → staging. Production promotion is a later gated
lane. Complete the shared boxes and the applicable journey box on the exact
head being promoted.

### Private Stream staging

`staging-stream` uses the same serialized `deploy.yml` push as the staging
API. Leave `STREAM_STAGING_DEPLOY_ENABLED`, `PRIVATE_PLAYBACK_STAGING_ENABLED`
and `PRIVATE_MUSIC_STAGING_JOURNEY` unset until the upstream runtime and
staging prerequisites pass. The first internal-only Stream deploy can use
`STREAM_STAGING_DEPLOY_ENABLED=true` alone. After its version is verified,
set `STREAM_SERVICE_STAGING=nntune-stream-staging` on the next staging API
deploy to complete the service binding in both directions.

Use the dedicated versioned S3 fixture bucket `nntunev2-private-fixtures-staging`
or the dedicated Kofra staging bucket described below.
Set the staging repository variables prefixed `PRIVATE_PLAYBACK_STAGING_`
for `S3_CONFIGURATION`, `S3_BUCKET`, `S3_ENDPOINT`, `S3_REGION` and
`ROOT_VERSION`. The configuration and root-version IDs are lowercase
UUIDv4. Provision the read-only S3 credentials and the 64-character
lowercase hex root key on `nntune-stream-staging` in Worker secret custody. Share
`PRIVATE_PLAYBACK_CUSTODY_SECRET` with the staging API only, independently
of `PLAY_GRANT_SECRET`. Keep the upload writer's credentials separate.
Arm `PRIVATE_TRIAL_UPLOAD_STAGING_ENABLED=true`,
`PRIVATE_PLAYBACK_STAGING_ENABLED=true`, and the private journey together.
The same arm prepares the staging API and browser build settings. Supply
`PRIVATE_PLAYBACK_STAGING_ENVIRONMENT` and `PRIVATE_PLAYBACK_STAGING_LIBRARY`
as lowercase UUIDv4 identifiers for the dedicated synthetic namespace. Staging
API and Stream use the same S3 configuration, bucket, and root-version IDs.
Keep the cohort setting, root key, custody secret and play-grant key in
staging Worker secret custody. The shared gate validates all API and Stream
settings before either deploy starts. The armed web build waits for both
Workers to report successful deployments from the same run and commit.

To select Kofra, set `PRIVATE_PLAYBACK_STAGING_S3_BUCKET=nntune-staging` and
use a new storage configuration ID. The protected GitHub `staging` Environment
supplies `KOFRA_S3_BUCKET=nntune-staging`, `KOFRA_S3_ENDPOINT` and
`KOFRA_S3_REGION`. It also supplies `KOFRA_S3_RW_ACCESS_KEY_ID` and
`KOFRA_S3_RW_SECRET_ACCESS_KEY` for the API, and `KOFRA_S3_RO_ACCESS_KEY_ID`
and `KOFRA_S3_RO_SECRET_ACCESS_KEY` for Stream. Provision each pair for that
bucket and keep the settings fixed through the deploy. Run the protected
[provider preflight](../.github/workflows/staging-trial-provider-preflight.yml)
with `mode=kofra` before arming. Require conditional create, overwrite refusal
and a full SHA-256 readback with the read-only key. Confirm the application
journey verifies the finalized media and digest pages and serves the exact
authenticated byte interval. Kofra pins use the provider version when one
is returned. Clear the arm through protected restore and retain the bounded
synthetic objects in the Kofra bucket. The versioned fixture bucket keeps its
separate cleanup procedure.

Arm only once the browser API adapter
and its receipt store, Stream runtime, and Library client are on the candidate.
Before accepting the trial, verify a browser disconnect through the relay
closes the upstream read and settles only the acknowledged byte prefix.
For that drill only, set `PRIVATE_PLAYBACK_STAGING_READ_OBSERVATION` to a
fresh 16-byte observation ID in lowercase hex, a colon, and the lowercase
SHA-256 hex of the UTF-8 synthetic track ID. Open a fresh committed play
through the dedicated unbuffered relay. Read the first plaintext chunk and
cancel while the paced synthetic origin still has ciphertext outstanding.
The ordinary Playwright Access wrapper can buffer the response. Establish
timing at the paced origin because tail events may arrive together after
the request ends.

Use read-only Stream tail access. Keep the provider payload in memory and
select records by `fields.observation_id`. Retain the event name and actual
request trace. Require `private_storage_read_started` then
`private_storage_read_aborted` on one trace, with no completion. In a separate
unbuffered control, drain to EOF and require the start and completion on the
same trace, with no abort. Wait for the terminal event before starting the next
control. Missing or ambiguous events are inconclusive. Verify the canceled
play's settlement against the acknowledged prefix independently. Clear the
observation variable before the disable deploy.
Retain the version ID, deployment ID, `BUILD_SHA` and playback mode from
the Stream job summary alongside the browser run. To restore the default,
clear `PRIVATE_TRIAL_UPLOAD_STAGING_ENABLED` first, then clear
`PRIVATE_PLAYBACK_STAGING_ENABLED`. Remove each value wherever it is set in
repository variables or the protected `staging` environment. Keep
`STREAM_STAGING_DEPLOY_ENABLED=true` for the next protected deploy and follow
the [private journey
cleanup](../e2e/README.md#private-music-journey-preparation). Cancel queued or
in-progress armed deploys and use a fresh protected push to `main` so the
staging gate reads the cleared settings. A partial rerun can reuse the armed
gate output. Verify that the fresh run deployed the staging API and that its
Stream receipt confirms `private_playback_enabled=false`, then unset
`STREAM_STAGING_DEPLOY_ENABLED`.

If Wrangler uploads Stream but the version readback fails, treat the
previous mode as unknown. Clear the upload, playback and private journey arms
and use the same protected disable deploy before retrying with a fresh invite. A failed
readback gives no serving evidence.

### Headless playback staging

Set the repository variable `HEADLESS_PLAYBACK_STAGING_ENABLED=true` to arm
[headless playback](playback-leases.md) on staging. The next protected
`deploy.yml` push then deploys the staging API with `HEADLESS_PLAYBACK = "1"`
and `STREAM_PUBLIC_ORIGIN = "https://stream-staging.nntune.com"`. An empty
or `false` value leaves both unset; any other value fails the job.
`deploy-production.yml` never sets either. Production arms them through
`production-feature-arm` `api-arm`; see
[headless playback](ops/production-playback-arm.md#headless-playback).

Prerequisites:

- The staging API holds `NATIVE_REST_PEPPER_BASE64`,
  `NATIVE_REST_PEPPER_VERSION` and `PLAY_GRANT_SECRET` in Worker secret
  custody, and `nntune-stream-staging` holds the same `PLAY_GRANT_SECRET`.
- `stream-staging.nntune.com` is a Workers custom domain on
  `nntune-stream-staging`. The operator attaches it in Cloudflare because the
  deploy token cannot write DNS. Stream deploys leave it attached. The hostname
  has no Access application. Stream verifies playback grants on
  `GET /play/{track_id}` and forwards the exact Sonari completion `POST` to the
  API for signature verification. When [artwork](artwork.md) is armed, an API
  Worker route also serves anonymous cached art at `/v1/art/*` on this hostname.
  After a Stream deploy, verify that `GET /play/x` without a grant and a
  completion `POST` with both signature headers and an invalid tag return 401.
  An unconfigured callback receiver returns 404 for the `POST`. `GET` on
  `/v1/internal/request-fulfilment/source-callback` always returns 404.
- `GET /v1/tracks` and `GET /v1/tracks/{id}` read the catalogue mirror, so
  they answer 503 until the [MB staging mirror](#operator-runbook-enabling-staging-mb--staging-ingest)
  is armed.

The acceptance fixture is one synthetic `example.test` account with an
active subscription and one library row for a real (CC0) mirror release. Its
`ntk_` key has `stream:read` and `library:read`, expires after 30 days and is
staged as the `staging` environment secret `HEADLESS_ACCEPTANCE_KEY`. One of
its recordings has a generated test tone in `nntunev2-audio-staging` under
the legacy `track/{recording}` pointer. Dispatch
`headless-staging-acceptance.yml` on `main` with that recording and the
plan's `max_concurrent_streams`. To disarm, unset the variable and push.
Keep the custom domain attached while `ART_STAGING_ENABLED=true`; detach it
only after an art-disarmed staging API deploy has succeeded.

### Paid billing staging (Stripe test mode)

Set the repository variables `PAID_BILLING_STAGING_ENABLED=true` and
`STRIPE_PORTAL_CONFIGURATION_STAGING=bpc_...` to arm the
[paid-invite journey](paid-invite-acceptance.md) on staging. The next protected
`deploy.yml` push deploys the staging API with `INVITES_REQUIRED = "true"`,
`PAID_INVITE_BILLING = "1"` and that test portal configuration. An empty or
`false` arm leaves all three unset; any other arm value, or an arm without a
`bpc_` id, fails the job before a config is written. Nothing here selects live
mode: the Worker accepts only `sk_test_` keys and refuses live objects.

The operator puts `STRIPE_SECRET_KEY` (test mode) and `STRIPE_WEBHOOK_SECRET`
in the staging API Worker's secret custody; the deploy never writes them. Put
them in place and seed `plan_prices` before setting the arm: without the
secrets, purchases refuse per request and the hourly reconcile logs
`paid invite reconcile did not complete` each hour. Arming also turns on the
paid plan list, the paid webhook handler and `canChangePlan: false` for staging
accounts. Signup is already invite-only. To disarm, unset the arm variable and
push. Production workflows never set these; production billing needs its own
reviewed live-mode slice.

### LRCLIB lyrics takedown

Verify the [approved clean database and production Hyperdrive target](#planetscale-postgres).
Apply migration `0074` and deploy the API through the protected production
release. A reauthenticated administrator then sends
`PUT /v1/admin/settings/lyrics_enabled` with `{"value":1}` in production.
Record the update and verify member and TWO Music reads. To disable lyrics, send
`{"value":0}` and verify a previously cached track returns 404 on revalidation.

On a removal request, block the track first. Reauthenticate as an administrator
and send a `PUT` to
`/v1/admin/tracks/{track_id}/lyrics/takedown` from the same-origin browser session.
Send `{"requesting_org":"Example Rights Holder","requested_at_ms":1796426880000}`
with the request date in Unix milliseconds. Include `lrclib_id` as a positive
integer when known. Record only the organisation name. The API records when
it acted, blocks any matching cached provider IDs and purges their lyrics.
Keep the track ID and request reference, then verify `404 lyrics_removed`
as a member while lyrics are enabled.

Reply within two business days. Route formal legal letters, litigation threats
and licensing demands to MausBot after blocking the track.

### Gate incident reporting

`gate-incidents.yml` scans completed main-branch `deploy`, `e2e-staging`
and `deploy-production` runs every ten minutes (or on manual dispatch from
`main`), without the privileged `workflow_run` trigger. Existing `deploy`
runs triggered by either `push` or `workflow_dispatch` are included; schedule
is not a supported event for that workflow. All sources must be completed,
same-repository main-branch runs with a valid SHA. Its separate
issue-writer job opens one
`incident` issue per workflow/job key, comments on repeats and closes it
with a recovery comment after a successful job with its required evidence
step. Unconfigured/skipped smoke and skipped deployment jobs do not recover
an incident. Ordering is per gate: a newer run that skips the gate cannot
erase its earlier failure or recovery. Each keyed issue records its last
source run/attempt, including after closure; issue activity time is not a
proxy for failure time. Older evidence cannot close/reopen a newer episode.
The scheduled scan batches the issue listing, uses ETags for run listings and
live identity checks, and caches complete job evidence by SHA, run and attempt.
It restores one-day metadata from its prior successful scheduled run on main
with matching reporter and workflow content. Cache misses use live reads.
`GitHub readback` counts reporter REST, GraphQL, REST 304s and job cache hits.
Recurrence reopens the existing keyed issue. Repeat and recovery comments carry
an occurrence identity: retries reconcile delivery before skipping a recorded
source, including when a write succeeded but its response was lost. Initial
issue creation is the opening notification, not an additional repeat comment.
Delivery intent, occurrence and progress cursor are persisted on the issue
before posting. The scheduled scan first checks a complete single REST
comment page when the issue has no saved cursor. Longer histories, saved
cursors, and oversized REST pages use read-only GraphQL, with at most ten
requests per reconciliation, **including failed oversize reads**.
Pages start at at most 100 complete bodies; the hard HTTP
response limit remains 2,097,152 bytes (the reader requests one extra byte to
detect overflow). A byte-saturated read halves the page size, down to one,
without moving the cursor. Bodies and receipt markers are never truncated.
The reduced size and last examined cursor are saved on budget exhaustion and
reused on later invocations; old state without a size starts at 100. A single
comment response still exceeding the byte limit leaves delivery pending and
prints a fixed diagnostic requiring manual investigation. It never marks
delivery successful or prevents unrelated gates from being processed. Other
API errors, including refusals, still fail the reporting job.

Reaching the request budget saves progress and defers only that gate, rather
than assuming an unexamined receipt absent. Later scans resume the persisted
intent even when its source run has left the recent-run window. **Newer
transitions deferred behind it are not queued.** After the old intent drains,
a missed newer transition can require deliberate run-ID replay after checking
newer evidence; repeated scans are not an all-occurrence delivery guarantee.
Existing issues without delivery state migrate by scanning from the beginning;
subsequent occurrences retain the last completed delivery's lower bound.
Accumulated comment history has no fixed lifetime count ceiling, subject to
these byte, request and catch-up limits. A delivered marker prevents duplicate
notifications after a lost response or failed final PATCH; recovery closes only
after delivery is confirmed. Keep existing gate keys stable.
The existing MB/ingest job names are observed only; reporting does not
enable those lanes or change their retirement/qualification holds.

The observer uses job and step conclusions as evidence and leaves the
observed runs' logs, artifacts and code untouched. Issues carry the source SHA, attempt URL, fixed gate
name, failing step numbers and expected-versus-observed job conclusion.
Numeric journey counts remain in the linked gate summary; absence from the
jobs API is not a fabricated measurement. A manual promotion's source SHA
is not its selected target SHA; consult that run's preflight for the target.
Reporting success is neither staging qualification nor production approval.

The observer needs only `contents: read`, `actions: read` and job-scoped
`issues: write` with the existing workflow token. The `incident` label must
exist. API failures fail the reporting job; inspect the observer's Actions
run if an expected incident is absent. The inherited all-state labelled-issue
listing is bounded to ten REST pages of 100 rows: it succeeds only below
1,000 listed rows, and **exactly 1,000 also refuses**, because no shorter final
page established completeness. Listed pull requests count toward this ceiling,
even though they are excluded from incident matching. Saturation prevents
pending reconciliation as well as new delivery; this observer does not claim
population-scale or all-history coverage. The existing incident intake owns
routing issues to an accountable responder; an issue alone is not a hold
owner. The Actions-only reporting schedule performs API reads and issue
writes; it never starts staging resources, alarms, probes or keep-alive,
and introduces no always-on staging/preview runtime or new credential.

Each scan considers the latest 100 created runs per workflow and selects
trusted completed runs updated within the last hour, at most ten total.
The snapshot is collected before writing, then processed oldest source first
so observed failures followed by recovery leave an incident trail. The runs
listing exposes the latest attempt, not every attempt: a failure rerun green
between scans can be missed; exhaustive attempt delivery is not claimed.
Newer completed sources outside that one-hour candidate window still supply
per-gate supersession evidence from the same history snapshot, even with no
prior incident or after closure. Skipped/unevidenced gates do not supersede.
At most ten such additional sources are read before any writes; exceeding
that evidence bound fails the scan. Repeated scans reconcile missing delivery
without repeating a delivered occurrence. A saturated recent history window
or more than ten candidates also fails before writes, rather than silently
truncating. Inspect reporting failures promptly: Actions schedules
can be delayed, and an outage beyond one hour or a rerun older than the latest
100 created runs requires deliberate run-ID replay after checking newer
evidence. The scan is bounded catch-up, not durable all-history delivery.

There is no scheduled production promotion workflow here: production is
manual-only. Consequently there is no scheduled six-hour production-hold
detector. Completed failed/cancelled promotion attempts are reported, but
an attempt still waiting on an environment approval is not completed and
is not detected by this observer. Do not claim unattended hold coverage.

For an authorized read-only assessment of a completed main-branch run,
use the `gate-incidents.yml` manual dispatch on `main` with
`mode=run-id-dry-run` and `run_id=<run-id>`. The ID must be a positive ASCII
decimal without leading zeros, at most 20 digits. This uses the same trusted
checkout, main-ref guard and `gate-incident-writer` serialization as normal
reporting. It invokes the existing reporter with `--run-id` and **always**
`--dry-run`; there is no dispatch boolean or mode that enables targeted writes.
The default `mode=recent` requires an empty run ID and retains the scheduled
one-hour reporting lane. Unsupported modes, ambiguous inputs and invalid IDs
fail before invoking the reporter; they never fall back to writing.

Dry runs perform REST GETs and read-only GraphQL queries. The Actions log keeps
all planned issue actions, including unrelated gates and pending-delivery
reconciliation, plus holds, supersession and refusal diagnostics; do not filter
the report down to one alert. A read refusal fails the job, not a successful
empty assessment. No observed source is executed and no artifacts are fetched.
Offline selector and API-fixture tests run in the required `release-proof` CI
job; neither reporting mode starts staging or production resources.

This read-only route does not authorize a dispatch, a write-capable replay or
incident closure. Before any separately admitted write route, verify the exact
run/attempt/SHA, trusted reporter revision, newest qualifying evidence, complete
all-state incident/pending intents and the entire action set under serialization.
The historical CLI still supports writes; do not run it from a host to bypass
the workflow or an incident hold. Legacy job success is not paid-product
admission, safe-target qualification, measured counts/skip/budget or identity
proof, nor bounded startup/use-window/cleanup evidence. Preserve each incident's
recovery contract and qualification holds. A successful dry-run never triggers
writes automatically, and an observer success alone is not verified recovery.

### Production seed precondition (one-time)

The first rollback target is a binding-free maintenance Worker, not a direct
application deploy. Do not bypass the production lane to seed the app.
Promotion stays disabled; bootstrap changes no DNS, routes or triggers.
Cloudflare documents [empty Worker creation](https://developers.cloudflare.com/workers/platform/infrastructure-as-code/),
but [version upload with `deploy=true`](https://developers.cloudflare.com/api/resources/workers/subresources/beta/subresources/workers/subresources/versions/methods/create/)
and [deployment creation](https://developers.cloudflare.com/api/resources/workers/subresources/scripts/subresources/deployments/methods/create/)
do not document a deploy-only-if-undeployed condition. Actions serialization
cannot stop a concurrent provider write between the empty read and deployment.

1. **Release task owner and independent release reviewer.** Apply the
   [production release process](../CONTRIBUTING.md#production-releases).
   The reviewer explicitly accepts the seed and exact launch SHA after M1,
   staging admission, security and QA evidence, exact-head CI and migration
   ledger review. The application staging run supplies admission evidence.
   Record same-build staging evidence for the pinned maintenance artifact
   separately. For this first deployment, rehearse the close/undo procedure
   below where supported. Stop before dispatch if staging has no supported
   lane for the maintenance artifact or the required evidence is incomplete.
   The release task owner verifies `production` Environment protection with
   the GitHub custodian and coordinates configuration of the hostname and
   `PRODUCTION_DEPLOY_ENABLED` for the accepted window only.
   Keep `PRODUCTION_ACCEPTED_SHA`, `PRODUCTION_WORKER_ID` (immutable `nntune-web` ID), Worker-scoped bearer and matching account in `production` only; a presence-only check during staging admission rejects inherited Cloudflare secrets.
2. **Route custodian:** Immediately before dispatch, inventory every applicable zone and page, including wildcards, with existing read-only access. Refuse gaps; record zones, Worker ID, SHA, read time and zero matches.
   The GitHub custodian sets `PRODUCTION_BOOTSTRAP_ROUTE_PROOF` only in `production`: JSON with `worker_id`, `sha`, `checked_at` (`YYYY-MM-DDTHH:MM:SSZ`) and numeric `route_count: 0`.
   Freeze routes and keep this lane the sole Worker writer through readback. The Worker token cannot list zone routes.
3. **Release task owner.** Start a fresh `mode=bootstrap-maintenance` dispatch on `main` at the accepted `sha`. Actions reruns are refused.
   Under the mutation lock, require proof ≤30 minutes old, empty deployment/version/binding inventories and no custom domain, workers.dev or previews.
   One [upload by immutable ID with `deploy=true`](https://developers.cloudflare.com/api/resources/workers/subresources/beta/subresources/workers/subresources/versions/methods/create/) installs `worker.mjs` at 100%. Record verified readback.

   **Offline approval example.** `<original-run>`, attempt `1`, at `<same-sha>`
   received `production` Environment approval and stopped. After **Close/undo**,
   complete readbacks showed zero deployments and versions. The operator followed
   steps 1–3 to reopen the window with a fresh route proof and dispatch
   `<replacement-run>`, attempt `1`, at that SHA, still the tip of `main`.
   Its `bootstrap-maintenance` job is waiting for `production` approval.

   Match the replacement run ID and attempt in Actions job details and check
   that run's deployment review history for `production` approval. The earlier
   approval belongs to `<original-run>`. Record the replacement run and attempt
   and leave Environment approval and the release outcome pending. Retain the
   independent exact-SHA release review decision. An Actions rerun of the original
   run keeps its ID and increments the attempt. The **Require the exact Release
   Manager-accepted SHA** step refuses the higher attempt even with the same SHA.
   See the [protected bootstrap job](../.github/workflows/deploy-production.yml).

4. **Close/undo:** Disable `PRODUCTION_DEPLOY_ENABLED` and clear the accepted SHA and route proof. To abort an in-flight run, cancel it too and reconcile Worker, deployment and route state before any retry.
   Verify the seed remains unrouted and unexposed. Leave it and the Worker intact; re-entry refuses. Reverse only separately accepted cutover routes/DNS.

#### Offline rehearsal for cancelled production approval

In this example, `<cancelled-run>`, attempt `1`, passed `production-preflight`
and `staging-evidence` for `mode=bootstrap-maintenance` at `<accepted-main-sha>`.
While `bootstrap-maintenance` waits for `production` Environment approval,
follow **Close/undo** and record the following in the private release record.

- Actions shows the exact run and attempt ended `cancelled` before the
  protected job started. **Seed only the pinned, empty maintenance Worker**
  never ran.
- Read-only inventories for the pinned Worker in the pinned account show
  zero deployments and versions. Worker references remain empty, `workers.dev`
  and previews are disabled, and the complete route inventory shows zero matches.

Keep the release outcome pending. If the seed step may have run or any
readback is missing or disagrees, reconcile Worker, deployment and route state
before restart. When the evidence confirms the seed was never written, use
steps 1–3 to reopen the window and make a fresh dispatch on `main` with a fresh
route proof. If `main` moved, qualify the new commit first. Use the replacement
run's approval check in step 3 and record verified seed readback on completion.
The release outcome stays pending until the existing release procedure has
complete evidence. See the [first private release handoff](#first-private-release-handoff).

### Maintenance page releases after first launch

Rehearsals use the pinned first-launch `worker.mjs` until the styled `ci/production-maintenance/release-worker.mjs` lands.
Dispatch `deploy-production-maintenance` on protected `main` with the full candidate SHA.
Both `test` (disposable workers.dev) and `staging` (existing `nntune-maintenance-staging`)
verify the 503 and restore the seed. `deploy` needs `PRODUCTION_DEPLOY_ENABLED=true` and serves maintenance at 100%.
Exclude other Worker and route writers through readback. In the production Environment, pin
`PRODUCTION_MAINTENANCE_RELEASE_SHA`, `PRODUCTION_MAINTENANCE_RELEASE_MODE=deploy` and
`PRODUCTION_MAINTENANCE_BASE_DEPLOYMENT` (the current deployment ID).
Record the resulting deployment ID. To roll back, retain the SHA and baseline, set the mode to
`rollback` and pin that deployed ID in `PRODUCTION_MAINTENANCE_LIVE_DEPLOYMENT`.
Verify restored health and clear the pins before app promotion. Reconcile ambiguous writes against provider history.

### Production Worker secret-shape gate

The production lane allows the Worker name and the reviewed observability
settings in `[env.production]`. The gate step runs
`node ci/check-production-secrets-shape.mjs` before uploading a version.
The web Worker has no bindings; the upload adds `CF_WEB_ANALYTICS_TOKEN`. The redaction checks
require boolean `true` for `observability.redact_query_string` in both the
dry-run deploy metadata and the effective Worker settings. The secret-shape
check runs on the validated promotion SHA in the `deploy-production` job. It is an offline
shape check — no credentials, no network — that reads key names only and
never reads or prints values
(`ci/check-production-secrets-shape.mjs:6-7`).

### Protected production Worker recovery

App promotion stays disabled. Before first release, verify empty production
state with a read-only check, take a snapshot before the first schema change,
and record the switch-off plan. Keep provider restore proof separate.

Keep `PRODUCTION_ROLLBACK_CUSTODY` and `PRODUCTION_ROLLBACK_INTENT_KEY`
(a separate random 256-bit key in lowercase hex) in the protected `production`
Environment. The custody JSON pins the accepted `sha`, `account`, immutable
`worker`, private `domain`, fresh `checked_at` (ISO UTC with milliseconds),
private `evidence_sha256`, exact Worker `references` and verified `maintenance`
`version`, `deployment`, seed `sha` and `module_sha256`. Set `exclusive_writers`
and `private_routes_frozen` only after verifying and freezing all Worker,
route, DNS and Access writers through readback. The job verifies the Worker
and preview settings and seals the intent before traffic shifts. Custody
evidence must be at most 30 minutes old when sealing. Keep the freeze in
place through recovery readback even if final smoke runs past that window.
The maintenance module digest must also match the reviewed candidate checkout.
For later releases, replace `maintenance` with `previous` containing `version`,
`deployment`, `sha`, and full `tag`. Sealing requires 100% allocation and build smoke.

Failed final smoke invokes the same-job restore and leaves the release red.
For regression during the 30-minute watch or an interruption at 5%, 50%, or
100%, dispatch `recover-worker` on `main` with the promoted `sha` and original
`recovery_run_id` (attempt 1). Recovery verifies the exact rollout stages
from the pinned baseline through the current allocation. Keep the original
custody, key, accepted SHA and writer freeze. The approval and shared mutation
lock apply even with new deployments disabled.

If the gradual promotion action already restored the pinned version, verify
the allocation and provider audit read-only. Protected recovery requires the
interrupted rollout or its own recorded restore at the head of the history.

Recovery verifies the intent and rollout before reservation. The plan expires
after two minutes. Reconcile an expired or ambiguous reservation against audit.
Verify restored build health and identity or the private maintenance behavior.
Recovery reads back the pinned maintenance module. If its SHA-256 differs from
custody `module_sha256`, switch-off stays pending and the error names both digests.

If the recovery job reports **Switch-off pending: pinned rollback intent
unavailable**, read the Actions artifact metadata on the original rollout run
and record whether `production-rollback-intent-<original-rollout-run-id>-1`
is absent from the complete listing or expired. Keep the original recovery
run, accepted SHA, hostname and rollout run and attempt in the private release
record. Keep the custody and key in the protected Environment and leave the
writer freeze in place. Use the pinned Worker's complete deployment history
and provider audit to read back the recorded fallback at 100%, using the
pinned maintenance version for a first release. Keep switch-off pending and
continue the existing denial readbacks. Record those results and the missing
or expired artifact in the private release handoff. Keep reconciliation
read-only while the original sealed intent is unavailable. An incomplete
listing or mismatched producer uses the general protected rollback refusal.

### First private release handoff

Use the [first private music launch instructions and pinned candidate template](first-private-music-launch.md).

Record the exact SHA, checks, reviews, staging build IDs, and admitted health
and listening attempt. Pin the maintenance module SHA-256 and its isolated
`503`, `Cache-Control: no-store` and `X-Robots-Tag: noindex`.

Record the [database baseline](production-database-bootstrap.md#protected-baseline)
attempt, target and manifest digest. On `empty`, keep launch writes quiesced
through snapshot verification and the first schema apply. If writes could have
resumed, repeat the baseline before snapshotting. On `rows-present`, rehearse
the exact undo on a temporary restore from a fresh backup. Resolve any refusal.

To switch off, close admission and restore the pinned maintenance allocation
and API/media denials via protected rollback. Preserve the database and snapshot.
Record the recovery entry point, operator, triggers and 30-minute watch before promotion.

### Post-cutover releases

Once the apex is routed, `production-first-launch` refuses `migrate` and `api`.
Release one green main SHA, with a passed staging push deploy, in order. Each
dispatch is on main at that SHA, after one [release approval](../CONTRIBUTING.md#production-releases), with
temporary production Environment authority that is withdrawn afterwards.

1. **App migrations**, before every API release: take a fresh PlanetScale backup, read it back and
   dispatch `production-feature-arm` phase `app-migrate`. `PRODUCTION_MIGRATOR_URL` and
   `PRODUCTION_DATABASE_ADMISSION` are scoped to that dispatch or to a separate
   `owner-bootstrap`, `owner-bootstrap-restore`, `owner-invite-reissue`,
   `owner-invite-revoke`, `music-fixture-scope` or `music-fixture-admit` dispatch.
   After each run, delete both secrets and revoke the migrator password.
   The admission matches `PRODUCTION_DB_HOST`, `PRODUCTION_DATABASE_OID` and the
   `PRODUCTION_DB_RUNTIME_LOGIN` branch; times are Unix seconds; `backup` is the provider readback
   with `database_branch.id` as `branch_id`, started and completed within the 15 minutes before
   `window.start` and kept a day past `window.end`; the window lasts at most an hour:

   ```json
   {"sha": "<release SHA>", "manifest_sha256": "<sha256 of migrations/manifest.toml>", "baseline": "backup",
    "branch_id": "<branch>", "direct_host": "<host>", "migrator_login": "<role>.<branch>", "database_oid": "<oid>",
    "window": {"start": 1800000000, "end": 1800001800}, "backup": {"id": "<id>", "state": "success",
    "branch_id": "<branch>", "created_at": 1799999880, "completed_at": 1799999910, "expires_at": 1800088200}}
   ```

   Before writing, the step checks that the pinned API Hyperdrive's live origin is this host and
   login, and that the ledger is an owner-written base table beside the launch tables recording
   exactly a checksum-valid manifest prefix through at least `LAUNCH_HEAD`. The shared runner
   applies pending files, each with its ledger row; its process group is killed a minute before
   `window.end`, stopping new work and unsent COMMITs. A COMMIT already sent may land, so a killed
   run leaves its last file unresolved: rerun with a fresh backup and window to reconcile. Release
   the API only after a run passes, which needs every app entry recorded exactly once.
2. **API**: phase `api-disarm`, or `api-arm` once a feature is armed, deploys the
   exact SHA, reads it back, smokes the apex and restores the prior version if
   it cannot confirm. After confirmation, roll back by reverting on main and
   releasing the revert through these same steps.
3. **Web**: set `PRODUCTION_MIGRATED_SHA` to the same SHA and
   `PRODUCTION_PROMOTE_ADMISSION` to `post-cutover` in the production
   Environment, then dispatch `deploy-production` `promote` without a smoke run.
   (`first-launch-smoke` selects the retired first-launch smoke receipt, whose
   enrollment pins the sources before this lane and so refuses.) Admission (`staging_admission.py
   verify-release`) needs green exact-SHA CI and one attempt of the same-SHA push
   deploy run whose Web and API deploy steps, journey and evidence gate passed in
   order. No other staging writer may finish after those deploys start, and
   staging must still serve the SHA, so promote before the next main push.
   The admission gate accepts `staging_restoration_run_id` when a comparison
   failed to restore itself. Use the same-SHA protected `restore` dispatch
   that completed after the comparison, then rerun all jobs on the staging
   push before promotion. The restore witness must pass before the new deploy
   starts.

   The upload refuses unless `/healthz` already serves the SHA. Custody uses
   `maintenance` for the first application promotion and `previous` afterwards;
   `recover-worker` is the rollback.

### Production promotion publishes a CalVer release

After a successful production promotion and its post-promotion smoke, the
deploy job records a promotion receipt (`Record successful production
promotion`, uploaded as the attempt-bound
`production-promotion-<sha>-<run>-<attempt>` artifact) and the `release`
job calls `.github/workflows/release.yml` with the deployed SHA and the
producing run id/attempt. `release.yml` proves the receipt
(`ci/release-request.cjs` + `ci/release-promotion-proof.cjs`: the run must
be a main-branch `workflow_dispatch` of `deploy-production.yml` whose
promotion, smoke and receipt steps all succeeded in order) and then plans
and publishes a calendar version (`vYYYY.MDD.P`, e.g. `v2026.1102.1`)
through the shared `TogetherWeOwn/.github` CalVer releaser (policy
`production-promotion`; notes grouped by `release-please-config.json`
changelog-sections).

The protected `production-feature-arm` workflow uses the same publisher for
`app-migrate`, API and Stream arm or disarm, and MusicBrainz deploy or
disarm. After the ledger verification or exact-build Worker readback passes,
its separate receipt job records the phase, SHA, run and attempt. The
publisher checks both jobs and the receipt before it can create an annotated
tag and GitHub Release. The publisher creates at most one stable tag per SHA,
even if several phases succeed on it. The receipt and publication jobs report
their own failures independently of the production job and its recovery.

A tag records the SHA verified by its producing phase. Use the Web promotion
receipt and live build identity to determine which SHA Web serves. If an
older Web SHA is promoted after a newer feature release has been tagged,
CalVer reports a successful skip and leaves tag history intact.

To retry publication, dispatch `release` from protected `main` with the
original SHA, `feature_phase` when applicable, `promotion_run_id` and
`promotion_run_attempt`. Use `dry_run` to check the plan or `repair` if
the original attempt created its tag without the GitHub Release. Use the
original attempt while its receipt is still retained (30 days).

The production deploy uses the `production` Environment and requires
independent release approval. A push to `main` deploys to the `staging`
Environment only.

- [ ] Exact-head CI: record the promotion SHA and GitHub Actions run/job
  URLs showing `ci-ok`, `gitleaks` and `pr-lint` green on that SHA.
  CI is `.github/workflows/ci.yml`; full suites and CI gates run in Actions,
  never in a local CI mirror. The release task owner and reviewers accept
  these exact-head links as CI evidence, not local full-suite transcripts
  ([verification contract](../CONTRIBUTING.md#evidence-for-review-and-release)).
  `migrations-staging` and `Devin Review` report on pull requests, not on
  `main`: record the PR whose squash commit is the promotion SHA, and that
  they were green on that PR's final head. Answer any advisory CodeRabbit
  findings without waiting for it. Required checks and review/release
  gates are unchanged; this evidence does not authorize production or
  replace the staging, migration and rollback boxes below. A red required
  check is fixed in code or recorded as a flake/quarantine decision with
  a card link, never dismissed.
- [ ] Secret-shape gate: the promotion run's `Require production Worker
  secret shape before upload` step passed on the promotion SHA
  (`ci/check-production-secrets-shape.mjs` allows the Worker name and the
  reviewed observability settings). The `release-checks` CI job also runs
  the checker. Require the deploy-production job's pass on the exact head
  being promoted. [CI workflow](../.github/workflows/ci.yml)
- [ ] Staging deploy evidence: record the successful push-triggered
  `deploy.yml` run for the promotion SHA, and require its `staging-web` job
  conclusion to be `success` (not `skipped`); verify staging health. This
  workflow deploys `apps/web` (`staging-web`) plus the api, mb and ingest
  Worker staging lanes (`staging-api`, `staging-mb`, `staging-ingest` and
  the opt-in `staging-stream`; staging only, mb before ingest). Repair and
  transcode Workers have separate rollout. `/api/health` returns exactly `{ok, version}` — the public
  package version, never a build identifier
  (`apps/web/src/routes/api/health/+server.ts`, pinned by
  `apps/web/tests/smoke.spec.ts`) — so a health response alone never proves
  which SHA is serving. Deployed-build identity lives on the dedicated
  surface `GET /api/build`, which returns exactly `{sha}`: the 40-char
  lowercase hex head baked at build time (`BUILD_SHA`/`GITHUB_SHA` via the
  `__BUILD_SHA__` define in `apps/web/vite.config.ts`), or the explicit
  string `"unknown"` when the build carried no identity
  (`apps/web/src/lib/build.ts`, `apps/web/src/routes/api/build/+server.ts`).
  Claim same-build evidence only when staging `/api/build` returns the
  promotion SHA itself (40-hex match; `"unknown"` is never evidence). The
  staging host is served by Worker routes (web catch-all plus api path
  routes, see the DNS section); the `100::` placeholder record stays —
  it routes the hostname to the edge and is not replaced.
- [ ] Staging E2E, ordinary journey and maintenance bootstrap: `deploy.yml`
  sequences it — its `post-deploy-e2e` job
  calls `e2e-staging.yml` (reusable workflow) only after the same run's
  `staging-web` and `staging-api` jobs succeed (explicit result checks;
  a green `staging-api` job may be an unconfigured skip, passed on as
  `api_deploy_outcome`), so a skipped/failed
  deploy cannot produce a full-journey PASS and no separate dispatch is
  needed or accepted as evidence. `deploy-staging-main` queues later main
  pushes until the entire deploy and verification finish. The
  `e2e-staging-queued` group queues pending runs rather than replacing the
  post-deploy call.
  Scheduled/manual `e2e-staging` runs are synthetic monitoring only (the
  full-journey job is skipped there).
  Record the deploy run and the `post-deploy-e2e` result, and call it
  same-build evidence only when staging `GET /api/build` returns the
  deploy SHA itself (a source SHA alone is not build identity; see the
  box above).
  Pre-configuration skips do not count once staging is configured; the
  workflow fails closed without both Access client credentials.
- [ ] Staging E2E, private music application promotion: the armed `deploy.yml`
  run skips `post-deploy-e2e`. Require passing same-attempt health proof and
  the private music journey and receipt from the exact Web, API and Stream
  deployments. Record the ordinary job as inapplicable to this run. Missing
  private proof still blocks the private launch. Follow the
  [private launch procedure](first-private-music-launch.md#qualify-the-candidate).
  A post-cutover `promote` instead needs an unarmed push run whose ordinary
  journey passed (see [Post-cutover releases](#post-cutover-releases)), so an
  armed run is not evidence for it.
- [ ] Access intact: the `NNTune v2 staging` Access app, its owner-OTP allow
  policy and the QA service-token policy still gate `staging.nntune.com`.
  No bypass, no shared-token rotation, and both `CF_ACCESS_CLIENT_*`
  credentials verified available to the job through authorized injection
  (names only, never values).
- [ ] Data plane guarded: no production migration, no clean-launch-database
  creation, and no resize, split, role change, or credential rotation as part
  of promotion. Staging serves `nntunev2_staging` through its runtime roles;
  the prod binding stays reserved.
- [ ] Rollback pointer recorded: record the last good staging SHA and its
  successful push-triggered `deploy.yml` run, with `staging-web` conclusion
  `success` (not `skipped`), before promoting. To accept rollback evidence,
  also require the rollback rerun's `staging-web` job conclusion to be `success`
  (not `skipped`); overall workflow success and staging health alone are
  insufficient. Follow the [staging deploy lock cutover and rollback
  procedure](#staging-deploy-lock-cutover-and-rollback) before re-running
  any known-good push. To roll back `apps/web`, open that Actions run and
  choose **Re-run all jobs**; do not use `workflow_dispatch` on the old SHA because
  `staging-web` is push-only and will be skipped. Verify the rerun's
  `staging-web` success and staging health. The rerun also redeploys the api,
  mb and ingest Workers through `staging-api`, `staging-mb` and
  `staging-ingest` when those lanes are configured; that is not verified
  Worker rollback, and each Worker needs its own rollback evidence.
  Staging rollback is
  a redeploy, never a data restore; retain the UNDO blocks and consolidation
  receipt for infrastructure-specific rollback.

### Staging deploy lock cutover and rollback

Actions reruns use the workflow and reusable workflow from the original
run. A deploy from before `deploy-staging-main` was added cannot acquire
that lock, even if it is rerun after cutover. Pre-cutover smoke reruns
stay in the old `e2e-staging` group and cannot replace a pending run in
`e2e-staging-queued`.

- **Cutover:** Coordinate a pause on other `main` merges/pushes and staging
  deploy reruns. In Actions, wait for all active and queued `main`
  `deploy.yml` runs to finish, including their post-deploy E2E. Then land
  the lock change and let its deploy and post-deploy E2E finish before
  resuming normal merges and reruns. Do not rerun a pre-lock deploy during
  cutover.
- **Rollback:** Pause new `main` merges/pushes and other staging deploy
  reruns, and let all active and queued `main` deploy runs finish through
  post-deploy E2E. Only then **Re-run all jobs** on the chosen push run.
  Keep the pause in place through the rerun's deploy and post-deploy E2E
  and verify that staging is serving the rollback SHA before resuming.
  Draining first also keeps an already queued push from immediately
  undoing the rollback. If the queue cannot be drained and kept clear, do
  not start a pre-lock rerun.

### Offline staging writer timing

Use this summary for automatic `main` pushes whose source uses the
`deploy-staging-main` workflow lock. Select attempt 1. Its run `created_at`
is the submission time, while a rerun needs a different time origin.
Save the [Actions run attempt][timing-run] as `run.json` and its complete
[attempt jobs listing][timing-jobs] as `jobs.json` from the same snapshot.
Use the attempt-specific jobs endpoint. Its scope is needed when a job
omits `run_attempt`.
If the listing is paginated, combine every page under `jobs` and retain
`total_count`. Compute the summary locally from the saved JSON.

```sh
jq -n --slurpfile run run.json --slurpfile jobs jobs.json '{run: $run[0], jobs: $jobs[0]}' |
  python3 -I ci/incident_report.py --staging-timing
```

- `wait_before_first_job_seconds` is the earliest executing job's
  `started_at` minus the run's `created_at`. It includes time waiting for
  admission and for the first runner. The timestamps alone cannot attribute
  that wait to one cause.
- `observed_writer_seconds` is the latest executing job's `completed_at`
  minus that same first start, once the attempt is complete. The span
  includes idle gaps between jobs and any same-run verification. Overlapping
  jobs count once. The workflow holds the writer through those gaps, so
  this is a lower bound on lock occupancy. Actions provides no lock acquire
  or release timestamp. The summary excludes queued and skipped jobs and
  cancellations without a runner. It uses neither `run_started_at` nor
  `updated_at` as a lock boundary.

The JSON retains the run ID, attempt, source SHA, run status and conclusion,
and job count. A pending attempt with zero jobs has an unknown wait so far
and no observed writer span. A rejected attempt with zero jobs also has two
`null` durations. Attribute a terminal zero-job failure to a full queue only
with the corresponding workflow annotation. Once work starts on an active
attempt, the first wait can be observed while the finished span remains
`null`. Treat this as operational evidence only. Qualification still uses the
[attempt-bound staging admission receipt](../ci/staging-admission.md).

Worked examples with synthetic Actions metadata. All times are UTC.

| Attempt | `status` / `conclusion` | Run `created_at` | Job `started_at` → `completed_at` | Wait before first job | Observed writer span |
| --- | --- | --- | --- | ---: | ---: |
| 10/1 ran | `completed` / `success` | 10:00 | Gate 10:12 → 10:13, journey 10:20 → 10:32 | 720 s | 1,200 s |
| 11/1 still pending | `pending` / `null` | 10:00 | `[]` | `null` | `null` |
| 12/1 rejected before jobs | `completed` / `failure` | 10:00 | `[]` | `null` | `null` |

[timing-run]: https://docs.github.com/en/rest/actions/workflow-runs#get-a-workflow-run-attempt
[timing-jobs]: https://docs.github.com/en/rest/actions/workflow-jobs#list-jobs-for-a-workflow-run-attempt

### Offline staging Worker submission checks

The [submission comparator](../ci/staging_worker_submission.py) runs only in
CI with synthetic inputs. It checks the fixed web, API, MB and ingest jobs in
[`deploy.yml`](../.github/workflows/deploy.yml) and the alerts job in
[`deploy-alerts-staging.yml`](../.github/workflows/deploy-alerts-staging.yml).
It compares the Worker, account, full source SHA, operation and final body
digest with approval pins. Rollback also requires the approved version ID.
The current staging writer is Wrangler. The web rollback procedure above
redeploys a prior source revision and can also redeploy other configured
Workers. The staging workflows have yet to implement a protected restore
of a named Worker version.

Before wiring this comparison into a live writer, resolve competing write
paths and verify the target account and reachable bindings. The writer must
derive the target, operation and rollback version from the request it will
send, enforce single use of approval tied to the protected workflow revision
and run attempt, and check each mutation's method, path, query and exact body
before sending those bytes. For a named-version restore, record prior-version
provenance, verify binding, schema and Durable Object compatibility, and
confirm the serving version, build SHA and health after recovery. An enablement
with no verified prior version needs a separately reviewed recovery plan.
The [MB and ingest activation prerequisites](#operator-runbook-enabling-staging-mb--staging-ingest)
apply to those lanes.

## Future Worker deploy lanes: required rollback evidence

This section defines evidence only. It does not create a lane.

**Current claim boundary.** `.github/workflows/deploy.yml` deploys
`apps/web` (`staging-web` on push; no per-PR preview) plus the api, mb and
ingest Worker staging lanes (`staging-api`, `staging-mb`, `staging-ingest`
on push, staging only, mb before ingest; each skipped until the Operator
wires its staging variables).
`.github/workflows/deploy-alerts-staging.yml` deploys only the
`nntune-alerts-staging` consumer from `workers/observability`. No other
tracked workflow deploys the remaining backend Workers under `workers/`
(`stream`, `repair`, `transcode`), and
`.github/workflows/e2e-staging.yml` exercises the staging web URL, not a
Worker deploy or rollback. Worker source and Wrangler configs existing in
the repo are not deployment. Therefore **no backend-Worker deploy,
rollback, activation, or staging acceptance is currently claimed**, for any
Worker in any environment, until that Worker's lane exists and its gates
pass on the exact head being promoted — for the api Worker that requires a
`staging-api` job conclusion `success`, successful **executed** `Hyperdrive
cache-disabled gate`, `Verify actual staging migration schema (read-only)` and
`Deploy api to staging` steps, and the job output
`deployed=true` (`outcome=deployed`) on the promotion run; for the mb Worker
that requires a `staging-mb` job conclusion `success`, a successful
**executed** `Deploy mb to staging` step, and `deployed=true`
(`outcome=deployed`); for the ingest Worker that requires a `staging-ingest`
job conclusion `success`, successful **executed** `Hyperdrive cache-disabled
gate` and `Deploy ingest to staging` steps, and `deployed=true`
(`outcome=deployed`). Each lane's `source_sha` output must match the
promotion SHA and the deploy's `BUILD_SHA` argument (the Workers' deployed
`build_sha` log field carries it; a missing or invalid value renders as
`"unknown"`, never evidence).
A missing-config job can conclude `success` while reporting
`deployed=false`, `outcome=unconfigured`, and an empty `source_sha`; it is
not deploy evidence. The names-only deployment summary also reports failed
or cancelled paths without attributing a deployed source SHA. This marker
alone proves neither health, rollback nor full staging acceptance.
The web checklist above is unchanged by this section and remains in
force alongside the per-Worker evidence table below. The web frontend's
production lane (`.github/workflows/deploy-production.yml`, disabled by
default until the launch hostname decision:
`.github/workflows/deploy-production.yml:6-9`) already exists and is not a
future lane; its secret-shape gate is recorded in the staging checklist
above, not in this evidence table.

**Evidence a future Worker staging lane must retain**, per Worker and per
environment, linked from that promotion's deploy record before rollback can
be called accepted:

| # | Retain | Acceptance bar |
|---|---|---|
| 1 | Deployed Worker and version | Worker (script) name and the version reported by the deploy tooling for the version now serving, plus the environment deployed to. |
| 2 | Source revision | The exact commit SHA that version was built from. Where the Worker exposes a deployed-build identity, record it and require it to match this SHA; without one, do not claim same-build evidence (the web checklist above verifies this via `GET /api/build`; a Worker with no such surface cannot claim it). |
| 3 | Deploy run | URL of the workflow run (or equivalent executed deploy record) that produced item 1, with the Worker deploy job's conclusion `success`. A `skipped` job, a skipped gate, or overall workflow success without that job succeeding is not deploy evidence. For the API Worker, retain successful executed `Hyperdrive cache-disabled gate`, `Verify actual staging migration schema (read-only)` and `Deploy api to staging` step outcomes plus `staging-api` outputs `deployed=true`, `outcome=deployed`, and `source_sha` matching item 2. For the MB Worker, retain the successful executed `Deploy mb to staging` step outcome plus `staging-mb` outputs `deployed=true`, `outcome=deployed`, and `source_sha` matching item 2. For the ingest Worker, retain successful executed `Hyperdrive cache-disabled gate` and `Deploy ingest to staging` step outcomes plus `staging-ingest` outputs `deployed=true`, `outcome=deployed`, and `source_sha` matching item 2. A config-skipped `success` does not qualify. Record gate results by name and outcome only. |
| 4 | Prior known-good version | Recorded **before** the new deploy: the previously serving Worker's name, version and source SHA, its own successful deploy run (item 3 bar), and its last passing health result. A first deploy has no prior known-good version, so rollback acceptance cannot be claimed for it; removing or disabling a first deployment is a separate gated action, not defined here. |
| 5 | Rollback action and run | Which mechanism was used (redeploy of the prior known-good source revision, or activation of the prior version, whichever the lane implements), the target it restored (item 4's version and SHA), and the URL of the rollback run with the rollback/deploy job's conclusion `success` (not `skipped`). |
| 6 | Post-rollback health result | The lane's health/readiness check for that Worker, run after item 5, with its result and run URL recorded. Where a deployed-build identity exists, it must match the rollback target; a green rollback run or a bare `ok` response without that identity does not by itself prove the prior version is serving. |

A Worker rollback restores Worker code only. If the deploy being rolled
back also changed bindings, Durable Object migrations, queue consumers or
routing, database migrations, or stored data, the evidence is incomplete
until it also states, for each such change, that the restored version is
compatible with it or records that change's own rollback. Rollback is never
a data restore.

Evidence records contain names, version identifiers, commit SHAs, and run
or health-check URLs only. Do not record account IDs, tokens, credentials,
database URLs, environment values, or personal login identities in them.

## Operator runbook: enabling staging-mb / staging-ingest

**Rank 157 Phase A.** The 2026-11-28 handoff reports the old mirror absent.
The Operator provisions PostgreSQL `nntunev2-mb` in `togetherweown` /
`us-east` on PS-5 single-node with only `main`, no dev branches or extra
replicas, a 50 GiB auto-grow cap and at most $10/month all-in. Apply the
ordered mirror migrations and use separate least-privilege loader, observer
and Hyperdrive roles. Keep `DUMP_SEQ` unset and the Live Data Feed retired.
Verify the official CC0 archive digest and run `etl.sh` with the archive
timestamp and `MB_ETL_IMPORT_ONLY=1`. Use guarded Boat offload or keep
`/home` strictly above 60 GB free throughout. Delete temporary tarballs
immediately. For COPY, match the direct endpoint and SQL database to the
receipt over `verify-full`; retain archive and TSV digests, native validator
source, SHA-256, architecture and ABI, plus security and release acceptance.
Require ten-table readiness and one to five lookup/search probes.

Keep `HYPERDRIVE_ID_MB` unset through Rank 155 Step 5 and
[C3 disposal](staging-trial-disposal.md). Verify the Phase A pin and the
cache-disabled staging mirror before wiring it. Dispatch protected `deploy.yml`
with `mb_staging_mode=arm` and `mb_staging_ref=<full reviewed main SHA>`.
Record cached and uncached p95 and the cache-hit ratio. Unset the variable,
dispatch `disarm` on the same SHA, then verify both Workers lack catalogue
bindings and MB refuses warmed requests. Keep the legacy queue off.

**Legacy ingest queue activation.** The sequence below follows its separate intake gate.
[Rank 158 has its own protected encrypted HTTP procedure](../progress/nntunev2-rank-158/window-3.md). After the initial load, the Operator can
use the [read-only mirror readiness check](../containers/mb-import/README.md#initial-mirror-readiness)
to attach cursor, row-count and release lookup evidence to the existing import
handoff. Keep that evidence with the approved source and target, elapsed time
and validator provenance described in the [replacement inventory](#planetscale-postgres).
A reviewed, coordinated replacement-ID
change must align `workers/mb/wrangler.toml`, API MB metadata in
`workers/api/wrangler.toml.example`, `.github/scripts/binding_manifest.toml`,
relevant binding/deploy contracts and the Hyperdrive inventory **before any
variable wiring**. Both API and MB deploy assertions pin the manifest ID;
a new variable alone fails parity, while the retired ID targets no config.
Do not invent an ID, restore the retired one or provision a resource from this
runbook. All existing intake, security and release gates still apply.

Operator-owned actions only. No secrets in the repo or the workflow: Worker
secrets are operator-set in Cloudflare, and the lanes below only ever read
secret *names* (the `CLOUDFLARE_*` credentials stay in repo secrets). The
`staging-mb` and `staging-ingest` lanes exist in
`.github/workflows/deploy.yml` but must stay operator-disabled — no push
deploys either Worker — until every step below clears, in order:

1. **TWO-1660 gate (ingest only).** Do not enable `staging-ingest` until
   TWO-1660 closes search intake. The lane reads the public repo variable
   `INGEST_STAGING_ENABLED`, disabled by default — unset, or any value but
   `true`, skips every downstream step with a notice, so the live consumer
   can never deploy before the Operator acts. Leave it unset until intake
   closes, then set it to `true`. The `[[queues.consumers]]` stanza in
   `workers/ingest/wrangler.toml` is live, so the consumer goes live the
   moment the lane first deploys; a search job admitted before the search
   boundary is wired would burn its retry budget against the unwired
   boundary and quarantine. Once the replacement prerequisites above clear,
   `staging-mb` may deploy first — ingest needs it (`needs: [gate, staging-mb]`,
   since `MB_API` targets `nntune-mb-staging`).
2. **After replacement alignment and activation acceptance only, wire the
   staging variables, mb first.** Set the public repo variables (names only,
   never values) `HYPERDRIVE_ID_MB` then `HYPERDRIVE_ID_STAGING`, matching
   the newly verified active inventory. The deleted MB ID is historical,
   never a value to wire; until the coordinated change lands, stop here. Each lane pins its variable against
   `.github/scripts/binding_manifest.toml` before generating its staging
   config and fails the job on mismatch, so a mistyped variable blocks the
   deploy instead of deploying the wrong binding. Set
   `INGEST_STAGING_ENABLED` to `true` only after step 1 clears — wiring the
   two Hyperdrive variables alone never enables `staging-ingest` (the api
   lane already needs `HYPERDRIVE_ID_STAGING` wired).
3. **Confirm Worker secrets are operator-set in Cloudflare (names only,
   never values).** The lanes deploy with `--var BUILD_SHA` (public) only.
   `wrangler secret put` each of the following before enabling the lanes:
   - ingest staging (`nntune-ingest-staging`): `INGEST_CALLER_SECRET`
     (required; every route fails closed without it — code
     `workers/ingest/src/caller_auth.rs`, `workers/ingest/src/lib.rs`).
   - ingest production shape (`nntune-ingest`, parity only, not deployed by
     this card): same `INGEST_CALLER_SECRET`, operator-set when production
     activates.
   - api worker (staging and prod, `workers/api`): the same value
     `INGEST_CALLER_SECRET` (grant minting fails closed without it — code
     `workers/api/src/ingest_grant.rs`); it must match the ingest value.
   - mb staging (`nntune-mb-staging`) and production shape: no Worker
     secrets required (only public vars `BUILD_SHA`, `ENVIRONMENT`).
   Public vars are not secrets: `BUILD_SHA` (lane-supplied `--var`) and
   ingest `AUDIO_BUCKET_NAME` (`[vars]`). Record secret *presence* by name
   only, never values.
4. **Read-only live-inventory verification (no writes).** Before enabling
   the lanes, confirm the live staging inventory still matches
   `.github/scripts/binding_manifest.toml` and the tables above: queues
   `nntunev2-ingest-staging` and `nntunev2-ingest-dlq-staging`, R2 buckets
   `nntunev2-ingest-scratch-staging` / `nntunev2-audio-staging` /
   `nntunev2-art-staging`, Hyperdrive ids behind `HYPERDRIVE_ID_MB` and
   `HYPERDRIVE_ID_STAGING`, and KV namespace ids
   `1d4f21508a214ebfa8ff7b594989d6f6`. Read-only GETs/listings only; if any
   live id differs, stop and reconcile the manifest/inventory first — do not
   enable the lanes.
5. **Deploy and verify.** Push to `main` and require, on that run, the
   `staging-mb` job then the `staging-ingest` job to conclude `success`
   with outputs `deployed=true`, `outcome=deployed`, and `source_sha`
   equal to the push SHA (which must also equal the deploy's `BUILD_SHA`
   argument and the Workers' `build_sha` log field — `"unknown"` is never
   evidence). An ingest run reporting `outcome=disabled` (enable gate unset)
   or `outcome=mb-not-deployed` (mb skipped unconfigured) is a skip, not a
   deploy — do not treat it as evidence; wire the missing piece and push
   again. Then verify, read-only: the Cloudflare dashboard lists
   deployments for `nntune-mb-staging` and `nntune-ingest-staging`; the
   queue consumer is attached to `nntunev2-ingest-staging`; no
   `*.workers.dev` URL serves either Worker (`workers_dev = false`, no
   routes); mb answers over the `MB_API` service binding (ingest staging
   `MB_API` targets `nntune-mb-staging`, never public HTTP). Confirm the
   `nntune-alerts-staging` tail consumer receives both Workers' structured
   records; the deployment summary alone proves neither health nor staging
   acceptance.
6. **Configure the one staging read account in the pool registry.** Write
   against the merged pool-registry admin surface if it has landed;
   otherwise mark this step explicitly blocked on TWO-1643 and do not
   proceed with a manual workaround. Credentials are operator-entered only,
   never in repo, logs, or cards.
7. **Re-add the omitted bindings later.** Once `nntune-stream-staging`,
   `nntune-repair-staging` and `nntune-transcode-staging` deploy, re-add
   `NNTP_POOL`, `REPAIR_CONTAINER` and `TRANSCODE_CONTAINER` to the ingest
   staging section with the per-environment targets, remove the
   corresponding `absent_in` entries from
   `.github/scripts/binding_manifest.toml`, and re-run binding-parity
   before the next staging deploy.
8. **Rollback is a redeploy, never a data restore.** To roll back a Worker,
   follow the [staging deploy lock cutover and rollback
   procedure](#staging-deploy-lock-cutover-and-rollback), then re-run the
   known-good push's `deploy.yml` run (**Re-run all jobs**; never
   `workflow_dispatch` on an old SHA — the lanes are push-only and would
   skip). Retain the per-Worker evidence in the table above. A
   rerun redeploys every configured lane; that is not verified per-Worker
   rollback unless each Worker's own outcome evidence is recorded.
