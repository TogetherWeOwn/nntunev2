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

For takedown, write a zero-byte R2 object with `blocked=1` at each
`art/v1/{release|release-group|artist}/{lowercase-mbid}/{size}` key, including linked copies and originals.
