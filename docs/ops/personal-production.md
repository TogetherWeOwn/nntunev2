# Personal production release

The personal launch at `https://nntune.com` starts with owner sign-in, Library
and Subsonic authentication. The production database and Worker bindings stay
separate from staging. Private media playback and programmatic ingest require
their own storage and staging evidence.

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
| GitHub | The `production` Environment restricts dispatches to `main` and has no secrets. | Use distinct production credentials. Scope Cloudflare permissions to each protected writer and store exact release acceptance in the Environment. |

This topology uses the existing Cloudflare account and PlanetScale clusters.
Keep the reserved app database and the retired MusicBrainz Hyperdrive ID out
of deploy inputs. See the [database bootstrap procedure](../production-database-bootstrap.md)
and [binding inventory](../ops.md#hyperdrive-bindings).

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

Set `PRIVATE_PLAYBACK_PRODUCTION_ENABLED=false` for the owner sign-in launch.
To arm it after storage qualification, set it to `true` and provide
`PRIVATE_PLAYBACK_PRODUCTION_ENVIRONMENT`, `PRIVATE_PLAYBACK_PRODUCTION_LIBRARY`,
`PRIVATE_PLAYBACK_PRODUCTION_S3_CONFIGURATION`, `PRIVATE_PLAYBACK_PRODUCTION_S3_BUCKET`,
`PRIVATE_PLAYBACK_PRODUCTION_S3_ENDPOINT`, `PRIVATE_PLAYBACK_PRODUCTION_S3_REGION`
and `PRIVATE_PLAYBACK_PRODUCTION_ROOT_VERSION`. The API binds
`nntune-stream` when armed. Merge the output of the
`stream-playback-vars` renderer into the reviewed production Stream variables.
Set the storage reader credentials and media keys through the protected
Worker secret inputs. Prove exact object versions, custody and range playback
against the production storage configuration before enabling a music journey.

## Cut over and smoke the apex

Use the `edge` renderer for the DNS and route plan. The protected cutover must
read back the apex Access application with an exact owner-email Allow rule
before attaching routes or publishing the proxied apex record. Use a separate,
more-specific Access application for `/rest/*` with Bypass so Subsonic clients
can authenticate directly to NNTune. Cover the rest of the apex, including
`/v1/*`, with the owner Access application. The Subsonic bypass requires a
passing staging check of Subsonic authentication and denials. Verify missing,
invalid and revoked credentials are refused and that encoded and normalized
paths cannot bypass Access on browser API routes. Use a separate scoped service
token if the protected workflow needs health probes behind Access.

Keep the owner as the sole allowed human while creating the first app account.
Set `PRODUCTION_INVITES_REQUIRED=false` for this bounded owner bootstrap.
Promote that account using the [reviewed first-admin procedure](../ops.md#admin-bootstrap-owner-promotion),
then require invites and read back the final production configuration.

Pin Web and API build IDs, sign in as the owner, load Library, provision a
Subsonic credential and verify an authenticated `/rest/ping.view` with a native
client. Verify direct worker and anonymous browser requests are denied.
The switch-off removes the production API routes and native bypass and restores
the maintenance allocation under the protected release procedure. Preserve
the database and snapshot. Admission, Worker publication and DNS/Access
cutover need protected workflows before this procedure can run.
