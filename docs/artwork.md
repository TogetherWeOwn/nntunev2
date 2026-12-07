# Catalogue artwork

1. Staging serves public art from `https://stream-staging.nntune.com/v1/art/*`. The Stream custom domain already
   has proxied DNS and no Access application, and the API Worker route takes precedence over the custom domain on
   that path. The CI token can write Worker routes but not DNS, so no new hostname is needed. Arm it with
   `ART_STAGING_ENABLED=true` and `HYPERDRIVE_ID_MB`. If you detach that custom domain, disarm art first.
2. Record the staged SHA and verify web, Subsonic, anonymous hits and misses, and app Access denial.
   Roll back by clearing `ART_STAGING_ENABLED` and redeploying.
3. Verify Commons attribution in each client before [production release](../CONTRIBUTING.md#production-releases).

## Production MusicBrainz Worker

Use the protected `production-feature-arm` workflow on the reviewed main SHA.
Record the exact staging MusicBrainz Worker deploy and verify the dedicated
read-only production Hyperdrive before dispatching `mb-deploy`. The protected
production Environment supplies `PRODUCTION_MB_HYPERDRIVE_ID`,
`PRODUCTION_MB_BRANCH_ID`, `PRODUCTION_MB_DB_NAME=postgres`,
`PRODUCTION_MB_HYPERDRIVE_ORIGIN_CONNECTION_LIMIT=5`, and the protected CA pin.
Provide the verified origin and `nntune_mb_production_reader.<branch-id>` as
`PRODUCTION_MB_DB_HOST` and `PRODUCTION_MB_DB_LOGIN`. The replay owner verifies
the role's grants and connection budget before admission. Record successful
catalogue and artist-link reads against that reader in the release evidence.

The Worker serves privately with the production art bucket. The deploy checks
the current Worker version and bindings at 100% and verifies that the Worker
has no public route or custom domain. After a later unsuccessful deployment, the
workflow restores the prior version. For an unsuccessful first deployment with
no prior version, read back its private boundary and dispatch `mb-disarm` if
needed. Remove any API artwork or ingest MusicBrainz service binding before
disarm. Disarm removes the Worker bindings and retains cached objects. It refuses
an existing public route, an unapproved rollback database, or an inherited
snapshot selector. Reconcile those conditions before dispatching either phase.

The existing production API phases admit the verified `MB_DB` reader even
while artwork is off. To enable artwork, keep the production API's current
ingest and playback phase selected, set `ART_PRODUCTION_ENABLED=true` in the
protected Environment and pin `PRODUCTION_MB_WORKER_SHA` to the verified
private Worker build. The API deploy checks that build and the reader before
adding `ART_MB`. Provision proxied DNS for `art.nntune.com` with no origin
service and no Access policy. Use the separate protected `art-route` phase at
the serving API SHA to publish `https://art.nntune.com/v1/art/*`. The phase
verifies both Worker versions and the anonymous PNG placeholder with HEAD.
If the dedicated DNS record is unavailable, set `PRODUCTION_ART_PUBLIC_ORIGIN`
to `https://stream.nntune.com` before the API deploy and route phase. That
phase also verifies the Stream custom domain and preserves the playback path.

Keep the API deploy and `art-route` in the same release window. The API can
advertise links as soon as the deploy completes. Confirm the anonymous route
before handing back the release. If publication fails, run `art-unroute`,
then restore the prior API artwork state if the route cannot be confirmed.

Run `art-unroute` first when withdrawing artwork or clearing a route left by
an interrupted `art-route` run. It removes the API's exact artwork routes on
both allowed hosts. Then clear `ART_PRODUCTION_ENABLED` and redeploy the API
in its current ingest and playback phase to withdraw `ART_MB`. Keep the admitted `MB_DB` pin if
catalogue reads should continue. Route reconciliation preserves the apex and
playback routes.

For takedown, write a zero-byte R2 object with `blocked=1` at each
`art/v1/{release|release-group|artist}/{lowercase-mbid}/{size}` key, including linked copies and originals.
