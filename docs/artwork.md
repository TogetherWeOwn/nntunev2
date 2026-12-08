# Catalogue artwork

Verify Commons attribution in each client before merging; merging to `main`
deploys production ([Production deploys](ops.md#production-deploys)). A
flow that needs a live API first goes through a `preview:site`-labeled PR.

## Production MusicBrainz Worker

The production deploy job deploys the MusicBrainz Worker ahead of the API
whenever the Environment variable `ART_PRODUCTION_ENABLED` is `true` (it needs
the dedicated read-only production Hyperdrive, `PRODUCTION_MB_HYPERDRIVE_ID`);
there is no separate dispatch. The
production Environment supplies `PRODUCTION_MB_HYPERDRIVE_ID`,
`PRODUCTION_MB_BRANCH_ID`, `PRODUCTION_MB_DB_NAME=postgres`,
`PRODUCTION_MB_HYPERDRIVE_ORIGIN_CONNECTION_LIMIT=5`, and the protected CA pin.
Provide the verified origin and `nntune_mb_production_reader.<branch-id>` as
`PRODUCTION_MB_DB_HOST` and `PRODUCTION_MB_DB_LOGIN`. The replay owner verifies
the role's grants and connection budget before admission. Record successful
catalogue and artist-link reads against that reader in the release evidence.

The Worker serves privately with the production art bucket. The deploy checks
the current Worker version and bindings at 100% and verifies that the Worker
has no public route or custom domain. **`deploy-production.yml` has no
automatic rollback on an unsuccessful MB deploy** — fix forward or revert on
`main` like any other production deploy. Reconciling and disarming an
unsuccessful or unwanted MB deployment is a manual follow-up through
`ci/production-feature-arm.mjs mb-verify:off`; remove any API artwork or
ingest MusicBrainz service binding first. It refuses an existing public
route, an unapproved rollback database, or an inherited snapshot selector.
Reconcile those conditions before running it.

The existing production API phases admit the verified `MB_DB` reader even
while artwork is off. To enable artwork, keep the production API's current
ingest and playback phase selected, set `ART_PRODUCTION_ENABLED=true` in the
protected Environment and pin `PRODUCTION_MB_WORKER_SHA` to the verified
private Worker build. The API deploy checks that build and the reader before
adding `ART_MB`. Provision proxied DNS for `art.nntune.com` with no origin
service and no Access policy. With `PRODUCTION_ART_PUBLIC_ORIGIN` set to `https://stream.nntune.com`,
`deploy-production.yml` publishes `stream.nntune.com/v1/art/*` itself and
checks the placeholder image. For `https://art.nntune.com`, publish
`https://art.nntune.com/v1/art/*` manually at the serving API SHA
with `node ci/production-feature-arm.mjs art-route:arm`. It verifies both
Worker versions and the anonymous PNG placeholder with HEAD.
If the dedicated DNS record is unavailable, set `PRODUCTION_ART_PUBLIC_ORIGIN`
to `https://stream.nntune.com` before the API deploy and route step. That
step also verifies the Stream custom domain and preserves the playback path.

Keep the API deploy and the route step in the same release window. The API
can advertise links as soon as the deploy completes. Confirm the anonymous
route before handing back the release. If publication fails, run
`art-route:off`, then restore the prior API artwork state if the route
cannot be confirmed.

Run `art-route:off` first when withdrawing artwork or clearing a route left
by an interrupted arm. It removes the API's exact artwork routes on both
allowed hosts. Then clear `ART_PRODUCTION_ENABLED` and redeploy the API
in its current ingest and playback phase to withdraw `ART_MB`. Keep the admitted `MB_DB` pin if
catalogue reads should continue. Route reconciliation preserves the apex and
playback routes.

For takedown, write a zero-byte R2 object with `blocked=1` at each
`art/v1/{release|release-group|artist}/{lowercase-mbid}/{size}` key, including linked copies and originals.
