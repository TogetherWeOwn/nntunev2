# Personal production release

The personal launch at `https://nntune.com` covers owner sign-in and Library.
Enable Subsonic authentication after its staging checks and release review.
The production database and Worker bindings stay
separate from staging. Private media playback, including Subsonic streaming,
and programmatic ingest require their own storage and staging evidence.

Use the [first private release handoff](../first-private-music-launch.md) for
the candidate SHA, exact-build staging checks, reviewed journey admission,
protected dispatch and 30-minute production watch.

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

The one-time qualification phases require a green first-attempt CI, the same
build serving in ordinary protected staging, and the closed trial bootstrap
record. Use them only to prepare the Access-protected apex with the Web
maintenance allocation. Application promotion still requires a private
staging receipt or the successful same-build production smoke artifact.

Prepare a disposable `nntunev2_production_smoke` logical database with the
candidate migrations and the synthetic fixture roles. Record its OID, verify
five distinct cache-disabled Hyperdrive bindings with the approved CA, and
seed only the synthetic owner, listener, outsider and the two fixture jobs.
Keep the off API on `nntunev2_production`. Seed the companion publication in
the synthetic scope and verify its admission before the measured upload.
Use the isolated versioned `nntune-prod-smoke` bucket behind the protected
paced origin. Qualify an abort at 65,536 bytes and a separate EOF for the
companion before enabling the smoke. Keep the bucket and its scoped
retirement key separate from the archive and staging.

Set `PRODUCTION_SMOKE_PREPARATION` in the protected production Environment
with the approved scope, deadline, five Hyperdrive IDs and per-Worker fixture
bindings. Run `smoke-prepare` to build and upload both versions and record
their UUIDs. The smoke custody secret pins the exact candidate, account,
scope, deadline, baseline and armed versions, synthetic sessions, companion
and observation IDs, database OID and the four media and digest keys. Pass
the same scope as the `smoke_scope` dispatch input. Keep the cutoff within
30 minutes. Use the same cutoff in the private cohort and both Worker arms.

Run `smoke` with `qualify_first_launch=true`. Stream arms first and API arms
last. The smoke checks owner publication, listener Library, access refusals,
the byte range from the new upload and the companion's cancel, EOF and
meter acceptance. Both Workers return to their resting versions before the
scoped cleanup credential removes fixture versions and the disposable DB.
The cleanup reads back object, multipart and database absence. Retain the
same protected custody through recovery and remove its credentials after
the readback. The short expiry cuts off stale arms if the runner loses
provider connectivity before disarm.

Use the successful run ID as `production_smoke_run_id` for promotion on the
same SHA. Missing or unsuccessful smoke evidence leaves release admission
closed. Storage stays off at rest until its separate rollout is qualified.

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
secrets. Use the names and formats in the
[API configuration reference](../../workers/api/wrangler.toml.example).
Validate delivery with a real owner sign-in before accepting the smoke.

### Storage

The `kofra-storage` renderer reads `KOFRA_S3_ENDPOINT`, `KOFRA_S3_REGION`
and `KOFRA_S3_BUCKET` from the protected `production` Environment. It expects
`https://s3.kofra.app`, region `auto` or `us-east-1`, and bucket `nntune-prod`.
Use path-style addressing for every request. Staging uses its own Environment
and the `nntune-staging` bucket.

Private playback and programmatic ingest are off by default. The `api` and
`stream` renderers select the production bucket when their protected arms are
set. `--kofra-secrets-file` writes a fresh restricted Wrangler input with the
API's read-write or Stream's read-only pair. Confirm the effective scopes and
remove the secret input after its individual deploy. Keep matching root and
custody configuration in protected Worker secrets.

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
the bound owner invitation during the protected schema phase. Promote that
account using the [reviewed first-admin procedure](../ops.md#admin-bootstrap-owner-promotion)
under its own release admission.

Pin Web and API build IDs, sign in as the owner and load Library. When
`PRODUCTION_SUBSONIC_ENABLED=true`, configure the dedicated pepper and the
owner's private-listening entitlement. Provision a Subsonic credential and
verify an authenticated `/rest/ping.view` with a native client. Verify direct Worker and anonymous
browser requests are denied.
First-launch recovery withdraws the apex address, restores the maintenance
allocation under the protected release procedure, and preserves the database
and snapshot. Native bypass belongs to the later Subsonic arm.
