# Catalogue artwork

1. Staging serves public art from `https://stream-staging.nntune.com/v1/art/*`. The Stream custom domain already
   has proxied DNS and no Access application, and the API Worker route takes precedence over the custom domain on
   that path. The CI token can write Worker routes but not DNS, so no new hostname is needed. Arm it with
   `ART_STAGING_ENABLED=true` and `HYPERDRIVE_ID_MB`. If you detach that custom domain, disarm art first.
2. Record the staged SHA and verify web, Subsonic, anonymous hits and misses, and app Access denial.
   Roll back by clearing `ART_STAGING_ENABLED` and redeploying.
3. Verify Commons attribution in each client before [production release](../CONTRIBUTING.md#production-releases).

For takedown, write a zero-byte R2 object with `blocked=1` at each
`art/v1/{release|release-group|artist}/{lowercase-mbid}/{size}` key, including linked copies and originals.
