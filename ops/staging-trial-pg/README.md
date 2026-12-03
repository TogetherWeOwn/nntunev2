# Stock PostgreSQL private trial target

Stage A qualifies this template on disposable PostgreSQL 18.6. The hosted
fixture uses Docker's internal DNS for two synthetic names and the local run
can resolve both names through loopback inside each disposable container.
Both runs use the same pinned image, server configuration and HBA rules.

```sh
python3 -B workers/api/tests/fixtures/test_private_trial_selfhost.py --loopback Qualification.test_catalog_and_continuity
```

The fixture requires the pinned image in the local Docker cache. It creates
two isolated Compose projects without publishing ports, uses only synthetic
logins and removes the projects, private keys and data directories on exit.
It reuses the private trial fixture's clean app migration replay through
the reviewed baseline (`0063` at introduction), verifies every replayed
checksum, and runs the same catalog predicate as the PlanetScale preflight.
An independent cluster with matching database and role OIDs and the same
fixture certificate isolates the system identifier check.

For a separately approved rollout, the Compose input directory is
`/srv/nntune-trial-pg`, with mode `0700` and a dedicated host UID and GID.
The template defaults to `24186:24186`. Supply a `passwd` entry mapping that
identity to `nntune_trial_bootstrap` for Unix peer authentication. Mount
`config`, `tls` and `init-password` separately from the data directory.
After successful initialization, empty `init-password` in place. The
image still opens the mounted file on each restart. Generate the CA and
server material with
`python3 -B ops/staging-trial-pg/create_tls.py <new-private-directory>`.
Keep the CA key outside every container mount. Use the CA for this one
instance and a single leaf. A rotation requires new pins and readback on
both routes. Monitor the database for a 5 GiB size alarm in the rollout.

`pins.example.json` shows the separate stock PostgreSQL pin shape. Read the
system identifier independently with `pg_controldata`. Pin both DNS names
and observed ports, the CA and leaf DER SHA-256 digests, and the database and
role OIDs before running checks. Use `null` for each runtime role OID until
that role is issued. SQL identity checks on both routes use the canonical
owner for `pg_control_system()`. Restrict execution of that routine in the
app database to bootstrap and owner during provisioning. The cleanup ACL
also grants it to the scoped cleanup login for cluster verification. The
executor and serving roles prove their own canonical SQL identity and
database and role OIDs. The operator checks the leaf pin in a separate TLS
handshake. Each operator libpq connection enforces the dedicated CA,
hostname, TLS 1.3 and SCRAM channel binding. The hosted cleanup transport
checks the CA, hostname and leaf on the TLS session used for PostgreSQL
authentication. The Worker reaches that session over the job-local
loopback listener and uses SCRAM without channel binding.

The stock ACL rehearsal transfers ownership of `postgres`, `template0`
and `template1` to the trial owner. It includes closed templates in its ACL
snapshot, removes their ambient grants during restriction and restores the
snapshot after trial roles retire.

## Isolated application login

Keep staging disarmed while preparing the application login. From the
independently pinned cluster and database, issue `nntune_trial_app` without
any memberships or elevated role attributes and with `LOGIN NOINHERIT`.
Keep its fresh password in protected custody. Record the new OID in
`role_oids.app`. Use the reviewed HBA file for the dedicated container and
check `pg_hba_file_rules` after reloading. A missing database `CONNECT`
grant denies the new role until ACL installation.

Render the approved grants with
`python3 -B .github/scripts/staging_trial_selfhost_app_acl.py <protected-pins> --install`.
Run that SQL with `psql -X -v ON_ERROR_STOP=1` through the dedicated
container's peer-authenticated `nntune_trial_bootstrap` socket. Render and
apply the same command without `--install` for the read-only ACL audit.
The transaction checks the cluster and database pins, expected role, ambient
access and synthetic-only user catalog. It refuses unexpected grants and
requires the exact column and sequence grants. Signup's reaper requires
table-level `DELETE` on `users`, so keep the catalog synthetic throughout
the trial. Use only email-bound `@example.test` invites and repeat the
read-only audit immediately before arming and after containment, before
withdrawing the app role. The migration ledger grants only
`SELECT (file, sha256)`. Subsonic credentials get column `SELECT`, mint
`INSERT` and the verify and revoke `UPDATE` columns, never `DELETE`. To roll
back only that grant, run `REVOKE ALL ON public.subsonic_credentials FROM
nntune_trial_app;` in the same bootstrap transaction shape, then audit with
the previous revision.

Verify the new role over the pinned TLS route and complete the
[disarmed Hyperdrive probe](../../docs/ops/private-staging-trial.md#stage-c2-hyperdrive-origin-connection)
before using the login for the journey. Include its original OID and
Hyperdrive binding in the stock target's disposal record. Follow the
[stock withdrawal gate](../../docs/ops/private-staging-trial-recovery.md#confirm-containment-and-stock-target-withdrawal)
and verify the role is absent before restoring any ambient database grants.

## Isolated cleanup login

Use `nntune_trial_cleanup` only for the protected fixture cleanup runner.
Issue it with `LOGIN NOINHERIT`, no role memberships, and a separate password
in protected custody. Record the independently verified role OID with the
original stock cluster pins for cleanup and withdrawal.

On the dedicated container's bootstrap peer socket, use
`psql -X -v ON_ERROR_STOP=1` to apply the reviewed SQL rendered by
`python3 -B .github/scripts/staging_trial_selfhost_cleanup_acl.py <protected-pins> <cleanup-role-oid> --install`.
Run the renderer without `--install` for an independent read-only ACL audit.
The audit requires synthetic users and synthetic-only stored invite email
addresses. Repeat it after containment before handing the login to the cleanup
runner. The source lock grant includes a verified trigger that rejects source
updates from the cleanup role. The role can delete fixture links and set the
winner retirement timestamp, so keep its credential scoped to this dedicated
catalog and the protected runner. The runner applies the fixture and retention
checks before making those writes. Verify the effective role and cross-database
denial on the selected TLS path. Pair the role qualification with a qualified
[runner transport and two-key S3 credential](../../docs/ops/private-staging-trial.md#protected-cleanup-dispatch).

## Rollout qualification

Stage B reruns the merged commit with fresh disposables. Stage C0 checks
account capacity, scoped authority and combined Tunnel/Access and origin
TLS support before any write. The Tunnel/Access documentation omits an
explicit origin port. The origin TLS documentation describes a custom CA
and `verify-full` with a separate invocation. C0 must establish that the
combined configuration works with both controls intact. Stage A does not
establish that capability or admit a live target. [Tunnel/Access documentation](https://developers.cloudflare.com/hyperdrive/configuration/connect-to-private-database/) · [Origin TLS documentation](https://developers.cloudflare.com/hyperdrive/configuration/tls-ssl-certificates-for-hyperdrive/)
