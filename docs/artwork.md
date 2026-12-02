# Catalogue artwork

With `ART_ENABLED=1`, authenticated members fill covers via
`/v1/releases/{mbid}/art` or `/v1/release-groups/{mbid}/art`, and
artist images via `/v1/artists/{mbid}/image`. Sizes are 250, 500 (default),
and 1200. Artist requests can use `credit=1` for Commons attribution.
Artist photos follow the mirror's Commons image or Wikidata relationships.
The current import allowlist omits both, so those artists receive the placeholder.

Catalogue URLs and image `Content-Location` headers are absolute HTTPS.
Public requests read only cached images and return a PNG placeholder on a miss.
Known misses on authenticated requests advertise the public `/v1/art/placeholder`.

## Activation and rollback

1. Provision proxied DNS for `art-staging.nntune.com` outside app Access.
   The protected staging deploy with `ART_STAGING_ENABLED=true` and
   `HYPERDRIVE_ID_MB` adds only the public `/v1/art/*` route.
2. Record the staged SHA and verify web, API and Subsonic artwork, credential-free
   image hits and misses, and app Access denial.
3. After Rank 168, use the [production release gates](../CONTRIBUTING.md#production-releases).
   In the protected deployment, set `ART_ENABLED=1` on API and MB, bind
   API's `ART_MB` to `nntune-mb-production`, and set the API's
   `ART_PUBLIC_ORIGIN=https://art.nntune.com`. Provision only the image
   route on the public hostname. Keep the mirror private. Verify the same
   HTTPS journey and the app Access denial, then observe errors for 30 minutes.
   Roll back by disabling the API flag and route, then disabling the mirror flag.

For takedown, write a zero-byte R2 object with `blocked=1` metadata at each
`art/v1/{release|release-group|artist}/{lowercase-mbid}/{size}` key, including
any linked copy and original. Previously fetched browser copies expire normally.
