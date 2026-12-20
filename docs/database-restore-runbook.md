# Database restore runbook and forward-fix-vs-restore policy

Staging-first, evidence-recorded procedure for a PlanetScale Postgres
database restore. Docs only: this runbook authorizes no restore by itself
and changes no code or migration.

## 2026-11-07 MB lifecycle notice

**MB restore/cutover steps below are unavailable until revalidated for the
replacement.** The former cluster and its Hyperdrive config were retired;
`HYPERDRIVE_ID_MB` is unset. Reported PS-5 replacement setup is not a completed
import or serving mirror. Historical references below to a ~100 GB target and
a config serving both environments do not describe current topology.

Use the [dated operations inventory](ops.md#planetscale-postgres) and
[ADR 0007 amendment](adr/0007-mb-mirror.md#2026-11-07-amendment-retirement-and-conditional-bounded-replacement).
Before any MB restore/cutover, revalidate the actual dataset size, backup
provenance/retention, target, grants and live consumers; retain the one-branch,
no-extra-replica and ≤$10/month all-in bounds. The generic new-target procedure
below is not permission to add an MB branch or spend. Validated import/readiness,
reviewed replacement binding/manifest/contract alignment and separate activation
acceptance must precede variable wiring.
Do not reuse a retired ID or infer current shared-reader impact. App restore
authority and the existing security/release gates are unchanged.

**Open question (2026-12-07):** this runbook's "staging-first" policy
predates the removal of the staging environment
([Production deploys](ops.md#production-deploys)); it has not been
reconciled with previews (ephemeral per-PR sites, not a standing restore
target). Get a qualified decision before treating a restore rehearsal here
as staging-equivalent evidence.

## 0. Scope and authority

- **In scope:** the app database (`nntunev2_staging` on cluster `nntunev2` /
  branch `main`) and the shared MB mirror (`postgres` on cluster
  `nntunev2-mb` / branch `main`). Current topology: `docs/ops.md`
  PlanetScale Postgres section and environments matrix.
- **Out of scope:** running an actual restore, touching migrations, deploys,
  live provider calls, secret use, new spend, key rotation. A restore that
  needs any of those is a separate authorized action, not covered by reading
  this page.
- **Authorization.** A restore executes only on an explicit written
  authorization naming environment, source point-in-time, and target, held
  by the Operator (host executor). The author of this runbook does not
  self-authorize. Required approvers before any step under §3 runs:
  Operator plus one second reviewer. Production restore additionally needs
  the gated production workflow — this runbook alone never authorizes prod
  writes, prod migration, or clean-launch-database creation (see
  `docs/ops.md` data-plane-guarded checklist).
- **Execution.** Only the Operator runs provider-side steps, from the
  authorized host path, using the existing secure wiring
  (`PLANETSCALE_MIGRATOR_URL_STAGING`, Hyperdrive bindings). No database
  URL, password, token, hostname, account ID, environment value, or
  personal login identity is printed, copied into a ticket, or committed.
  Evidence records carry the operational fields §6 requires (names, dates,
  query expressions, migration numbers, counts, cutover mechanism/time,
  version identifiers, commit SHAs, run URLs) and outcomes — and nothing
  sensitive (see the prohibited list in §6).
- **Claim boundary.** PlanetScale console/CLI behavior below is documented
  from this repository's host receipts, not from a live provider session in
  this workspace. Every platform fact this author could not verify against
  a live receipt is tagged **[UNVERIFIED — confirm in console]** at first
  use and collected in §7. Do not quote an untagged platform claim as
  verified.

## 1. Definitions (reconciled policy)

Three distinct operations. They are not interchangeable:

| Operation | What it does | Governing rule |
|---|---|---|
| **Redeploy rollback** | Re-serves a prior known-good build (web rerun; Worker redeploy/activation). Touches code only. | `docs/ops.md:649-650`: staging rollback is a redeploy, **never a data restore**. `docs/ops.md:702-707`: a Worker rollback restores Worker code only; **rollback is never a data restore**. |
| **Forward fix** | Repairs schema or data with a NEW migration / NEW write on top of current state. History is append-only. | `migrations/README.md:9`: migrations are forward-only — correct a deployed schema with a new migration, never by editing history. Enforced by `migrations_gate.py` `check_drift` (`applied-edited`, `applied-removed`). |
| **Data restore** | Replaces or re-seeds database contents from a backup, point-in-time (PITR) snapshot, or branch **[UNVERIFIED — confirm in console: exact PlanetScale Postgres restore primitive names and whether restore is in-place, branch-clone, or dump-reload]**. | This runbook only. A restore never rewrites migration history (§4). |

**Policy, in one paragraph:** the default response to a bad migration or
bad data is a forward fix (new migration, compensating write, and/or
redeploy rollback of the code). A data restore is reserved for
data-loss or data-corruption cases where forward repair cannot
reconstruct the data (see decision table). A restore never substitutes
for a redeploy rollback, and a redeploy rollback never substitutes for a
restore — `docs/ops.md:649-650` and `:702-707` forbid conflating them in
either direction. After any restore, schema convergence is still
forward-only (§4).

### Decision table

| Situation | Action |
|---|---|
| Bad deploy, data intact | Redeploy rollback per `docs/ops.md` staging checklist / Worker-lane evidence table. No restore. |
| Bad migration applied (wrong column, bad default), data recoverable in place | Forward fix: new migration correcting it (`migrations/README.md:9`). No restore. |
| Bad data written by app bug, rows reconstructable from logs/queues/sources | Forward fix: compensating write or re-ingest. No restore. |
| Data deleted, corrupted, or encrypted-badly with no reconstructable source (failed migration destroyed rows, operator error dropped objects, storage-level corruption) | Restore under this runbook, then forward-converge (§4). |
| MB mirror (`nntunev2-mb`) damaged or stale | Restore a backup together with a copy of the replay store at the same checkpoint, judge the pair before restarting as [replay](../containers/mb-import/README.md#live-data-feed-replay) describes, and keep the current pair to undo it. Without such a pair, re-import into a new database through the protected mirror steps and keep the old pair ([track titles](../containers/mb-import/README.md#track-titles-0105)). Replay refuses a backup or PITR restored without its store when its checkpoint differs from the current store's (`source_checkpoint_diverged` at `plan`, `checkpoint_diverged` in a run). It accepts and publishes a mirror one packet behind only while the store still holds that packet, and the gap can hide the same mismatches as a matching checkpoint, so the operator check still requires equal checkpoints. A matching checkpoint can hide a pair from opposite sides of a title release, `titles-clear` or link backfill. Replay may stop such a pair at its first cycle, at a later packet after `apply` succeeded, or never, and meanwhile lose titles or links, or keep or bring back backed-out titles, so judge every pair, its links included, as replay describes and stop where it says. |
| Unsure whether data is reconstructable | Treat as forward-fix lane first; open the restore authorization in parallel but do not execute §3 until reconstruction is ruled out in writing. |

## 2. Before anything: triage and freeze (no writes)

1. Declare the incident: environment (`staging` only, unless the gated
   prod path is invoked), database (`nntunev2_staging` vs MB `postgres`),
   first-seen time, symptom, suspected cause. Staging restores stay on
   staging; prod data is never touched from a staging authorization —
   except the MB lane (§3.6): the single shared `nntunev2-mb` config
   (`HYPERDRIVE_ID_MB`) serves both staging and prod MB reads
   (`docs/ops.md` PlanetScale Postgres section and environments matrix),
   so an MB cutover affects both readers together and needs an
   authorization naming both.
2. Stop the bleeding without destroying evidence: halt writers that touch
   the affected database (pause the owning deploy/import lane; do not
   delete configs, roles, or databases — decommissioning needs the
   data-retention gate per `docs/ops.md` UNDO blocks). Record what was
   paused, when, by whom.
3. Snapshot the present: record current branch/database, the applied
   migration head from the target database's authoritative
   per-database applied-migration record (not the `migrations/manifest.toml`
   highest number — the manifest is a repository file list, not per-database
   applied state), serving build SHAs (`GET /api/build` for web; Worker
   version records per `docs/ops.md` future-lanes table), and a read-only
   row-count/sample of the damage. Per `docs/adr/0002-data-model.md`
   the per-database migration runner and its applied-history record are
   an unimplemented prerequisite: until that runner/record lands, the
   applied head cannot be established authoritatively and §§3.4/5 are
   blocked. This snapshot is the baseline the post-restore verification
   (§5) diffs against.
4. Rule out forward fix in writing: state why a new migration or
   compensating write cannot reconstruct the data, with the row/sample
   evidence from step 3. If it can, close the restore lane and work the
   forward-fix lane.
5. Obtain the §0 authorization (environment, source point-in-time, target)
   and record it with approver names and date. No §3 step runs without it.

## 3. Restore step order (Operator executes)

> Each step records its evidence (§6) before the next begins. Abort and
> hold on any failed check; a failed check is never bypassed.

1. **Confirm source and retention.** Confirm the backup / PITR snapshot
   covering a point-in-time *before* the damage exists and its exact
   timestamp. Retention horizon, snapshot cadence, and PITR window for
   PlanetScale Postgres are **[UNVERIFIED — confirm in console: at time of
   writing no live retention receipt is on file; do not assume any RPO]**.
   If the needed point-in-time predates the oldest restorable snapshot,
   stop: the restore lane is closed, work forward reconstruction, and
   record the gap.
2. **Restore to a NEW target, never in place.** Restore the snapshot to a
   new database/branch (e.g. a restore branch or `*_restore_<date>`
   database on the same cluster) **[UNVERIFIED — confirm in console:
   exact PlanetScale Postgres restore-target primitive and naming rules]**.
   The live database keeps serving (or stays paused per §2) until cutover;
   in-place overwrite is forbidden because it destroys the §2 snapshot and
   removes the abort path.
3. **Verify the restored copy read-only.** Against the NEW target only,
   using the authorized read-only path: confirm the snapshot timestamp
   predates the damage, row counts/samples match the expected pre-damage
   state, and schema objects are present. Record date, database/branch and
   role labels, check expressions, and outcomes — never URLs or secrets
   (same reporting shape as the `docs/ops.md` MB grant follow-up).
4. **Forward-converge the schema (never rewrite history).** Diff the
   restored copy's applied-migration head (from the per-database
   applied-migration record, §2 step 3) against the live head. Re-apply
   only manifest entries whose `target` matches the restored database
   (`app` for `nntunev2_staging`, `mirror` for the MB `postgres`) that the
   snapshot predates, as NEW forward applications on the restored copy, in
   manifest order, through that database's own migrator role — never by
   editing, renumbering, or deleting migration files
   (`migrations/README.md:9`; `applied-edited` / `applied-removed` would
   fail the gate). Abort on any entry with a missing or mismatched target
   (the manifest interleaves targets — e.g. 0001/0014/0016/0017 are
   `mirror` — so unfiltered re-application would run mirror migrations
   against the app database and vice versa, which
   `docs/adr/0002-data-model.md` forbids). If the damage was caused by a
   bad migration, include its forward correction in this pass. Blocked
   until the per-database runner/record prerequisite (§2 step 3) lands.
5. **Verify app envelopes before cutover.** Reconcile read-only counts on the isolated target to the expected forward-converged snapshot.
   Record matched zero; never infer zero from an empty export. Use approved verifiers to open each envelope at its stored KEK version and seal-time context:
   `track_sources` ([offsite drill §4b, step 4](offsite-backup-runbook.md#4b-staging-leg--restore-into-an-isolated-environment))
   and retained admin originals (`ingest_originals`, `admin_ingest.rs`).
   Record counts and outcomes only (§6); hold on query or export errors, mismatches, or missing or failed verification.
   **Separately verify serving-key readiness, before or after purge.** Before repointing, use an approved check on the intended Worker build, environment, and key bindings to prove its runtime selects the expected current write version and that the loaded key matches the approved recovery keyring for that version.
   To prove the match, use the runtime key lookup to open a retained envelope already verified with that recovery key, or, if none uses the current version, a disposable test envelope sealed with that recovery key in isolation. Do not write the test envelope to the restored data or expose key material.
   Also use the runtime key lookup to open one retained envelope for each retained KEK version. An offline decrypt, a listed secret, or a successful load alone is not serving evidence: legacy mode loads only one version, and versioned mode discovers only `CURRENT ± 8` via `kek_set_from_lookup`.
   Record only the Worker build ID, environment label, current write version and key-match outcome, and open outcome per retained version (§6). Hold cutover if any check fails or lacks approved evidence, including the current write-key match on an empty restore.
   **Historical vault pass only.** After purge, mark this pass N/A; never restore purged rows or change shared keys. For a pre-purge vault,
   confirm the KEK versions the restored rows need are
   still provisioned, and run the re-wrap pass over restored rows BEFORE
   reopening writes so no row stays pinned to a retired version. The
   versioned KEK map (`VAULT_KEK_V<N>` per-version secrets +
   `VAULT_KEK_CURRENT` write-version var; `kek_set_from_lookup` in
   `workers/api/src/worker_entry.rs`, `Config::kek_by_version` in
   `workers/api/src/handlers.rs`, legacy single-key mode preserved) is
   implemented, so confirming the restored rows' versions are
   provisioned — re-provisioning a retired version's secret from the
   operator store when the discovery window covers it — is executable.
   That re-provisioning requires the serving Worker in versioned mode
   (`VAULT_KEK_CURRENT` + `VAULT_KEK_V<N>` secrets: legacy single-key
   mode serves exactly one version and cannot take a retired second one)
   with the retired version inside the `CURRENT ± 8` discovery window;
   outside the window the Worker never probes that secret and the rows
   stay fail-closed unreadable.
   The re-wrap runner core (`run_rewrap_pass` in
   `workers/api/src/rotation.rs`) and the `rotation_runs` record design
   have landed fixture-proven, but no scheduled trigger, production
   DDL, or Hyperdrive wiring exists yet
   (`docs/security/kek-rotation.md` §7 banner, §8 gate items): a
   pre-purge restore requiring forward re-wrap cannot use this fixture-only
   runner. Retired key material stays in the operator store until the
   retire-after date (latest of re-wrap-complete + one window, oldest
   restorable backup/PITR horizon expiry) — a restore never justifies
   deleting key material early.
6. **Cutover (authorized promotion, not a redeploy).** Only after steps
   3–5 are recorded green: repoint the serving Hyperdrive binding to the
   restored-and-converged target through the authorized host path —
   app database: `HYPERDRIVE_ID_STAGING` (`nntunev2-staging` config; prod
   `HYPERDRIVE_ID_PROD` stays reserved) — or promote/rename the restore
   branch per the provider primitive **[UNVERIFIED — confirm in console:
   whether PlanetScale Postgres cutover is branch-promote, rename, or
   connection-string repoint, and whether Hyperdrive caches the old
   origin]**. The `PLANETSCALE_MIGRATOR_URL_*` secret is migration wiring
   only, never a serving-traffic cutover mechanism. MB lane is different:
   there are no separate MB staging/prod configs — staging and prod MB
   reads share the single `nntunev2-mb` config (`HYPERDRIVE_ID_MB`,
   `docs/ops.md` PlanetScale Postgres section and environments matrix) —
   so an MB cutover switches both readers at once: it needs an
   authorization naming both staging and prod readers (a staging-only
   authorization is insufficient), and staging-first does not apply to MB
   until separate MB configs exist. App lane stays staging-first always;
   the prod app binding stays reserved until the gated production
   workflow runs. Never reuse credentials from a deleted branch (cf.
   `docs/ops.md` consolidation UNDO).
7. **Health and E2E.** Verify staging health, deployed-build identity
   (`GET /api/build` 40-hex match where applicable), and the same-run
   post-deploy E2E bar from the `docs/ops.md` staging checklist. For
   Workers, retain the per-Worker evidence rows (version, SHA, run URL,
   post-rollback health) — a green restore run without the serving-identity
   match is not acceptance.
8. **Retain the old target until the bake window passes.** Keep the
   pre-restore database/branch (and its §2 snapshot record) for at least
   one full verification window (staging bake ≥24h by analogy with the
   KEK rotation bake rule) before any deletion, and then only through the
   data-retention gate. Deletion is a separate authorized action. While a
   reference replacement holds the placement gate, keep the old target
   reachable for
   [the gate steps](track-requests.md#reopening-the-gate-after-a-restart-or-restore),
   and make its stop record before it is stopped or deleted.

## 4. Why a restore never breaks forward-only

A restore moves *data* back in time; it must not move *history* back.
`migrations_gate.py check_drift` compares repository migration files and
manifest entries against the base ref only (git `ls-tree`/`show`) and
fails on `applied-edited` (contents/target/checksum changed) or
`applied-removed` (migration missing) — it never reads database state, so
a green gate proves nothing about whether the restored database was
converged. Restoring a snapshot that predates migration N and then
continuing as if N never existed would leave the database behind the
repository history the gate enforces. The §3.4 forward-convergence pass
exists to prevent exactly that: the restored copy re-applies every
missing same-target migration forward, so `manifest.toml` stays strictly
increasing and checksums intact. Blocked until the per-database
runner/record prerequisite (§2 step 3) lands — there is currently no
authoritative applied record for the gate or this runbook to converge
against.
If the restored copy cannot converge forward (e.g. a later migration is
incompatible with older data), stop and escalate — do not edit the old
migration files to force convergence.

## 5. Post-restore verification (acceptance bar)

- Snapshot timestamp predates the damage; pre/post row counts and samples
  reconcile (expected losses/gaps listed explicitly, none hand-waved).
- Applied-migration head on the live target (per the per-database
  applied-migration record, §2 step 3) equals the pre-incident head plus
  any forward corrections; `migrations_gate.py` green on the head
  (repository-side check only — it does not prove database state, §4).
- Historical vault re-wrap verification (pre-purge app schema only;
  not applicable after purge, see §3.5): `SELECT count(*) FROM
  provider_vaults WHERE kek_version < <VAULT_KEK_CURRENT>` reads 0 twice
  (two consecutive passes, current = the `VAULT_KEK_CURRENT` write
  version), per the rotation invariant; retire-after date re-recorded
  against the restore date. For progress by version, the count-only
  grouped query in `docs/security/kek-rotation.md` §6 (no identifiers
  or ciphertext).
- Staging health green, `GET /api/build` matches the serving SHA where
  applicable, post-deploy E2E recorded with run URL.
- Old target retained; deletion gated, not yet executed.
- No reference replacement holds the placement gate, or it was reopened by
  [these steps](track-requests.md#reopening-the-gate-after-a-restart-or-restore),
  and the cutover target's pins are recorded as they say.

## 6. Evidence record (copy per incident)

| Field | Value |
|---|---|
| Date / environment / database | |
| Authorization (approvers, scope) | names + date only |
| Damage snapshot (§2.3: migration head, SHAs, row counts) | |
| Forward-fix ruled out because | |
| Source snapshot timestamp / retention check (§3.1) | |
| New restore target name (§3.2) | name only, no URL/secret |
| Read-only verification queries + outcomes (§3.3) | expressions + outcomes only |
| Forward-convergence list (migrations re-applied, §3.4) | numbers + manifest head |
| App envelope checks (§3.5) | counts and outcomes |
| Intended Worker serving-key check (§3.5) | build ID, environment label, current write version and key-match outcome, open outcome per retained version |
| Historical vault pass (§3.5) | vault counts ×2 or schema basis for N/A |
| Cutover record (binding repoint/promote, §3.6) | mechanism + time |
| Health + E2E run URLs (§3.7) | URLs to runs only |
| Old-target retention + deletion gate (§3.8) | |
| App primary pins and stop records ([gate steps](track-requests.md#reopening-the-gate-after-a-restart-or-restore)) | values per primary, provider stop confirmation, role labels only |
| Recovery access set up and withdrawn ([recovery access](track-requests.md#recovery-access)) | dates, database and role labels, write check outcome |
| Gate reopen ([step 4](track-requests.md#reopening-the-gate-after-a-restart-or-restore)) | hold values, the Operator's own step 1 and proof, outcome |

Store the completed record with the incident. Evidence records carry the
table's operational fields above (names, dates, query expressions,
migration numbers, counts, cutover mechanism/time, version identifiers,
commit SHAs, run URLs) — never account IDs, tokens, credentials,
database URLs, environment values, or personal login identities (same
prohibited set as `docs/ops.md:709-711`).

## 7. Unverifiable platform facts (must confirm per incident)

These are explicitly NOT claimed by this runbook. The Operator confirms
each from the live PlanetScale console/billing/receipt at restore time
and records the answers in the §6 record:

1. PlanetScale Postgres backup cadence, PITR window, retention horizon,
   and RPO for clusters `nntunev2` and `nntunev2-mb`.
2. The exact restore primitive (branch restore, PITR clone, dump/reload)
   and its target-naming rules.
3. Whether cutover is branch-promote, rename, or connection repoint, and
   any Hyperdrive/pool caching of the old origin.
4. Per-cluster storage/backup/egress metering for the restore month
   (`docs/cost-basis.md` carries formulas, not the incident's meter
   readings; $10 compute receipt excludes metered terms).
5. Connection/compute headroom on the shared PS-5 single-node app cluster
   during a restore (app staging/prod pools plus migrator/admin share one
   allowance per `docs/ops.md:368-370`; single-node is not HA).
6. MB mirror restore-vs-rebuild cost break-even at the incident's data
   size (restore may still lose to source rebuild for the ~100 GB import
   target).
