# Catalogue artwork

1. Provision proxied DNS for `art-staging.nntune.com` outside app Access. Deploy with `ART_STAGING_ENABLED=true` and `HYPERDRIVE_ID_MB`.
2. Record the staged SHA and verify web, Subsonic, anonymous hits and misses, and app Access denial.
   Roll back by clearing `ART_STAGING_ENABLED` and redeploying.
3. Verify Commons attribution in each client before [production release](../CONTRIBUTING.md#production-releases).

For takedown, write a zero-byte R2 object with `blocked=1` at each
`art/v1/{release|release-group|artist}/{lowercase-mbid}/{size}` key, including linked copies and originals.
