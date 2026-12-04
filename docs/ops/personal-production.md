# Personal production release

The personal launch at `https://nntune.com` covers owner sign-in and Library.
Enable Subsonic authentication after its staging checks and release review.
The production database and Worker bindings stay
separate from staging. Private media playback, including Subsonic streaming,
and programmatic ingest require their own storage and staging evidence.

Use the [first private release handoff](../first-private-music-launch.md) for
the candidate SHA, exact-build staging checks, reviewed journey admission,
protected dispatch and 30-minute production watch.

## Public edge after owner enrollment

Release the app-session gate and invite enforcement first. Verify owner
enrollment and confirm that a production registration start with a synthetic
email and no invite returns HTTP 401 with `invalid_invite`. Inventory and
back up the zone’s Access apps and policies before the cutover.

Dispatch the protected Web promotion with `open_public_edge=true` for the
reviewed SHA. If that SHA needs an API rollout beforehand, use
`access_transition=true` for that API phase. Keep the existing protected
apex smoke pair available through acceptance. The Web workflow verifies both
app gates before opening the edge, attaches the `www` Web route and DNS,
removes the apex Access app, and runs the public smoke without credentials.
If acceptance fails during the change, the step recreates the captured
Access application and policies, removes the new `www` state and verifies
the restored boundary. The build remains on the verified app-session gate.

The regular Web promotion, feature-arm and scheduled public smoke run without
the Access pair. The staging Access applications stay on the staging hosts.
The TWO music bot uses its own `NNTUNE_API_KEY` (`ntk_`), with
`NNTUNE_API_BASE=https://nntune.com` and
`NNTUNE_STREAM_ORIGIN=https://stream.nntune.com`. Leave both
`NNTUNE_ACCESS_CLIENT_*` settings unset for the bot.

## Production inventory

| Surface | Readback before first release | Launch configuration |
|---|---|---|
| Cloudflare edge | The zone is active. The apex and `www` have no DNS records. The apex has no route, custom domain or Access application. | One proxied apex record, the Web catch-all and specific API routes. |
| Workers | Production Web, API and Stream have no deployed scripts. Staging and the Drop Box have their own Workers. | Seed the binding-free production maintenance Worker first. Bootstrap the API without routes or preview URLs. |
| App Postgres | The existing PS-5 cluster has the staging logical database. The reserved production Hyperdrive points at `postgres` with caching enabled. | Create an isolated logical database on the existing cluster through the protected database lane. Verify its empty baseline and provider snapshot before applying the reviewed schema. Point production Hyperdrive at the launch database with a scoped runtime role and caching disabled. |
| MusicBrainz | The replacement PS-5 has a read identity and a staging Hyperdrive. The direct TLS reader can select the ten mirror tables with no write privileges on them. | Reuse the CC0 origin through a dedicated verified read-only production Hyperdrive. Enable the optional API `MB_DB` binding only after checking split pool capacity, origin privileges and cache settings. |
| GitHub | The `production` Environment restricts dispatches to `main`. | Use distinct production credentials. Scope Cloudflare permissions to each protected writer and store exact release acceptance in the Environment. |

This topology uses the existing Cloudflare account and PlanetScale clusters.
Keep the reserved app database and the retired MusicBrainz Hyperdrive ID out
of deploy inputs. See the [database bootstrap procedure](../production-database-bootstrap.md)
and [binding inventory](../ops.md#hyperdrive-bindings).

### Protected MusicBrainz reader

Run the [reader provisioning workflow](../../.github/workflows/production-mb-reader.yml)
after the grant rollback rehearsal, exact-commit release review and writer handoff.
In the production Environment, pin `PRODUCTION_MB_READER_SHA`, the verified branch
ID and database OID, and `PRODUCTION_MB_READER_WINDOW_END` before the next replay
tick (Unix time). Load the mirror admin credentials, staging login, origin host
and Hyperdrive token with access to edit both pools.

Each uncached pool caps at five and the production role at six. Of the 22
required slots, ten remain for replay and direct operations after one extra
connection per pool. The workflow verifies the staging config before capping
it. It creates `nntune_mb_production_reader` with catalogue grants and read-only
transaction defaults, then verifies grants over `verify-full` TLS before creating
the production pool.

Use the summary's ID to verify the origin and `nntune_mb_production_reader.<branch-id>`
login in protected custody. Pin the ID, host, `postgres` database, login, branch ID
and cap for deployment. Recheck both staging readers and withdraw temporary custody.

After a failure, reconcile the role, configs and staging cap before dispatching
again. To roll back, remove the production binding through its protected deploy
and verify removal. Delete the new Hyperdrive and confirm its sessions drained.
Using the SQL issuer, revoke the ten table grants, schema usage and database
connection, then drop the role in the same transaction and verify its absence.
Restore the recorded staging cap if needed. Verify both readers and the timer.

## Protected first-launch phases

Use the [manual workflow](../../.github/workflows/production-first-launch.yml)
after release approval. Dispatch from protected main with the approved SHA and production phase.

1. Qualify the isolated staging maintenance Worker. [Seed production](../ops.md#production-seed-precondition-one-time) and pin its SHA, version, deployment and module bytes.
2. Bootstrap `nntunev2_production`. Verify the empty baseline and pre-schema snapshot. Keep the one-use owner invitation in private custody.
3. Record the migration SHA, provision scoped Hyperdrive and publish the unrouted API.
   - Verify the approved ISRG Root X1 certificate and its fingerprint in the
     production account. If it has no Hyperdrive association, use Cloudflare's
     [Bind mTLS Certificate API](https://developers.cloudflare.com/api/resources/hyperdrive/subresources/mtls/methods/bind/)
     with `enabled: true` and the approved certificate ID as `mtls_certificate_id`.
     Confirm the association reads `hyperdrive / active` before dispatching
     the Hyperdrive phase. The association can be active before any config
     references the CA.
   - Set `PRODUCTION_DB_CA_CERTIFICATE_ID` in the protected production
     Environment. Grant the Hyperdrive provisioning token Account SSL and
     Certificates Read for the CA and association readbacks. Provisioning
     requires the reviewed CA fingerprint and creates a cache-disabled
     `verify-full` configuration. API deployment and edge cutover recheck the
     TLS mode and CA ID.
4. Verify Access and record edge IDs. Clear `PRODUCTION_FIRST_LAUNCH_MODE` before Web promotion.
5. For a successor, withdraw the edge, requalify and pin `PRODUCTION_REPLACED_API_SHA`. Recover Web with the sealed intent and keep Access in force. After partial withdrawal, record the remaining route IDs and use `dns_id: null` if DNS is gone.

### First-launch smoke after staging closure

For a green exact candidate with enrolled Product and QA approval, use the protected `qualify-<phase>` acceptance mode and `qualify_first_launch=true`. Keep the apex on Access-protected Web maintenance. Prepare the separate `nntunev2_production_smoke` database, synthetic identities, five verified Hyperdrives and the companion admission. Use only the dedicated versioned `nntune-prod-smoke` bucket behind the paced origin.

For a qualified API successor before cutover, verify the existing migration
manifest and ledger against the successor before setting `PRODUCTION_MIGRATED_SHA`.
In the protected `qualify-api` phase, pin the unrouted predecessor's build,
deployment and version in `PRODUCTION_REPLACED_API_SHA`,
`PRODUCTION_REPLACED_API_DEPLOYMENT` and `PRODUCTION_REPLACED_API_VERSION`.
Clear those pins before the next phase.

Set `PRODUCTION_SMOKE_PREPARATION` and run `smoke-prepare` with the protected qualification mode. Pin the candidate, account, scope, cutoff, resting and uploaded versions, synthetic sessions, companion and observation IDs, database OID and four object keys in `PRODUCTION_SMOKE_CUSTODY`. Use the same cutoff in the private cohort and both arms. Issue the prepared activation promptly within 30 minutes and supply the matching `smoke_scope`.
The preparation plan carries bare SQL roles. Hyperdrive origin logins append
the branch suffix from the protected production runtime login and use the same
production database host. The generated Worker secrets retain the bare roles
for the SQL identity checks.

Both Workers are restored and their armed versions retired before removing fixtures and proving absence. Use the same-SHA successful run ID as `production_smoke_run_id` for promotion. Preserve recovery custody until cleanup is verified.

## Build and validate the Worker configuration

`python3 -I ci/production-launch-config.py api` renders the prebuilt API's
Wrangler JSON. Render it in the protected release job after reviewing the
launch database identity and verifying the cache gate against each requested
production Hyperdrive ID. Pass one `--verified-hyperdrive-id` for each checked
ID. The generated config has no public routes, workers.dev hostname, preview
URLs or build step. Query-string redaction is enabled because some native
clients send credential material in request parameters.

The protected job supplies `DEPLOY_SHA`, `PRODUCTION_API_HYPERDRIVE_ID`, and
optionally `PRODUCTION_MB_HYPERDRIVE_ID`. Keep session signing, vault,
mail delivery and the dedicated Subsonic pepper in protected production
secrets. The first-launch renderer pairs the initial vault key with
`VAULT_KEK_VERSION=1` for the resting API and its synthetic smoke versions.
Use the names and formats in the
[API configuration reference](../../workers/api/wrangler.toml.example).
Validate delivery with a real owner sign-in before accepting the smoke.

### Storage

The `kofra-storage` renderer reads `KOFRA_S3_ENDPOINT`, `KOFRA_S3_REGION`
and `KOFRA_S3_BUCKET` from the protected `production` Environment. It expects
`https://s3.kofra.app`, region `auto` or `us-east-1`, and bucket `nntune-prod`.
Use path-style addressing for every request. Staging uses its own Environment
and the `nntune-staging` bucket.

`nntune-prod` holds one deliberate non-member object,
`.nntune-launch-proof/kofra-probe-v1`. It is a 69-byte fixed text that the arm
probe creates once and then only re-reads, so no run adds another. Retain it
for the life of the bucket and delete it with the bucket.

Private playback and programmatic ingest are off by default. The `api` and
`stream` renderers select the production bucket when their protected arms are
set. `--kofra-secrets-file` writes a fresh restricted Wrangler input with the
API's read-write or Stream's read-only pair. Confirm the effective scopes and
remove the secret input after its individual deploy. Keep matching root and
custody configuration in protected Worker secrets.

The armed production ingest route connects only to `nntunev2_production` at
the pinned `PROGRAMMATIC_INGEST_DATABASE_OID`. It uses the dedicated logins
`nntune_ingest_session_auth_production` and
`nntune_ingest_session_writer_production`. Roles are cluster-wide, so the
staging logins never receive production access. The overlay composer grants
only to the production logins when given the production database and its
pinned OID. The verifier `scripts/programmatic_ingest_smoke.cjs` selects the apex with
`RANK158_TARGET=production` and admits only `nntune-prod`.

After the apex is live, arm ingest through the protected
[feature-arm workflow](../../.github/workflows/production-feature-arm.yml).
Dispatch one phase at a time from main. The production Environment's
`PRODUCTION_FEATURE_ARM_SHA` and `PRODUCTION_FEATURE_ARM_MODE` must match
that dispatch.

1. `ingest-database` installs the production overlay, the owner namespace and
   one `ingest:submit` credential row from `PRODUCTION_PROGRAMMATIC_INGEST_SEED`.
   It refuses if PUBLIC or a staging login can connect to the launch database.
   It then signs in as each dedicated login and checks its database, OID,
   attributes and narrow reach.
2. `ingest-hyperdrive` creates or verifies the two cache-disabled verify-full
   configurations. Each pool cap must sit below its login's connection limit,
   as the [Hyperdrive bindings](../ops.md#hyperdrive-bindings) rule sets out.
   Record them as `PRODUCTION_PROGRAMMATIC_INGEST_AUTH_DB_ID` and
   `PRODUCTION_PROGRAMMATIC_INGEST_WRITER_DB_ID`.
3. `api-arm` first rechecks both logins, the reviewed overlay receipt and the
   live credential row. The credential must be ingest-only, created in the
   past and inside the native lifetime ceiling. A read-only migrator check
   proves the namespace and credential share one owner. It then builds the
   exact SHA and deploys the API with the arm, both
   bindings and the ingest secrets: policy, media root, database OID, native
   pepper and the Kofra RW pair. It refuses to activate unless 50 minutes of
   the 90-minute job remain for deploy, checks and recovery. It reads back the serving version and checks
   for `401` from the apex create route through the Access service token.
   The arm also requires a `403` when
   `PRODUCTION_PROGRAMMATIC_INGEST_SMOKE_BEARER` names a library outside the
   policy. `api-disarm` verifies that the serving version has neither the ingest
   arm flag nor either ingest database binding. Its apex smoke checks Access
   denial and the exact build on `GET /healthz`. Each phase
   checks the serving deployment, not the Wrangler exit code. If the new state
   is not confirmed, it restores the recorded prior version and requires that
   version at 100% on three consecutive reads.

The custodian generates the bearer (`ntk_` followed by 43 base62 characters,
`A-Z`, `a-z` and `0-9`).
They compute `key_hmac` as HMAC-SHA256 over the bearer, keyed with the decoded
production pepper, and give the same credential ID, HMAC, namespace and pepper
version to `PRODUCTION_PROGRAMMATIC_INGEST_SEED` and
`PRODUCTION_PROGRAMMATIC_INGEST_POLICY`. Before deploying, the renderer
refuses a mismatch, and refuses a smoke bearer whose HMAC is not the policy's. The
bearer goes only to owner custody and the smoke secret. The pepper must be
canonical unpadded base64url of 32 to 256 bytes. It also enables the owner's
native REST credential endpoints, and it stays in place after disarm. That needs
its own release approval: `api-arm` requires `PRODUCTION_NATIVE_REST_KEYRING_SHA`
to equal the dispatched SHA. It also signs in again as both logins before it
deploys.

Before `ingest-database`, record a fresh provider snapshot. Before `api-arm`,
record the prior API version. The bearer expires within the native one-year
limit. Revoke it by setting `revoked_at` through the owner's credential
endpoints. Reissue it with a new seed and policy through the same phases. After
any database restore, disarm first, reconcile revoked credentials, and replace
the media root and its `root_version` before arming again.

This lane accepts an optional production MusicBrainz reader on either API
phase. Set the verified `PRODUCTION_MB_HYPERDRIVE_ID`, `PRODUCTION_MB_DB_NAME`
(`postgres`), `PRODUCTION_MB_BRANCH_ID`, and
`PRODUCTION_MB_HYPERDRIVE_ORIGIN_CONNECTION_LIMIT` (`5`) in the protected
production Environment. Supply the verified origin and the provisioned SQL
login `nntune_mb_production_reader.<branch-id>` as `PRODUCTION_MB_DB_HOST` and
`PRODUCTION_MB_DB_LOGIN` secrets. Admission checks the exact mirror branch,
dedicated origin, live uncached pool cap and verified TLS before the API deploy.
Readback verifies the serving build, exact `MB_DB` binding and live
Hyperdrive settings again. Verify authenticated catalogue reads after activation.
To withdraw the binding, clear the Hyperdrive
pin and redeploy the current API phase before revoking the login.
Removing the mirror pin leaves the phase's existing playback settings in effect.

This lane keeps Subsonic off; private playback follows
[its own arm order](production-playback-arm.md). Disarm leaves the
inert ingest secrets in place. Rotate the media root before any later rearm
that follows a database restore.

Require the exact staging application's conditional create, SHA-256 readback,
custody, authenticated digest pages and range playback before any storage arm.
The provider version is used when observed. Kofra objects are retained on
rollback. The owner-upload journey also needs a qualified publication caller
and the protected API and Stream deployment lanes.

## Cut over and smoke the apex

Use the `edge` renderer for the DNS and route plan. The protected cutover must
read back the apex Access application with an exact owner-email Allow rule
before attaching routes or publishing the proxied apex record. Use a separate,
more-specific Access application for `/rest/*` with Bypass so Subsonic clients
can authenticate directly to NNTune. Cover the rest of the apex, including
`/v1/*`, with the owner Access application. Supply the same explicit
`PRODUCTION_SUBSONIC_ENABLED` to the API and edge renderers. Set it to
`false` until the [Subsonic launch checks](../subsonic-client-smoke.md)
pass on staging and the production release review accepts the mount.
With `true`, the API mounts Subsonic and the edge plan includes its route
and Bypass. Verify missing, invalid and revoked credentials are refused
and that encoded and normalized paths cannot bypass Access on browser API routes.

Give the production Access application a Service Auth policy for a dedicated
smoke-only token. Store the pair as `PRODUCTION_ACCESS_CLIENT_ID` and
`PRODUCTION_ACCESS_CLIENT_SECRET` in the protected `production` Environment.
The Web workflow checks anonymous denial before upload. Its canary and final
probes check denial again, authenticate with the token and verify Web health.
The final smoke also requires the serving build SHA.

Keep the owner as the sole allowed human while creating the first app account.
The first-launch workflow keeps `PRODUCTION_INVITES_REQUIRED=true` and issues
the bound owner invitation during the protected schema phase. The protected
API deployment, including arm and disarm after cutover, binds the same mailbox
as `OWNER_BOOTSTRAP_EMAIL` using the `PRODUCTION_ACCESS_OWNER_EMAIL` secret. With no
admin in the database, enrollment consumes that issuerless invite, registers
the passkey and grants the owner the admin role in one transaction. If the owner
already registered without the bootstrap, use the
[reviewed first-admin procedure](../ops.md#admin-bootstrap-owner-promotion).
Keep Access in place until the live API is verified to require invites.

Pin Web and API build IDs, sign in as the owner and load Library. When
`PRODUCTION_SUBSONIC_ENABLED=true`, configure the dedicated pepper and the
owner's private-listening entitlement. Provision a Subsonic credential and
verify an authenticated `/rest/ping.view` with a native client. Verify direct Worker and anonymous
browser requests are denied.
First-launch recovery withdraws the apex address, restores the maintenance
allocation under the protected release procedure, and preserves the database
and snapshot. Native bypass belongs to the later Subsonic arm.
