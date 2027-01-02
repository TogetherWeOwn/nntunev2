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
| `nntunev2-audio-staging` | none reported — no object-expiry or multipart-abort rule recorded for this bucket in `docs/ops.md` or `docs/cache-policy.md`; `workers/stream/wrangler.toml:21-23` declares only the staging `AUDIO_CACHE` binding |
| `nntunev2-audio-prod` | none reported — same evidence as staging; `workers/stream/wrangler.toml:9-11,33-35` declare only the prod `AUDIO_CACHE` bindings |

No `lifecycle` field appears in the checked-in Worker/app Wrangler manifests
(`workers/stream/wrangler.toml`, `workers/mb/wrangler.toml`,
`workers/repair/wrangler.toml`, `workers/transcode/wrangler.toml`,
`workers/ingest/wrangler.toml`,
`workers/api/wrangler.toml.example`, `apps/web/wrangler.toml`) — lifecycle is
Cloudflare-side, not a Wrangler field, per the audio bucket sources in
`docs/cache-policy.md` — and the only `lifecycle` string in those manifests is
the scratch-prefix cleanup comment at
`workers/ingest/wrangler.toml:47-49`. "None reported" records the
verified absence of any reported rule for these two audio buckets
(`workers/stream/wrangler.toml:21-23,33-35`); it does not assert the live
Cloudflare-side state, which remains unverified for the audio buckets.
Physical-bucket and binding alignment stays with the owning lanes per the
reconciliation table in `docs/ops.md` (R2 section above); this subsection
records lifecycle status only and changes no bucket, binding, TTL, or header
behavior.

Timed `track/<id>` pointer freshness is application behavior, distinct from R2
lifecycle per the TTL section of `docs/cache-policy.md`: entries serve fresh
for `CACHE_FRESH_TTL_SECS = 300` (`workers/stream/src/cache.rs:6`), then
stale for `CACHE_SWR_WINDOW_SECS = 3_600` (`workers/stream/src/cache.rs:8`)
while owing background revalidation, then hard-miss past 3,900 s of age
(`get_track_at` returns `None` past fresh + SWR at
`workers/stream/src/cache.rs:205-209`, within
`workers/stream/src/cache.rs:186-212`; `workers/stream/src/play.rs:325`
falls through to the miss path and re-fetches upstream;
`workers/stream/README.md:157-168` documents HIT, STALE, and MISS). Untimed
`put_track` entries never go stale (`workers/stream/src/cache.rs:105-121`
writes `stored_at_secs: None`, served fresh at
`workers/stream/src/cache.rs:204`).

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
  retired `staging-api` lane); the most specific route wins. The
  Access app below gates the hostname, so both Workers sit behind it.
- `v2-staging.nntune.com` → `AAAA 100::`, proxied, TTL auto.
  Record ID `97670fbad3e38106c28f71d1df89175e`.
  Superseded staging hostname: delete this record once staging is
  verified serving on `staging.nntune.com` behind Access.
- v1 retired 2026-10-21: the old v1 `staging.nntune.com` records
  (`A 135.148.42.223`, `AAAA`) were deleted and v2 replaces v1 on this
  hostname now. The v1 service is not in use; there is nothing to
  preserve.
- After the public edge cutover, the apex serves the homepage and sign-in. `www` permanently redirects to the apex. Confirm owner enrollment and `401 invalid_invite` before dispatching `open_public_edge=true`. The apex policy disables Access enforcement and preserves the original policies. Then set the repo variable `PRODUCTION_PUBLIC_EDGE_OPEN=true` to start the scheduled public smoke. Use `recover-public-edge` with the accepted SHA, after clearing that variable, to restore Access and remove the cutover's `www` records before withdrawing the first-launch apex.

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

### Migrations

Migrations apply automatically, in production, as part of
[Production deploys](#production-deploys). There is no separate staging
apply, no board-approval dispatch and no pre-merge apply step: the
production deploy job runs `.github/scripts/production_migrate.py` against
`nntunev2_production`, with `PRODUCTION_MIGRATOR_URL` (the `production`
environment secret) read only inside that job and never reaching an agent.

The cluster is [shared with previews](#database-sessions). While it has no free
session, the runtime login check and the migrator's reads before applying retry
for about five minutes and log each attempt. No other failure is retried, and
nothing is retried once a migration has started.

When `REQUEST_FULFILMENT_PRODUCTION_ENABLED` is `true`, the same job ends by applying
`scripts/request_fulfilment_grants.sql` through
`.github/scripts/request_fulfilment_database.py`. It only adds grants: removing one
from the script does not revoke it in production. The rights for
[new imports](track-requests.md#pausing-new-imports) are the exception: each run
withdraws them unless `REQUEST_FULFILMENT_PRODUCTION_IMPORTS` is `true`. It runs
after the Workers ship, so a refusal (writer role, database or object ownership not
matching) fails the deploy run without holding back the code.

`production_migrate.py` applies through `.github/scripts/apply_migration.py`,
which verifies the file bytes against `migrations/manifest.toml` and writes a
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
proof — and `production_migrate.py`'s read-only schema gate
(`.github/scripts/staging_api_schema_gate.py`, now read against production)
fails closed while any other role holds a write grant on it, or on a
missing, unlisted, sha-mismatched or double-applied migration. That
comparison, not PR text, is the source of truth for what production has.

A production deploy ships everything on `main` at once, so a migration
must work for the release still serving while it runs and for a revert
afterward. The `migration-rollback-safe` Check job enforces this before
merge ([Production deploys](#production-deploys)): add a column or table
first, drop or rename it only in a later release. That job compares a
change with the `main` before it. A deploy can ship several merges, so it runs
the same check again right before anything migrates. There it asks Cloudflare
which commits serve and checks changed app migrations against each one.
The [local replay](../.github/scripts/app_live_check.py) rebuilds the applied
app schema from the verified ledger, then runs the pending app migrations in
the same disposable PostgreSQL database. The replay role owns the public
schema and can create schemas in that database. Mirror migrations have a
separate check before the mirror release.

Deploy the release that stopped using a column or table before you merge its drop.
Otherwise the next deploy finds the old code still serving and refuses the drop. After a
rollback, put the newer version live again and start a new run. In any other case the
drop has to come out of its migration. `migrations-gate` refuses every edit of a
migration on `main`, so this needs a reviewed change to the gate for that one file. That
review runs the new code's inserts on the schema that keeps the column or table.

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
renumbers a file production already has, the rename must be
**byte-identical** — change the filename only, not even the header
comment — and its manifest entry records the original name with the
entry's own sha as
`renamed_from = [{ file = "<old>", sha256 = "<same sha>" }]`; the gate
then recognises the old row as that entry's apply. The migrations gate
and production apply reject an alias whose sha differs from the entry's.
The `migrations-gate` PR check additionally proves each new alias's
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
paths, digest and target. A PR that renumbers several files needs one record
per file and rename, and each file is checked against its own records.
Both passes require exact Git lineage and an unchanged accepted prefix;
neither accepts a new applied alias for the recorded identity, even in a
different PR. Trigger a fresh PR event after the checker lands; rerunning a prior event tests its original integration commit. If the slot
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
priors. A good current row cannot hide conflicting history. Production still
requires exactly one current or genuine byte-identical alias row per app
entry; differing historical rows, current-plus-history, duplicate aliases,
unknown rows and missing entries fail exactly as before.

If production has no historical conflicting row, use the normal authorized
apply/proof route for the exact current bytes. If any conflicting row
exists, stop that apply and obtain a separately reviewed forward-repair
or environment decision. Never reset a database, rewrite/delete ledger
rows, bless changed bytes with `--record-only`, or generate fake backfill
rows to make a gate green. Source metadata is not a migration-apply proof or a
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
app and mirror reads; the replacement is not activated and these
historical backfill files do not prove its migration state. Production
applies use the same `apply_migration.py` path described in
[Migrations](#migrations) above.

### Admin bootstrap (owner promotion)

Migration 0028 adds `users.role` (`member` default). The admin API can
change roles only for an existing admin, and an admin can never change
their own role through it. The protected owner invitation can create the
first admin during signup.

Production keeps `PRODUCTION_INVITES_REQUIRED=true` and issues the owner's
email-bound invitation. The owner redeems it and enrolls a passkey.
`production_migrate.py`'s database-admission-gated `migrate` path
(`ensure_owner_invitation`) issues that invitation; the routine `apply`
path the production deploy runs does not. If the owner is
still a member after signup, this phase needs its own dispatch; now that
`production-feature-arm.yml` is retired (one workflow deploys production,
[Production deploys](#production-deploys)), that dispatch has
not been reconciled with the new single deploy job — resolve this with
the deploy's owner before relying on the phases below. The phase refuses a ledger with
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

To promote an existing non-production account (for example on a preview site), run the reviewed operator step in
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
this operator step.) The owner then signs in normally. After any applicable
protected production bootstrap or restore, routine role changes go through
`PUT /v1/admin/users/{id}/role`, which writes its own audit row.

The Playwright signup journey's fixture step
(`.github/scripts/staging_signup_invites.py`) creates
`staging-signup-issuer` once ever, with an audit row, and issues the
journey invites from it; its current environment is whatever the journey
runs against (a preview site, not a persistent staging deploy). This
fixture admin has no passkey, and its email field is not an address, so
no sign-in request can name it. Because it counts as an admin, the
journey can't use the bound owner invite. Promote a journey owner with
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
before removing Cloudflare Access. See [Production deploys](#production-deploys).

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
holds both numbers; no deploy step re-checks them. Change only a cap in place
(`wrangler hyperdrive update <id> --origin-connection-limit 5`), which keeps
the ID serving and rollback versions bind.

The API's own pool (`PRODUCTION_API_HYPERDRIVE_ID`, login `nntune_launch_runtime`,
`CONNECTION LIMIT 10`) kept the default 60 until 2026-12-08, when it filled the
login: API connects failed and the deploy's `verify-runtime` login was refused.
Every production deploy now holds it at 7 before migrating
(`.github/scripts/production_app_pool.py`).

The protected mirror reader plan uses separate uncached pools and read logins on the same origin. Both readers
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
traffic. Keep query caching disabled on the MB Hyperdrive config too. The
API detects compact mirror cutover and rollback with a plain `SELECT` on
the layout marker. Cached results can make some connections use the
previous layout for up to about 75 seconds.
`checkMusicBrainzHyperdrive` in `ci/production-feature-arm.mjs` enforces
disabled caching on the production mirror config. Deploy checklist (with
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

### Placement coordinator binding

`MB_PLACEMENT_DB` is the API's only write path to the MusicBrainz mirror. The API
counts each publication in and out of the
[placement gate](../containers/mb-import/README.md#publication-during-catalogue-changes)
there and rereads the release before it publishes. The binding must reach the
mirror's writable primary, not the `MB_DB` reader, a standby or the app database.

It is off by default: with `PRODUCTION_MB_PLACEMENT_HYPERDRIVE_ID` unset, the
deploy renders no such binding and the API publishes nothing from the source. A
binding to a standby, or to a database without the gate, refuses the same way. No
gate is in service in production, so leave it unset until one is. Then:

1. Have the Operator create a login on that primary through the provider's role
   path, with `CONNECTION LIMIT 6`, no other attribute, no role and nothing owned.
2. As the owner of the gate and catalogue tables, run
   [`placement_coordinator_grants.sql`](../containers/mb-import/placement_coordinator_grants.sql)
   on the direct route, with the `mirror` pins the writer already uses. It refuses
   any other server or start, an unsafe login and any right beyond its list, and
   then changes nothing. If it names `mb_cc0_refresh_state`, the login can read the
   mirror's checkpoint, usually through a grant to `PUBLIC`. The API would then ask
   for confirmed titles the login cannot read, and nothing would publish. Grant that
   read to the roles that need it instead, as replay's `apply` does, and run the
   file again. The same grant made later stops publication too, and running the file
   again names it.
3. Create a Hyperdrive config for that login with `--caching-disabled` and
   `--origin-connection-limit 5`.
   `workers/api/check_hyperdrive_cache.sh --config-id <id>` must pass, because a
   cached read can show a gate that has since closed as open.
4. Prove that the config leads to the intended primary. An open gate does not: a
   copy or a restored backup of the mirror has the same gate, open, and the same
   login. Read the config back with `wrangler hyperdrive get <id>`. Its host, port
   and database must be those of the `mirror` pins, and its user the whole new
   login, because one host can lead to several servers. Then run this as that login
   on exactly that route. It only reads the server's identity:

   ```sql
   SELECT pg_is_in_recovery() AS standby, current_setting('cluster_name') AS incarnation,
          (extract(epoch FROM pg_postmaster_start_time()) * 1000000)::bigint AS started_us,
          (SELECT oid FROM pg_database WHERE datname = current_database()) AS database_oid;
   ```

   `standby` must be false and every other value must equal its pin. If one does
   not, leave the variable unset, and never take a new pin from the server you are
   checking. Neither the deploy nor the API makes this check, so repeat it after the
   mirror restarts or is restored.
5. Set the variable in the `production` Environment and dispatch a deploy. The
   deploy refuses an ID that another binding uses, and ignores the variable while
   request fulfilment is off.

To roll back, unset the variable, dispatch a deploy and run
[`placement_coordinator_revert.sql`](../containers/mb-import/placement_coordinator_revert.sql),
then delete the config and the login. The revert refuses while a publication claim
or a reference hold is open. The bound API settles its own, so set the variable
again, let a tick finish and repeat. Requests that were waiting stay open.

### Source start record binding

`SOURCE_RECORD` holds every request that opens, uses or closes a start at the
music source. It is how the API still knows which slots are taken after a lost
reply or a restore of the app database. So it needs a database of its own that no
restore of the app's data touches. Keep its backup apart too.

It is off by default: with `PRODUCTION_SOURCE_RECORD_HYPERDRIVE_ID` unset, the
deploy renders no such binding and fulfilment starts nothing at the source.

The source must also offer `/v1/starts` and refuse this key a job without a start.
The API reads these fields of it, and a missing field never counts as 0:

| Where | Field | What the API does |
| --- | --- | --- |
| `GET /v1/keys/self` | `label` | Saves it with every request. Only a key of the same label can close a start |
| `GET /v1/keys/self` | `max_jobs_in_flight` | Starts nothing unless it equals `MUSIC_SOURCE_MAX_CONCURRENT_JOBS` (`source_cap_differs`) |
| `GET /v1/keys/self` | `jobs_without_start` | Starts nothing unless it is there (`source_record_incomplete`) and 0 (`source_jobs_unsettled`). The source may send it only while it refuses jobs without a start |
| `GET /v1/jobs/{id}` | `failure_reason` | With `status` `cancelled`, `ledger_restored` means that a restore of the source ended the job. The API closes its start and fetches again if someone still waits |

For an existing record, rerun [`source_record.sql`](../workers/api/source_record.sql)
as the database owner before deploying the API. It adds `kept` without updating
old lines. Skip the setup steps below.

To set it up:

1. As the database's owner, run
   [`source_record.sql`](../workers/api/source_record.sql).
2. Insert the first line. It says that jobs from before this record are unknown,
   so the API relies on the source's own count of them:

   ```sql
   INSERT INTO source_requests VALUES (1, jsonb_build_object(
     'at', extract(epoch FROM now())::bigint, 'begins', 'before the first start'));
   ```
3. Create a login that may only `SELECT` and `INSERT` on `source_requests`.
4. Create a Hyperdrive config for that login with `--caching-disabled`, and check
   it with `workers/api/check_hyperdrive_cache.sh --config-id <id>`. A cached read
   can miss a start that is still open.
5. Set the variable in the `production` Environment and dispatch a deploy.

While the variable is set, the cron also runs with fulfilment off, because only a
run closes starts. Never edit or delete a line: a gap stops every new start.

At least every 128 lines, the API also saves in `kept` what still matters of the
older lines, and from then on reads only the lines after that. `kept` replaces no
line. The API reads the whole record again when it needs an older line, such as
after a restore of the source. It counts the lines before each new start, so an old
line that is gone still stops it.

Keep this first database for good. A second one never works: the app still names
starts of the first one, so the next run marks the new record as incomplete, and
nothing takes that back.

When the source's own storage is restored, add that to the record. A restore can
undo a `closed`, and without this line the API would count that slot as free. Turn
fulfilment off before the restore and run this before you turn it on again. Put in
the point in time that the source went back to:

```sql
BEGIN;
SELECT pg_advisory_xact_lock(hashtext('source_requests'));
INSERT INTO source_requests
SELECT max(seq) + 1, jsonb_build_object(
  'at', extract(epoch FROM now())::bigint,
  'restore', extract(epoch FROM timestamptz '2026-12-22T12:00:00Z')::bigint,
  'cutoff', extract(epoch FROM timestamptz '2026-12-22T12:00:00Z')::bigint - 3600)
FROM source_requests;
COMMIT;
```

The line then reads
`{"at": 1797944400, "restore": 1797940800, "cutoff": 1797937200}`. All three are
whole seconds since 1970. Never write them as text such as `2026-12-22T12:00:00Z`,
also when a guide of the source shows that: the API could no longer read the record,
and the table lets nobody take a line out. `cutoff` is one hour before the restore point,
because the two clocks can differ. Answers from then on no longer count, so the API
closes those starts again. It opens no new one until 20 minutes after `at`.

To roll back, [switch fulfilment off](track-requests.md#going-back-to-an-older-build)
and keep the variable until no start is open. Then unset it and dispatch a deploy.
An older build does not know the record, so never run one with fulfilment on while
a start is open.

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

In production, `deploy-production.yml` deploys the MusicBrainz Worker only
`if: vars.PRODUCTION_MB_HYPERDRIVE_ID != ''`; with it unset, the step is
skipped rather than binding an unavailable MB service. This is not
permission to treat transient matching failures as successful ingest. The
unrelated web/API journey remains independent of MB. A green skipped step
is never deployment or runtime-health evidence.

The following is a dated, pre-restructuring observation from the retired
staging lane, kept for its MB Worker/binding detail, not a claim about the
current `deploy-production.yml` behavior above. The 2026-11-06 staging-only runtime receipt reports the MB Worker still deployed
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
| Hostname | `staging.nntune.com` (+ Access; web catch-all + api `/v1/*`, `/healthz`, `/api/library` and `/api/test-codes` routes) | `nntune.com` serves the public home after the public edge cutover. `www.nntune.com` has no Worker route: a zone redirect rule sends every request to the apex with a permanent 301, keeping path and query. |
| App Hyperdrive variable | `HYPERDRIVE_ID_STAGING` | `HYPERDRIVE_ID_PROD` |
| App PlanetScale branch / PostgreSQL database | `nntunev2` / `main` / `nntunev2_staging` | same `main` cluster / currently `postgres`; clean launch DB deferred |
| MB Hyperdrive variable | `HYPERDRIVE_ID_MB` unset; MB unavailable | MB lane not enabled; shared mirror is intended topology only |
| Migration secret | `PLANETSCALE_MIGRATOR_URL_STAGING` | `PRODUCTION_MIGRATOR_URL`; the production deploy applies pending migrations ([Migrations](#migrations)) |

## Binding parity check

The `migrations-gate` CI job (binding-parity steps) discovers Wrangler TOML, JSON and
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
| `mb` / `ingest` (shared reserved namespace) | `MB_CACHE` / `INGEST_STATE` / `INGEST_PAYLOADS` | KV | reserved `nntunev2-config-staging` | reserved `nntunev2-config-prod` | staging `1d4f21508a214ebfa8ff7b594989d6f6`; prod `9664ceed71464521bb6baae2d9374006`; all three bindings share the single reserved namespace per env (dedicated namespaces not provisioned). Keys disjoint by prefix: `ingest:checkpoint:`/`ingest:verify:` (`workers/ingest/src/checkpoint.rs`), `nzb:sha256:` (`workers/ingest/src/dispatch.rs:11`), `mb:lookup:`/`mb:release-recordings:` (`workers/mb/src/lib.rs`). Sharing couples quota/blast radius; accepted for staging; split later without code change |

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
| `NNTP_POOL` (class declaration) | Durable Object | `stream` | class `NntpPool` | class `NntpPool` | `workers/stream/wrangler.toml:16-18` (top-level), `:18-20` (staging), `:30-32` (production); migration tag `v1` `:1-3`; code `workers/stream/src/runtime.rs:9`, `workers/stream/src/routes.rs:3` |
| `NNTP_POOL` (cross-script use) | Durable Object | `ingest` → `stream` | script `nntune-stream-staging` | script `nntune-stream` | staging omits it (`workers/ingest/wrangler.toml:97-103`: target `nntune-stream-staging` does not exist); prod `workers/ingest/wrangler.toml:148-151` (per-env resolution follows the stream worker names in `workers/stream/wrangler.toml:17,29`) |
| `METER` | Analytics Engine | `stream` | dataset `nntune_meter` | dataset `nntune_meter` | `workers/stream/wrangler.toml:13-14` (top-level), `:24-26` (staging), `:36-38` (production); code `workers/stream/src/meter.rs:5` |
| `INGEST_METER` | Analytics Engine | `ingest` | dataset `nntune_ingest_meter` | dataset `nntune_ingest_meter` | `workers/ingest/wrangler.toml:66-68` (top-level), `:113-115` (staging), `:161-163` (production); code `workers/ingest/src/metering.rs:7` |
| `REPAIR_CONTAINER` | service | `ingest` → `repair` | service `nntune-repair-staging` | service `nntune-repair` | staging omits it (`workers/ingest/wrangler.toml:97-103`: target does not exist); top-level `:70-72`, production `:165-167`; target names `workers/repair/wrangler.toml:1` (prod default), `:31` (staging), `:46` (prod); code `workers/ingest/src/repair.rs:13` |
| `TRANSCODE_CONTAINER` | service | `ingest` → `transcode` | service `nntune-transcode-staging` | service `nntune-transcode` | staging omits it (`workers/ingest/wrangler.toml:97-103`: target does not exist); top-level `:58-63`, production `:169-171`; target names `workers/transcode/wrangler.toml:1` (prod default), `:31` (staging), `:46` (prod); code `workers/ingest/src/transcode.rs:17` |
| `MB_API` | service | `ingest` → `mb` | service `nntune-mb-staging` | service `nntune-mb-production` | `workers/ingest/wrangler.toml:65-68` (top-level), `:130-132` (staging), `:173-175` (production); per-env names committed in `workers/mb/wrangler.toml:5` (top-level), `:25` (staging), `:41` (production); code `workers/ingest/src/matching.rs:7` |
| `REPAIR_JOBS` | Durable Object | `repair` | class `RepairContainer` | class `RepairContainer` | `workers/repair/wrangler.toml:18` (top-level), `:42-44` (staging), `:57-59` (production); migration tag `v1` `:19-20`; Container class/image/sizing `:9-16`, `:33-41`, `:48-56`; code `workers/repair/src/runtime.rs:19` |
| `TRANSCODE_JOBS` | Durable Object | `transcode` | class `TranscodeContainer` | class `TranscodeContainer` | `workers/transcode/wrangler.toml:23-25` (top-level), `:43-44` (staging), `:58-60` (production); migration tag `v1` `:19-20`; Container class/image/sizing `:9-17`, `:33-42`, `:48-57`; code `workers/transcode/src/runtime.rs:20` |

Notes, all referencing (not changing) owning-lane state:

- The real ingest config carries per-environment values for its
  cross-script and service targets: staging binds only `MB_API` to
  `nntune-mb-staging` (`workers/ingest/wrangler.toml:130-132`) and omits
  `NNTP_POOL`, `REPAIR_CONTAINER` and `TRANSCODE_CONTAINER` (`:97-103`),
  while the top-level and production sections restate the full prod shape
  (`:40-45`, `:58-68`, `:148-175`). Stream, repair and transcode have
  explicit per-env `name` overrides committed in their configs, so their
  per-environment resolution follows the target workers' committed names
  above; mb likewise commits per-env names (`workers/mb/wrangler.toml:5`,
  `:25`, `:41`), which ingest's per-env `MB_API` targets name directly.
- The repair and transcode Workers are not yet deployed: their config
  headers (`workers/repair/wrangler.toml:16`,
  `workers/transcode/wrangler.toml:16`) require Cloudflare Containers on
  the existing plan (no new spend) with deploy as a later operator action.
  Until then the `REPAIR_CONTAINER` and `TRANSCODE_CONTAINER` target names
  are reserved, not live — which is why the ingest staging section omits
  those bindings: Cloudflare fails a deploy whose service-binding target
  does not exist.
- Deploy order is stream, mb, repair and transcode (once Containers are
  enabled) before ingest. Ingest reaches the per-user `NntpPool` object
  through the cross-script `NNTP_POOL` binding
  (`workers/ingest/wrangler.toml:53-56`); its staging section declares only
  the `MB_API` service binding to `nntune-mb-staging`
  (`workers/ingest/wrangler.toml:130-132`, mb-first), re-adding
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

`deploy-production.yml`'s `build` job prepares tools and builds before any
Cloudflare credential step runs (that happens only in the separate `deploy`
job). Before worker-build's own metadata lookup, it runs `cargo metadata
--locked --format-version 1` and rejects lockfile changes after each build.
This preflight matters because worker-build's initial metadata lookup does
not receive its forwarded build flags. It captures the release build log
and runs `worker_tools.py
check-build <log>` to require all three resolved overrides and an empty
worker-build download cache. A failed build or verification prevents upload.
The committed local configs retain their installed-binary build command.

The required `worker-release-builds` CI job checks the canonical pins
against each Worker's lockfile and rejects inline tool installs in Wrangler
configs. It builds and dry-runs Stream, Repair and Transcode through their
committed configs without deployment credentials or container rollouts, as a
PR-time check independent of the production deploy job above.
Its negative tests cover changed archives, missing overrides,
fallbacks, cache contents
and workflow/config agreement.
No live deployment is performed.
Wrangler reuses the web lockfile,
with lifecycle scripts disabled and a three-day resolution age policy;
existing lock entries are not a retrospective publication audit.
No lifecycle-script exemption is granted.
Retain the exact-head Actions job link and build-log artifact
with review evidence;
a skipped step is not deployment evidence.

The API's observability block
(`redact_query_string = true`) is checked by
`deploy-production.yml`'s own redaction step
(`.github/scripts/production_web_redaction.py`), which applies the
reviewed block with the
[script settings API][worker-settings] (Wrangler `versions upload` omits
it) and reads back the live Worker's effective setting before the web
version goes live. A version rollback keeps it.

[worker-settings]: https://developers.cloudflare.com/api/resources/workers/subresources/scripts/subresources/settings/methods/edit/

The operator reads back query-string redaction in the deployed production API
Worker's observability settings and verifies it in that Worker's invocation log:

1. Send a read-only
   `GET /v1/plans?redaction_probe=synthetic-only` through the production
   Access policy. Include no application session or
   authorization header. An application `401` is expected without a
   session; an Access denial is not a probe.
2. Match the request by time, method and path in the **production API
   Worker** invocation logs. Do not use a web Worker event or treat a
   missing event as a pass. The matching event must contain no query
   string. The API's `/v1/*` route still matches with a query; its exact
   `/healthz` route does not.

Repeat both checks after relevant uploads or configuration changes,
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

The shared deadline cannot end one tester's access. For that, give each tester
a plan under **Plans** on `/admin/track-requests`: create a hidden plan (for
example `tester`), switch on its requests under **Plan features**, and assign
it by email with no end date. Assigning never goes through checkout, and only
the owner can assign a hidden plan. **End term** ends that one member's access
at once. They can still sign in, but Library,
catalogue, new playback and requests are refused, including when the cohort
lists their invite. Saved library, playlists, likes, listening history, mixes
and Daylist close too, and nothing saved is deleted. Account settings, data
export and billing stay open. Without a cohort, Library, catalogue and playback show the
lapsed paywall; a current paid subscription opens them again. While a cohort is
set they answer 403 with `reason` `private_listening` instead, and the artist
page says the account has no access and how to reach support. Requests
answer 403 `track requests need a paid plan` either way. A subscriber whose
paid term ran out gets the same answers, including when the cohort lists their
invite, until they have a current payment or a new term. Cancelling changes
nothing before the paid term is over. The plan and every other
assignment stay as they were. Each assignment keeps the price it was given, so
a later price edit applies only to new assignments and plan changes. Member
requests also need `REQUEST_FULFILMENT_PAID_MEMBERS=1` on the API Worker.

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
Qualify a release candidate the same way as any other change: green CI and,
if the flow needs a live API, a `preview:site`-labeled PR
([PR previews](#pr-previews)).

## PR previews

There is no staging environment. Label a same-repository PR `preview:site`
([`deploy-test-site.yml`](../.github/workflows/deploy-test-site.yml)) to build
and deploy its head to a disposable workers.dev site,
`ts-nntunev2-pr<N>` — the `staging` Environment now exists only to hold the
preview Cloudflare token and PlanetScale admin URL, approved once per run.
Pushes reuse the labeled site unless setup failed before app upload, which triggers a rebuild.
Each site has its own PlanetScale database, runtime login, Hyperdrive, R2 bucket, queue, KV and Worker secrets.
Reuse requires a verified app ledger. An app-only site with no mirror objects can add the pinned
mirror atomically. Non-additive upgrades need a fresh site. Reconcile unexpected receipts
before proceeding. Never relabel them.

Removing the label, or closing or merging the PR, tears the site down
immediately
([`test-site-sweep.yml`](../.github/workflows/test-site-sweep.yml)); the
hourly sweep also retires any site left over from a closed, merged, idle or
expired PR. A flow that needs a live API or real data is verified this way
before merge, in place of the old staging deploy.

### Database sessions

Previews and production share one PS-5 cluster. Each preview's Hyperdrive keeps
up to 5 sessions, the lowest it can be set to, until they have been idle for
10 minutes. Preview deploys therefore run one at a time, and
[`preview_sessions.py`](../.github/scripts/preview_sessions.py) closes idle
preview sessions before and after each one. Its two `Database sessions` log
lines show what held the cluster. A site nobody is deploying still takes up to
5 sessions while someone is using it.

### Signed-in checks on a preview

Every preview arms the mint seam from
[threat-model §14](security/threat-model.md#14-staging-only-emailed-code-retrieval-seam-post-apitest-codes),
so an agent can act as a member with no passkey or mailbox. The site's
`QA_AUTH_TOKEN` is generated at each deploy, lives only as a Worker secret and
dies with the site; the preview Worker adds it to `POST /api/test-accounts` and
`POST /api/test-codes`, so nobody holds it, and production never sets the seam flag; on `nntune.com` the
path answers like any unknown `/api/` path, a generic 401 without a session.
Every request still needs the gateway header `X-NNTune-Test-Site-Key` (the
first 43 hex characters of HMAC-SHA256 of `ts-nntunev2-pr<N>:<head sha>` under
`TEST_SITE_KEY_SEED`, which changes on every push); without it the site
answers 404. The automated checks use a separate key derived the same way
with `proof:` prefixed to the site and SHA. The gateway strips either key
before forwarding the request. The API still checks the signed-in admin.

**Browser proof in CI.** A same-repository PR that adds `e2e/preview/walk.mjs`
gets a signed-in browser proof after `SMOKE PASS`, in the same `staging`
Environment job. The module's default export receives
`{ page, origin, shot, check, device }`: `shot('name', page)` saves a full-page PNG,
`check('name', ok)` records a pass or fail, and names are lowercase letters,
digits and hyphens. `device()` opens a signed-out page in a browser of its own. A walk that records nothing fails.
`e2e/scripts/preview-signed-in-shots.mjs` mints an `example.test` member, sets
the session as the `__Host-nntune-session` cookie, and adds the gateway header
by a request route only when the request origin is this PR's `-web` or `-app`
origin, so no third-party request carries it. A separate step derives the
per-site key and masks it; the walk's step gets only that key, never the seed.
That stops accidents, not a hostile PR: the PR also supplies the workflow and
the helper, so approving the `staging` run trusts all of its code with the
seed and the preview credentials. Treat `walk.mjs` as part of that review.

The walk writes into a private directory. After it and the browser are gone, the
helper reads each file once and creates `preview-proof` only from PNG
screenshots and `results.txt` (`PASS name` or `FAIL name` lines), each under
20 MiB and free of the key and session. Any other file, a bad name, an
unreadable file or a hit leaves no directory, and the job fails. No HAR,
trace, storage state, cookies or headers are written. Output is redacted for the
key and session, which are also masked in the log. A failed check fails the job,
and the screenshots still upload. This catches mistakes, not a walk that wants
to leak: it does not scan pixels or encoded text, so a walk must not screenshot a
page that shows the session.

For a one-off run by someone who holds the seed, the same script takes it from
the environment (never an argument) and screenshots pages:

```sh
TEST_SITE_KEY_SEED=... node e2e/scripts/preview-signed-in-shots.mjs --pr <N> \
  --sha <preview head sha> --subdomain <subdomain> --out <dir> [--path /artist/<mbid>]...
```

Never put the key, seed or session in chat, logs, step summaries or arguments,
and never send the key to another origin. A used mailbox answers 422 on mint,
so each run mints a fresh one.

Member pages such as `/library` and `/artist/<id>` open on the site's own origin
only: the preview sets `TEST_SITE_ORIGIN` to it, and the web Worker still
verifies the cookie through the site's own API. Production and staging never set
it, and any other value keeps member pages refused with a 404.

The preview Worker also adds the bearer to `POST /api/test-codes`, so a walk can
read the email code for an `example.test` mailbox and finish the real `/signup`
or `/login` form, and the mint seam takes `"role": "admin"` to mint an owner.
Previews switch member requests on and name a fixed request owner
(`REQUEST_FULFILMENT_OWNER_ID`); the minted admin takes that id once, so later
walks sign in as it by email code. The owner still enables requests per plan.

Previews also carry a small invented catalogue (not MusicBrainz data): artists
`e0bd49e1-760f-58d3-920b-73e458d6fc58` (Preview Quartet: an album with
regional pressings and a deluxe edition, another album, a single and an EP) and
`e565a316-6b55-5ae2-be3e-c92638159115` (Sample Duo: an album and its remaster,
and an EP), at `/artist/<mbid>`. Their tracks are never playable.

### Playback on a preview

One more album, `/album/0bbeff2d-9260-5630-a62f-a0621ca47991` (Test Tones),
holds two 14-second CC0 tones that play.
[`site_playback.py`](../.github/scripts/site_playback.py) seeds it with synthetic
accounts. Only these get an API with playback (`SitePlayback`): a minted member has
nothing to play and sees the preview as before.

| Account | Role |
| --- | --- |
| `preview-owner@example.test` | Admin. Edits the devices per plan at `/admin/invite-policy`. |
| `preview-listener@example.test` | Member on the Plus plan. |
| `preview-bot@example.test` | Service account with three streams of its own, as a music bot has. |
| `preview-smoke`, `preview-smoke-bot`, `preview-walk` | For the deploy's own checks, so that they never stop a song you play. |

A preview has no encrypted music storage, so `SiteStream` in
[`test_site_app.mjs`](../.github/scripts/test_site_app.mjs) stands in for the
Stream Worker and serves the tones from the site's own bucket. The API still
signs every grant, and each read asks it for a live lease as Stream does. The
stand-in does not decrypt, meter or limit, and the preview does not run the
Stream Worker, so check those elsewhere. Production has none of this: the script,
the accounts and the secrets exist on preview sites only.

Every deploy proves it after `SMOKE PASS`: the owner sets the plan to two
devices, two tabs of one member read different songs, and one bot key reads
different songs for two guilds, each byte for byte. The browser proof then plays
the songs in two browsers, and checks Play here, Pause and Play in both directions.
Both checks use Pro, reserved for automation on previews. The gateway shows
only Pro to the checks and refuses their writes to any other plan. Manual
preview sessions can view and edit Plus and Max only. Even if a check stops
before restoring Pro, the listener’s Plus limit stays untouched. On a reused
site the seed moves only the smoke and walk subscriptions from Plus to Pro.

To try it by hand with the seed in the environment, open one window per device.
Each signs in by itself, and needs no mailbox:

```sh
TEST_SITE_KEY_SEED=... node e2e/scripts/preview-signed-in-shots.mjs open --pr <N> \
  --sha <preview head sha> --subdomain <subdomain> --as listener [--browser webkit]
```

`--as owner` opens the admin page. Change the Plus plan there, and the next song
that a listener window starts counts the new limit.

A bot needs three things, and its own configuration must keep them secret: the
site's origin as its API base, the gateway header on every request, and a key.
Sign in as `preview-bot@example.test` (`POST /v1/auth/magic/start`, then the
`magic_token` of `POST /api/test-codes` to `POST /v1/auth/magic/finish`) and make
the key with `POST /v1/credentials` and the scopes `library:read` and
`stream:read`. It starts a song with `POST /v1/plays`
(`{"track_id": "<recording mbid>", "session_id": "<guild>"}`) and reads the audio
from `GET /play/<recording mbid>` with `Authorization: Bearer <grant>`. The reply
has no `stream_url`: the API names only the two known Stream hosts. The
recordings are `338817c4-eb11-50e0-b7b4-cfa24a523fcb` (Tone A) and
`a407f4ec-7784-5a02-8da4-e190c57b271e` (Tone B). A push replaces the
site key and the secrets, so after one the bot needs the new header and a new key.

## Production deploys

A merge to `main` changes nothing in production. Start a deploy of the head of
`main` once its `Check` is green:

```sh
gh workflow run deploy-production.yml --ref main
```

Nothing else starts it. `.github/scripts/release-gate.sh` stops the deploy job before
it changes anything when `main` has moved on or its `Check` has not passed. Start a new
run then; a rerun keeps the old commit. There is no staging deploy first.
`.github/workflows/deploy-production.yml` builds the api and stream Workers, then in one job applies pending
migrations, deploys Stream and the API, confirms both kept their secrets and serve
the commit, applies the web Worker's query-string redaction, uploads and deploys
the web Worker version at 100% (the [protected player](#protected-player-on-production)
first checks playback on 10% and restores the previous web version if that fails),
then confirms `https://nntune.com` serves the deployed commit
(`bin/smoke.mjs --expected-sha`). Start it again to redeploy current `main`,
for example after a variable change with no code change.
Outside that playback check, fix forward or revert the offending commit
on `main`, then start a deploy of the result.
[One release](#releases-that-old-pages-cannot-write-to) must not be reverted that way.
Before reverting past one fulfilment job per edition,
[switch fulfilment off and verify it stopped](track-requests.md#going-back-to-an-older-build).

The deploy ships code only.
Runtime secrets (playback keys, database and ingest
logins, the native REST pepper, Sonari and Kofra keys) live on the deployed
Workers and are never uploaded here, so `wrangler deploy` keeps them. Change one with
`wrangler secret put` on the Worker. A Worker's plain vars are replaced by each
deploy, so `ci/production_worker_state.py` refuses a rendered config that would
drop a live var and fails the run if a secret is gone afterwards.

The MusicBrainz, repair, transcode and ingest Workers have no deploy lane in this
workflow; wrangler deploys them by hand until one exists.

Migrations apply in that same job through
`.github/scripts/production_migrate.py` (reusing `apply_migration.py` and
the read-only schema gate, now read against `nntunev2_production`): every
pending `migrations/*.sql` file in manifest order, each recorded in
`public.schema_migrations` in the same transaction as its effects. A deploy ships everything on
`main` at once, so a migration must work for the
release still serving while it runs and for a revert afterward — add a
column or table first, drop or rename it only in a later release. The
`migration-rollback-safe` Check job (`.github/scripts/migration_rollback_safe.py`)
enforces this before merge: it fails a PR whose new migration drops or
renames a table or column the code on `main` still uses, sets `NOT NULL`,
or adds a `NOT NULL` column with no `DEFAULT`.

Production values live only in the `production` Environment, whose one
protection is a main-only branch policy. By purpose — read
`deploy-production.yml` for exact names:

| Purpose | Names |
|---|---|
| Cloudflare | secrets `PRODUCTION_CLOUDFLARE_ACCOUNT_ID` and `PRODUCTION_CLOUDFLARE_API_TOKEN` (Workers Scripts Read and Write on the account, no expiry; it deploys the API, Stream and web Workers, and the mail relay through `deploy-production-mail.yml`, which also reads secret `PRODUCTION_MAIL_RELAY_BEARER` for its probes) |
| App Postgres | secrets `PRODUCTION_DB_HOST`, `PRODUCTION_DB_RUNTIME_LOGIN`/`_PASSWORD`, `PRODUCTION_MIGRATOR_URL` (the `nntune_launch_migrator` login); vars `PRODUCTION_DATABASE_OID` and the Hyperdrive ids |
| Playback and Kofra | vars `PRIVATE_PLAYBACK_PRODUCTION_*` (including `_CUSTODY_FINGERPRINT`, copied from the live Workers' plain vars) and `KOFRA_S3_*`; the Kofra key secrets stay in the Environment but the deploy no longer reads them. `PRIVATE_PLAYBACK_PRODUCTION_PIPELINED_FIRST_BYTE` defaults to `true` when unset; to roll back, set it to `false` and redeploy (the deploy then omits the Worker var, which the live-var guard allows). Reverting the default in code is equally safe |
| Web | secret `PRODUCTION_CF_WEB_ANALYTICS_TOKEN`; var `PRODUCTION_WORKER_ID` |
| MusicBrainz mirror | secrets `MB_MIRROR_SSH_KEY` and `MB_MIRROR_SSH_KNOWN_HOSTS`, var `MB_MIRROR_SSH_HOST`, read only by `mb-mirror-release.yml` ([mirror releases](#musicbrainz-mirror-releases)) |
| Feature switches | the `*_PRODUCTION_ENABLED` vars (request fulfilment, headless playback, the music-P1 fixture); pausing live request fulfilment requires the deploy guard to confirm an explicit `false` in the `production` Environment ([switching it off](track-requests.md#switching-fulfilment-off)); the web upload always passes the runtime var `PUBLIC_BROWSER_PLAYBACK=1` (`--var` in the deploy job; `wrangler.toml` may hold no production vars); artwork is not a var, it is `ART_PRODUCTION_ENABLED` in the deploy job's `env` ([artwork](artwork.md)); var `PRODUCTION_ZONE_ID`; optional var `SERVICE_ACCOUNT_MONTHLY_REQUESTS` (service-account request allowance, rendered only with fulfilment armed; the deploy defaults it to `-1`, unlimited, because every live play spends one) |

Changing a var is a reviewed PR to `deploy-production.yml` or a variable edit plus a
`workflow_dispatch`; never the Cloudflare dashboard, which the next deploy overwrites.

`.github/workflows/release.yml` (nightly and stable channels) only tags a
commit production already serves: it polls `https://nntune.com/api/build`
and refuses to publish a release for a SHA that is not the live one.

Production 5xx errors are watched through the manually dispatched
[`production-worker-5xx-alert.yml`](../.github/workflows/production-worker-5xx-alert.yml)
(`.github/scripts/worker_5xx_alerts.py`), armed and disarmed as its own
phase, not by the production deploy itself.

### Releases that old pages cannot write to

The API refuses writes from web pages that do not send `x-nntune-page`
([why](track-requests.md)). The deploy sends the API live first and the web app after it.
In between, every page is an old page: it can read and sign in, but it cannot save or start
a song. The order must stay, and the gap must be short.

**Before you start the deploy**, check the web app on the commit you deploy. The job builds the
web app only after the API is live. This needs no credentials and uploads nothing:

```sh
cd apps/web && pnpm install --frozen-lockfile && pnpm build
npx wrangler versions upload --env production --var PUBLIC_BROWSER_PLAYBACK:1 \
  --var PROTECTED_PLAYER:off --dry-run
```

Also wait until no other deploy is running, and have the next steps at hand.

**If the API is live and the web app is not**, `https://nntune.com/api/build` still names the
old commit. No press is stored for the wrong listener, but nobody can start a song or save.
Finish the web app:

1. If the log shows a `Worker Version ID`, the version is uploaded. Send it live from
   `apps/web` with `npx wrangler versions deploy "<id>@100%" --env production --yes`.
2. Otherwise run the failed job again (`gh run rerun <run> --failed`, within a day, while its
   build artifacts exist). If `main` has moved, that run is refused: dispatch
   `deploy-production.yml` on `main` instead. Migrations that are already recorded are skipped.
3. If the web app does not build, fix it on `main`. An older web version does not help: it
   can only read too.

**To go back**, keep the web app and the page check, and take back only the rest of the API,
in one commit on `main`. The deploy always sends out the API and the web app of the same
commit, so a plain revert is wrong twice. It brings back an API that stores what old pages
write for the next listener, and a web app that does not send the header.

The same order holds for the `x-nntune-session-binding` that Hide, the account settings and the
taste profile require. A page that sends `x-nntune-page` but not that binding gets `412` for
those changes until it is reloaded, and everything else on it works. This requirement alone can
go back with a plain revert: the API from before ignores the header, and either web app can
save there. After that, a page that missed a sign-in can again store these choices for the next
listener.

The web app also sends the edition of each song it saves, and an API from before that change
refuses such a request. So first revert the merge that added saved song editions, which takes
that part back in the web app and the API together. Saved editions stay in the database.
A cached page can still save recordings alone through `track_mbids`. When a save names a
release or a published copy (`track_id` can identify the release on its own), the old API
rejects the whole `tracks` request with 422. The page asks the member to try again later.
Do not retry that batch as recordings alone. To preserve the selection, retry when the API
supports editions again.

## MusicBrainz mirror releases

`deploy-production.yml` never writes the MusicBrainz mirror. Mirror migrations
(manifest `target = "mirror"`) and the replay job code ship only through
[`mb-mirror-release.yml`](../.github/workflows/mb-mirror-release.yml), dispatched
on protected `main` with `ref` set to its current head (any SHA for `rollback`). Each dispatch runs once
in the `production` Environment and sends `<mode> <ref> [plan]` over SSH to the
replay host, where the key is forced to `/usr/local/libexec/nntunev2-mb-staging`
([host setup](../containers/mb-import/README.md#protected-mirror-dispatch)).
That command fetches `main` itself and refuses a `ref` that is not its head;
`rollback` ignores `ref`. Every mode except `rollback` also refuses while the installed command differs
from `main`'s `containers/mb-import/staging_replay_deploy.py`.

| Mode | Effect |
|---|---|
| `rollback` | Stops and disables the replay timer, withdraws every plan and keeps both checkpoints, without waiting for a running dispatch to finish |
| `mirror-plan` | Read only: prints a single-use plan, the receipts to record, the migrations to apply and, on a new database, the checkpoint seed |
| `mirror-record`, `mirror-apply` | Runs one step of that plan once `main` holds an approval for that mode and plan |
| `titles-clear` | Backs up and clears every mirror track title and returns a titled store to format 2, under an approved `mirror-plan` |
| `plan` | Read only on the mirror: prints the job install plan, which replaces any earlier one, and any track titles the store has not published, and notes when the mirror's writes had ended |
| `apply` | Installs the job code from `main`, gives every role that reads `mb_track` `SELECT` on the checkpoint row, runs one cycle, then re-enables the timer |

Every mode but `rollback` needs the timer stopped and no replay or refresh job
holding its lock. A `rollback` never waits for a running dispatch to finish,
only for the stop lock a dispatch holds while it issues a plan or starts a
write. That takes moments, except in `apply`: installing the job code (file
writes, `systemctl daemon-reload`, queueing the first cycle) and enabling the
timer (`systemctl clean`, `enable --now`) run whole under the lock, and each
`systemctl` call there can take up to 30 seconds. A `rollback` withdraws every plan,
including one still being made, so every mode after a stop needs a plan made
after it: an older plan refuses with `stale_plan`, and a plan still running
refuses with `stopped_during_plan`. A running dispatch then starts no further
change to the mirror, the store or the installed job and refuses with
`stopped_during_apply` or `stopped_during_mirror_step`. A write it had already
started runs to its end, and the dispatch's output shows it: the mirror's
grants, a migration, the store's downgrade or the title clear. Plan again before
a retry. `apply` starts the first cycle under the stop's lock, so no cycle of
its own starts after a stop. A queued cycle is cancelled; a running one is
stopped and loses its grant. If it had already sent its titles' commit, they can
still land, and replay then stops with `track_titles_unchecked` as **Track
titles** describes.
`plan` and `apply` refuse while the mirror lacks a migration on `main`
(`mirror_migration_pending`), so a migration always lands before the code that
needs it. Approvals live in
[`mirror-approvals.json`](../containers/mb-import/mirror-approvals.json), one per
mode, and a refused write consumes its plan.

After a merge that changes the command, a mirror migration or the job code:

1. As root on the replay host, install `main`'s
   `containers/mb-import/staging_replay_deploy.py` as root-owned 0755
   `/usr/local/libexec/nntunev2-mb-staging` under the dispatch lock. From a checkout of `main`:
   `flock -n /var/lib/nntunev2-mb-staging/deploy.lock install -m 0755 containers/mb-import/staging_replay_deploy.py /usr/local/libexec/nntunev2-mb-staging`.
   It exits 1 without output while a dispatch runs, because an older command's dispatch
   keeps running after its file is replaced and does not honour the new `rollback`.
   The installed `sha256sum` must equal
   `git show origin/main:containers/mb-import/staging_replay_deploy.py | sha256sum`.
2. Dispatch `rollback`.
3. For a mirror migration, dispatch `mirror-plan`, have its approval merged,
   then dispatch `mirror-apply` (or `mirror-record`) on the new head with the
   same plan. `mirror-apply` first asks Cloudflare which commit serves the API and the
   MusicBrainz Worker, and stops when that code still uses a name that a mirror migration
   on `main` drops or renames. Then deploy production and plan again. It also stops for a
   version that no deploy marked with its commit.
   Follow the migration's own notes on backups and read windows, as
   in [mirror slimming](../containers/mb-import/README.md#mirror-slimming-0065).
4. Dispatch `plan`, then `apply` with its digest. A refused `apply` leaves the
   timer off and both checkpoints in place: fix the cause and plan again.

**Track titles.** Of replay's runs, only the first cycle of a protected `apply`
can publish track titles. For exactly that cycle, `apply` leaves a grant beside
the job code that names the digest of the approved rows, the mirror and an
expiry. Under its own replay lock the job publishes only when the rows it is
about to write hash to that digest; every other run, including a timer or
service started by hand, holds the titles back and replays as usual. The granted
cycle writes only those titles: the link backfill, packets and the search views wait
for the timer's next run. `apply` clears the timer's record of its last run, so that run comes at
the next quarter past the hour rather than at once. Before it
sends the titles the job marks them unchecked, and the next run checks the
mirror. If the publish never committed, it finds no titles and replays as usual.
If it committed, replay stops with `track_titles_unchecked` until an `apply`
retries it, which changes no rows, or `titles-clear` backs it out. While a
session of the replay role is still open on the mirror, that run refuses with
`replay_still_writing` instead. `rollback` and every `apply` remove the grant.
The import and the export refresh load titles from a dump without this gate, so
neither runs against a mirror that replay keeps: over such a mirror `import.sh`
refuses a dump older than a stored link, and a newer dump exits 0 but keeps every
row replay made newer, and the old checkpoint. To
recover a mirror, restore a backup with a copy of the store at the same
checkpoint, keeping the current pair to undo it. A release, `titles-clear` and
the link backfill never move the checkpoint, so before `plan` read the current
store, the restored store and the restored mirror, and compare the restored
pair's links, as [replay](../containers/mb-import/README.md#live-data-feed-replay)
shows. Stop where it finds the pair from opposite sides; otherwise run `titles` or
`titles-clear` as it says, so the restored mirror serves the titles the current
one did, then restart through `plan` and `apply`. Without such a pair, re-import
into a new database that the mirror steps build and seed before the import, and
keep the old pair for rollback
([track titles](../containers/mb-import/README.md#track-titles-0105)).

**Readers of the checkpoint.** A reader that prints a release's own track titles
trusts them only while its mirror login can read `mb_cc0_refresh_state` and that
row confirms the titles at its checkpoint; otherwise it shows each recording's
title. Every `apply` grants `SELECT` on the row to each role with a table-level
`SELECT` on `mb_track`, other than its owner and `PUBLIC`, and a backout keeps the
grant. A role with only column grants on `mb_track`, or none, gets nothing. Before
an `apply`, list the roles it will grant, from any mirror login:

```sql
SELECT DISTINCT x.grantee::regrole FROM pg_class c, aclexplode(c.relacl) x
WHERE c.oid = 'public.mb_track'::regclass AND x.privilege_type = 'SELECT'
  AND x.grantee NOT IN (0, c.relowner);
```

The replay role is on the list too; `apply` grants it the row separately. After the
`apply`, check each Worker's mirror login (the API's and, once provisioned, the
MB Worker's):

```sql
SELECT has_table_privilege('<login>', 'public.mb_track', 'SELECT') AS tracks,
       has_table_privilege('<login>', 'public.mb_cc0_refresh_state', 'SELECT') AS checkpoint;
```

Both must be `t`. With `tracks` false the login cannot read titles at all, and a
reader that selects whole `mb_track` rows fails, so fix its `mb_track` grant
before relying on titles.

**Pinning the volume.** A capacity report names the volume it measured by
`volume.identity`, the sha256 of
`organizations/<org>/databases/<database>/branches/<branch>`, with the database
and branch that `VOLUME` pins in `staging_replay_deploy.py` (`nntunev2-mb` and
`main` today; a new mirror database needs its own). A database and branch of
that name in another PlanetScale organization would otherwise read alike.
`apply` accepts a report only when that digest equals `volume_identity` in the
host's root-only `/etc/nntunev2/mb-replay-deploy.json`. Without it, or with
anything but 64 lowercase hex characters, every title release refuses
(`volume_unpinned`); `rollback`, `titles-clear`, mirror
steps and releases without titles never read it. The host holds only this
digest, never a PlanetScale token. Before provisioning it:

1. Set `ORG` to the PlanetScale organization that issued the host's
   `migrator` and `replay` credentials, not to a preflight's `PLANETSCALE_ORG`.
2. Set `DATABASE` and `BRANCH` to the values `VOLUME` pins. On a machine other
   than the host, URL-quote the organization as the preflight does and compute
   the digest:

   ```sh
   ORG_PATH=$(python3 -c 'import sys, urllib.parse; print(urllib.parse.quote(sys.argv[1], safe=""))' "$ORG")
   printf 'organizations/%s/databases/%s/branches/%s' "$ORG_PATH" "$DATABASE" "$BRANCH" | sha256sum
   ```

   A second maintainer computes it again from the organization's name in
   PlanetScale; both digests must agree.
3. Run the preflight with a token of that organization. Its report's
   `volume.identity` must equal the digest.
4. As root, add `"volume_identity": "<digest>"` to the config, keeping it root-owned 0600. The
   digest is the 64 characters `sha256sum` prints before ` -`.

With the volume pinned, release titles:

1. Dispatch `rollback`, then run `titles` as the job code's notes describe.
2. Dispatch `plan`. It prints `{"ref", "job_code", "checkpoint", "titles",
   "title_bytes", "title_digest"}`: the planned commit, a digest of the job code,
   and the exact rows and COPY bytes that cycle will publish at that checkpoint.
   It refuses past the 2 GiB backfill cap, when the host has less than twice
   those bytes free, or while the store holds a packet the mirror lacks
   (`checkpoints_differ`): start the service once to publish it, wait until it is
   inactive, then plan again.
3. Save that line as `titles.json` and run
   `python3 -B containers/mb-import/title_preflight.py titles.json > title-capacity.json`
   with the mirror observer's `PGHOST`, `PGUSER` and `PGPASSWORD` (it connects to
   `postgres` with `sslmode=verify-full` against `/etc/ssl/certs/ca-certificates.crt`
   and ignores every other libpq variable) and `PLANETSCALE_ORG`,
   `PLANETSCALE_SERVICE_TOKEN_ID` and `PLANETSCALE_SERVICE_TOKEN` for a token
   that can read the pinned organization's `nntunev2-mb` `main` branch's metrics. Both reads are
   aggregates. It exits 1 unless the volume's free bytes cover three times
   `mb_track`'s total size plus four times the title bytes, WAL archiving is
   healthy and no inactive replication slot holds WAL. That bound covers the peak
   measured for publishing and then clearing titles with archiving stalled and no
   checkpoint during the publish (up to 2.48 times `mb_track` on PostgreSQL
   18.7), plus margin. It holds only while archiving keeps up: with archiving
   stalled and `max_wal_size` at live's ratio to `mb_track`, checkpoints during
   the publish drove WAL to 13.2 times `mb_track`. `apply` refuses while the
   archiver is failing, but a stall that starts mid-publish can still fill the
   volume. In the rehearsals the server then stopped with a PANIC and crash
   recovery undid the publish. Watch archiver lag during the publish.
4. Merge, in one commit, a `titles` approval for that
   digest whose `ref` is the planned commit and the passing report as
   `containers/mb-import/title-capacity.json`. Dispatch `plan` again on the new
   head, then `apply`.

`apply` refuses while the host has no volume pin (`volume_unpinned`), without
that approval (`titles_not_approved_on_main`) or report
(`capacity_proof_missing`), with a report that is malformed, not a pass or from
a preflight that did not name its volume (`capacity_proof_malformed`), older than 12 hours or with its two reads more
than 10 minutes apart (`stale_evidence`, `unpaired_evidence`), from another host
or volume, including the same database in another organization
(`unexpected_mirror_endpoint`, `unexpected_volume`), or for other rows,
checkpoint, job code or planned commit (`capacity_proof_mismatch`). It reads the
mirror again and counts its growth since the report as used
(`insufficient_mirror_headroom`).

A report counts only if both its reads came at least five minutes after the mirror
was last written; five minutes is an estimate of how far the volume metric can trail.
`plan` and `apply` find that moment. They refuse while a session of the replay role
is open on the mirror (`replay_still_writing`), because a job stopped mid-statement
keeps writing until that statement ends, at most 55 minutes later (the search
refresh's timeout); wait and plan again. They note the mirror's clock the first
time they find none, with the mirror's count of row writes (`write_counts_untracked`
if it keeps none). An `apply` or mirror step that writes, or any change in that
count, starts that over. That count includes
writes that were rolled back and writes from a replay or refresh run started by
hand. So if the first cycle does not publish,
`apply` stops the timer (`titles_not_published`, `first_cycle_failed`, or
`first_cycle_did_not_run` when the service ran no cycle; its journal says why); after
`first_cycle_still_running`, wait until the service is inactive. Then dispatch
`plan`, take a new report at least five minutes later, have it merged, and plan and
apply again. An older report is refused (`stale_evidence`). A retry after a lost
commit changes no rows.

At the 190836 seed the granted cycle publishes the titles but has no packet to
replay, so `apply` still stops the timer with `first_cycle_not_committed`.
Dispatch `plan` again. If it lists no titles, they were published: `apply` that
plan once the feed has a newer packet, and its ordinary cycle replays past the
seed and enables the timer. If it lists them again, retry as above.

**Backing titles out.** Never clear titles as the mirror owner by hand.

1. Dispatch `rollback`. `titles-clear` refuses while the store holds a packet the
   mirror lacks (`checkpoints_differ`), because older job code would publish it,
   titles included. Then start `nntunev2-mb-replay.service` once, wait until it
   is inactive, and dispatch `rollback` again. That run publishes the packet even
   when the titles exceed the 2 GiB cap, because only a granted run builds the
   title backfill. With equal checkpoints no run is needed. If that run and a
   second one both stop with `mirror_replay_failed` (SQLSTATE `P0001`), the
   mirror's titles and the store's have diverged, and `titles-clear` cannot run
   with the store ahead. Restore a matching pair instead
   ([replay](../containers/mb-import/README.md#live-data-feed-replay)).
2. Dispatch `mirror-plan`, have a `titles-clear` approval for it merged, then
   dispatch `titles-clear` on the new head with that plan. Because it rewrites
   every titled row, it refuses while WAL archiving fails or an inactive slot
   holds WAL (`wal_archiving_failing`, `replication_slot_retains_wal`). It also
   refuses a store format it does not know (`unknown_store_format`) and a host without room
   for its export, backup and downgrade (`insufficient_host_headroom`). It saves the mirror's
   titles and a copy of the store under
   `/var/lib/nntunev2-mb-staging/titles-clear-<sequence>-<titles digest>-<store digest>/`, returns a
   titled store to format 2, then clears every title, and any `titles_sequence` that tells
   readers to trust them, in one transaction guarded by the checkpoint. After a refusal
   or a lost connection, plan and dispatch it again: a retry keeps the first backup and
   finishes the step. Until it does, replay
   stops with `track_titles_unnamed` rather than replay titles. A backup
   directory without `manifest.json` is a copy an attempt did not finish, and
   that attempt changed neither the store nor the mirror. A retry copies it
   again; if that refuses `insufficient_host_headroom`, remove the unfinished
   directory as root while no dispatch runs, then retry.
3. To retire the job code as well, revert only the job code on `main`, keep the
   mirror migration and its `MIRROR_SCHEMA` and `MIRROR_OBJECTS` pins, then
   `plan` and `apply`. Kept job code names tracks again from a later export, as
   its notes describe.

## Recording corrections

When MusicBrainz merges or replaces a recording, the mirror drops its old id. A published track keeps that id, so its audio stops playing from the album, playlists and Liked Songs. [metadata_correction.py](../scripts/metadata_correction.py) moves such tracks to the recording that the mirror now lists for the same release and position. It moves playlist entries, likes and other track preferences, hidden songs, library membership and legacy saved playlists with them. Files, track ids and listening history stay as they are.

`NNTUNE_APP_DATABASE_URL` and `NNTUNE_MIRROR_DATABASE_URL` name the two databases. Without arguments the script is a dry run. It prints the corrections, the digest of that plan, and under `review` every track that it will not decide on. Nothing changes those tracks or what members saved from them:

| `reason` | Meaning |
| --- | --- |
| `release_missing` | The mirror no longer has the release. `editions` lists releases with the same recordings at the same positions, which can be a remaster with other audio. |
| `position_moved` | The release lists the recording at another position. |
| `recording_still_listed` | The recording still exists, but this release no longer has it. |
| `merge_disagrees` | The merge target is not what the release lists there. |
| `position_missing` | The release has nothing at that position. |
| `different_song` | The title or length differs, or a length is unknown. |
| `copies_disagree` | Copies of one recording would move to different places. |

`legacy_playlist_saves` lists the old and new recording IDs and the identifying keys of legacy playlists
in `member_library_items.track_ids` affected by the plan. Treat this report like a receipt because
it can contain account IDs. The digest covers the track corrections. Apply reads the current
playlists under lock so it also catches saves made after the dry run.

`--apply PLAN --receipt FILE` applies the plan with that digest in one transaction. It waits up to five seconds for each table lock, then reads the mirror again. It refuses if the plan has changed. Playlist and preference writes can wait during the mirror read and until the transaction ends.
A legacy playlist keeps the first position of a corrected recording when the old and new IDs
both appear, including case variants. Other entries keep their order and multiplicity.

Run `--rollback FILE` on the same app database to restore the tracks and saved songs. Rollback uses PostgreSQL row versions to skip saves that members edited, removed, or added again after the correction. Reordering a playlist counts as an edit. For a legacy playlist, any write to the saved row counts as
an edit. An untouched row gets back its exact original array, including order, case and duplicates.
In a chained rollback, edits between corrections are preserved as well. Rollback preserves the order and can leave entries pointing to the new recording while the audio is back on the old one. To line them up again, take a fresh dry run and apply its plan with a new receipt. Receipts hold account ids, so delete them when they are no longer needed.

To undo successive corrections, pass all their receipts to one command in newest-first order,
for example `--rollback NEWEST OLDEST`. The command commits the entire rollback together and
can be retried with the same files after an interruption. Use the group before running any
of its rollbacks individually. Only the oldest receipt can come from a script version that
did not record prior row versions. Keep the receipts until the rollback is confirmed.

The receipt is written just before the commit, so an apply that was stopped can leave one that looks valid. Roll back only with the receipt of the apply that printed `applied`. After an apply that did not finish, start a new dry run. If it still lists the same corrections, nothing was applied: delete that receipt. If it no longer lists them, the commit went through and only its answer was lost: keep that receipt, because it is the one that undoes the apply.

After an apply, run a dry run with `--receipt FILE` using that apply's receipt on the same app database. `late_saves` lists saved entries that still reference the receipt's old IDs for tracks still on their new recordings, including saves made from a page that was open during the apply. Each result names the table, both recording IDs and the entry's identifying keys. Treat this report like the receipt because it can contain account IDs. These entries are for operator review. The report does not change saves or add them to the apply plan.

The report includes late saves to legacy playlists. Requests are outside the correction and this report.

A production run needs the owner's approval and a database role that can lock and write those tables.

## Turnstile

Cloudflare Turnstile (free) can challenge sign-in starts (`register/start`, `login/start`,
`magic/start`) and new play starts from a member session. Service-account bearer keys never see it.
It is built, and off:

- The API Worker takes the widget's secret key as the secret `TURNSTILE_SECRET_KEY` and its public site
  key as the var `TURNSTILE_SITE_KEY`, both or neither. With neither, the two switches below cannot be
  turned on and nothing changes. A secret Cloudflare rejects lets requests through unchallenged rather than lock
  everyone out, so check a new key by reading a sign-in start with a bad token. Previews carry Cloudflare's published test pair, which always passes.
- The production deploy does not upload these yet. Wire the secret and the var into
  `deploy-production.yml` in the change that hands over the real widget keys (create the widget for
  `nntune.com` in managed mode); never `wrangler secret put` from a laptop.
- Two admin settings, both `0` until switched, each a reauthenticated
  `PUT /v1/admin/settings/{key}` with `{"value":1}` (`0` turns it off at once, no deploy):
  `turnstile_signin_enabled` and `turnstile_play_enabled`. A write of `1` is refused while the keys are absent.
- A play challenge is not asked on every track. A solved token earns a pass that keeps new plays starting for
  20 minutes; a hidden page (locked phone, background tab) may keep going on an older pass for up to 3 hours and
  the player solves the next challenge when the page is visible again. Failed challenges are not a ripping signal.

## Device-bound sessions (Chrome)

Apply migration `0102`, then deploy. The feature is off: with no `dbsc_enabled` row the API reads it as off,
and sign-in is exactly as before. To turn it on, a reauthenticated administrator sends
`PUT /v1/admin/settings/dbsc_enabled` with `{"value":1}`; `{"value":0}` turns it off.

On, a sign-in response offers Chrome a registration. Chrome (Windows with a TPM, from Chrome 145) proves a device
key, and that session's cookie becomes a 10-minute cookie that only the key can renew, so a copied cookie
stops working within about 11 minutes. Firefox, Safari and Chrome without secure key storage ignore the offer and keep the
24-hour cookie. Sessions that were signed in before the switch stay as they are; only new sign-ins are offered.
Turning it off needs no clean-up: a bound session's next renewal swaps in an ordinary cookie and tells Chrome to stop.

The cookie rule lives in this build. Before reverting to a build without the feature after the setting has been on,
revoke every session that has a device key (`UPDATE sessions SET revoked = TRUE WHERE dbsc_public_key IS NOT NULL`,
through the normal operations lane): an older build does not know the rule and would accept a copied bound cookie
until its session ends. Turning the setting off alone is safe. Separately, the 10-minute freshness window for
credential minting runs from sign-in, so a cookie copied in the first 10 minutes after sign-in can still mint an
API key; binding does not change that.

Two limits of the first release. The registration challenge travels in a sign-in response header that page JavaScript can
read, so script running on the site during sign-in could bind its own key (script on the site can already act as the member;
binding does not defend against it). And the sign-in cookie dies when Chrome's registration lands, so a request still carrying
it at that moment gets a 401; a lost registration response leaves the member to sign in again.

A bound session depends on Chrome renewing the cookie. If Chrome cannot (key store busy, refresh endpoint failing), the
member is signed out until they sign in again. Watch sign-in errors after turning it on.

The test method without Windows hardware: `handlers::tests::dbsc_*` signs the same proofs Chrome does, from the spec. A real-browser pass needs
Chrome on Windows: sign in on a `preview:site` build with the setting on, confirm the `__Host-nntune-session` cookie in DevTools
(Application, Cookies) is renewed every 10 minutes without a sign-in prompt, then copy the cookie value into `curl` and confirm a
call to `/v1/plans` answers 401 after 11 minutes.

## API-key playback approval

Migration `0101` adds `api_playback_approvals`. Approval is off until a
reauthenticated administrator sends `PUT /v1/admin/settings/api_playback_approval_required`
with `{"value":1}`; `{"value":0}` switches it off again and every key plays as
before. Read `GET /v1/admin/api-playback` first: `would_lose_total` is how many
members with an active key a switch-on would refuse. The admin page is
the API playback section of `/admin/invite-policy`. Service accounts never need approval. See
[playback leases](playback-leases.md#authentication).

### Protected player on production

The protected piece player ([playback leases](playback-leases.md#protected-pieces)) is off until
the `production` Environment variable `PROTECTED_PLAYER_PRODUCTION` is `admin` or `on`, and it needs
the playback arm. Each deploy then renders the API var `PROTECTED_PLAYER`:

- `admin` admits accounts with the admin role and the user ids in the Environment variable
  `PROTECTED_PLAYER_PRODUCTION_ALLOW`, a comma list of up to 20 ids, rendered as
  `PROTECTED_PLAYER_ALLOW` (test accounts);
- `on` admits every account the private-listening cohort admits.

The web upload passes the same value as the web Worker var `PROTECTED_PLAYER` (`--var`, `off` when
unset; `wrangler.toml` holds no production vars). `admin` and `on` add `'wasm-unsafe-eval'` to
the pages' `script-src` so the player can run WebAssembly; the session reply names the capability
only to accounts the API admits.

Before enabling protected playback, verify the zone has an enabled request
header Transform Rule for `http.host eq "nntune.com"` that sets
`Cloudflare-Workers-Version-Key` to the dynamic expression `ip.src`. The
deploy token needs read access to that ruleset. The deploy checks the rule
before migrations. Setting the header in the web Worker itself would be too
late because Cloudflare has already selected a version by then.

The protected deploy requires a dedicated, admitted member account. The
production Environment secret `PRODUCTION_PLAYBACK_PROBE_SESSION` holds its
current session cookie value. The variable `PRODUCTION_PLAYBACK_PROBE_TRACK`
identifies a playable FLAC track with at least 22 seconds of continuous audio
at the start. Use a dedicated account because each probe takes over its playback
lease, records a play and consumes listening budget. Missing inputs stop the
job before migrations. An expired session or an interactive challenge fails the probe.

From one live web version, the deploy sends 10% to the candidate. The probe's
Chromium page pins its requests with a version override. Chromium leaves that
header off the audio worklet request, so the page fetches the worklet itself
and starts it from those bytes. Anything but a `200` JavaScript response fails
the probe. The probe checks the build SHA and the `WEB_VERSION` metadata ID on
`/api/build` before and after playback. It checks the engine files against the
build, requests a fresh session-bound member grant and plays three
authenticated pieces from Stream through the API relay. Promotion requires
audible output across piece boundaries for this run, candidate and commit.
Synthetic upgrade and rollback tests cannot authorize it.

The job checks the split again before changing traffic. Missing, failed or stale
proof (over 60 seconds old) fails the run and triggers recovery. Stream and the
API stay deployed. During the probe, a cancellation signal interrupts the shell's
wait and asks the probe's process group to stop, with a one-second grace period
before forced termination. Recovery runs once even if the shell receives further
cancellation signals. It reads deployment status up to three times and requests
restoration up to twice. Each write follows a fresh check for this run's exact
version IDs and 90/10 weights. Each status call has 1 second and each restore
call has 2 seconds, with up to 0.25 seconds extra per call to terminate the process.
The job reports 100% on the previous version only if a status read after a
restore attempt shows that configuration, even if the write response was lost.

The workflow-level `nntune-production` group allows one production deploy run
at a time, and `cancel-in-progress: false` keeps a new run from interrupting
recovery. Cloudflare's deployment API has no documented conditional write.
A dashboard, API or CLI change made after the last split check can be
overwritten by the restore. A post-restore read shows the current configuration
and can miss an external change that the restore already overwrote. Coordinate
with other operators and wait for the deployment run to finish before changing
production web traffic outside the workflow.

A hard runner stop can interrupt or prevent cleanup. Slow Cloudflare responses
can also leave the split in place or the outcome of a restore unknown. If
recovery is unconfirmed, check the active deployment and its history in
Cloudflare and resolve any remaining split before retrying. The next protected
deploy requires one version at 100%.

Each protected build snapshots its own immutable chunks, engine files and
engine manifests under the commit SHA, run ID and attempt. The Worker tag
holds the commit SHA. The version message holds the SHA-256 digest of the
complete file checksum list followed by the run ID and attempt. The next deploy requires
an exact cache hit, that independent digest and every nonempty file intact,
including the current and previous engines. Only immutable assets carry forward.
The first switch from off has no protected snapshot to restore.

GitHub drops a cache entry that nothing has read for seven days. The next deploy
then stops before migrations, and so does every later one, fixes included. To
recover, set the variable to `off` and redeploy, then set it back and redeploy:
the first needs no snapshot and the second stores a new one.

Before reverting to a commit without protocol negotiation, set the variable to
`off` and let that deploy finish. Open tabs then move to the ordinary player at
their next start. An older API refuses the `protocol` field with `400`, so after
a revert alone their protected starts fail until they reload.

To turn it off at once, unset the variable or set it to `false` or `off` and redeploy: the API var
is not rendered, the Worker defaults to off, and the piece route and `client_pub` starts answer as
unknown routes, and the pages lose the WebAssembly token. Plays already started finish on their own
grants; the `/v1/plays/media` player is never affected.

## Ripping detector (log-only)

Migration `0103` adds `play_signals`. Recording is off until a reauthenticated administrator sends
`PUT /v1/admin/settings/ripping_detector` with `{"value":1}`; `{"value":0}` stops it at once. On, each range request
on the browser media relay upserts one row per play (start time, requests, seeks, pauses, network number) beside the
Stream fetch, bounded at 500 ms. Each isolate reads the setting once a minute, so switching on takes up to a minute and
switching off stops writes at once; while off the relay adds no query per request. That once-a-minute read also deletes
rows older than 30 days, up to 100 at a time, so retention needs no timer. TWO Music's service
lane never uses the relay and service accounts are skipped by the write.

`GET /v1/admin/ripping-suspects` reads the last seven days, adds the audio each play delivered from the ledger, and
lists members with the pattern each shows. It changes nothing on any account. Rules, thresholds and the rules that are
recorded but not built: [ripping detector](security/ripping-detector.md).

## LRCLIB lyrics takedown

Verify the [approved clean database and production Hyperdrive target](#planetscale-postgres).
Apply migration `0074` and deploy the API through the normal production
deploy. Lyrics are on for every member from then on: with no `lyrics_enabled`
row the API reads it as on. To switch them off, a reauthenticated administrator sends
`PUT /v1/admin/settings/lyrics_enabled` with `{"value":0}`. Every read then answers
`404 lyrics_disabled`, which is distinct from `404 lyrics_not_found` (no lyric for that track),
and `GET /v1/search/lyrics` finds nothing. `{"value":1}` switches them back on.

On a removal request, block the track first. Reauthenticate as an administrator
and send a `PUT` to
`/v1/admin/tracks/{track_id}/lyrics/takedown` from the same-origin browser session.
With private listening on, use the published track id of each publication: a
recording MBID does not block a private publication.
Send `{"requesting_org":"Example Rights Holder","requested_at_ms":1796426880000}`
with the request date in Unix milliseconds. Include `lrclib_id` as a positive
integer when known. Record only the organisation name. The API records when
it acted, blocks any matching cached provider IDs and purges their lyrics,
including their rows in `track_lyrics_index` (migration `0090`), the table behind lyrics search.
Keep the track ID and request reference, then verify `404 lyrics_removed`
as a member while lyrics are enabled.

Reply within two business days. Route formal legal letters, litigation threats
and licensing demands to MausBot after blocking the track.
