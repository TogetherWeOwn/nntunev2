# Catalogue artwork

Use `credit=1` on the member artist endpoint for Commons attribution. A public
miss names `/v1/art/placeholder` in `Content-Location`.

1. Provision proxied DNS for `art-staging.nntune.com` outside app Access. Use
   the protected staging deploy with `ART_STAGING_ENABLED=true` and `HYPERDRIVE_ID_MB`.
2. Record the staged SHA. Verify web and Subsonic artwork, anonymous image hits
   and misses, and app Access denial. Clear `ART_STAGING_ENABLED` and redeploy to roll back.
3. Use the [protected release process](../CONTRIBUTING.md#production-releases) after app launch.

For takedown, write a zero-byte R2 object with `blocked=1` at each
`art/v1/{release|release-group|artist}/{lowercase-mbid}/{size}` key, including linked copies and originals.
