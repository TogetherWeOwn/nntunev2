# Catalogue artwork

Verify Commons attribution in each client before merging; the next deploy
ships everything on `main` ([Production deploys](ops.md#production-deploys)). A
flow that needs a live API first goes through a `preview:site`-labeled PR.

## How covers and artist images reach a page

Clients load only same-origin `/v1/art/{release|release-group|artist}/{mbid}/{250|500|1200}`
(the Stream host serves the same path). The API Worker answers it without a session or a
database connection: edge cache first, then the private MusicBrainz Worker, which reads
or fills the `nntunev2-art-prod` R2 cache. A cover comes from Cover Art Archive; an artist
image only from the Wikidata or Commons link MusicBrainz already carries, with its credit
at `/v1/artists/{mbid}/image?credit=1`. A confirmed "no image" and a failed lookup both
answer the placeholder; only the first is cached.

A release whose own edition has no Cover Art Archive front image shows its release
group's front image instead, found through the mirror's release-to-group link; only a
group without one shows the placeholder.

An album page shows the cover of the edition it displays, which is the edition it
plays. A card that lists albums (search, suggest, new releases, album charts, an
artist's "Appears on") and a saved album show that same cover, so the card and the page
it opens agree. The API picks the edition once per list with the page's own rule, from
what the caller can play, and sends its `/v1/releases/{release}/art` path; a saved album
keeps its stored `art_path` and is rewritten when the list is read. If that read fails,
the card keeps the group's front image. A library collection card shows the library
release's own cover.

## Switch

`ART_PRODUCTION_ENABLED` and `PRODUCTION_ART_PUBLIC_ORIGIN` are literals in the deploy
job's `env` in `deploy-production.yml`. Flipping artwork is a PR to that file; there is no
Environment variable or dispatch to set. While it is `true` every production deploy:

1. deploys the MusicBrainz Worker (`nntune-mb-production`, private, no route) from the
   dedicated read-only Hyperdrive `PRODUCTION_MB_HYPERDRIVE_ID`, ahead of the API;
2. renders `ART_ENABLED`, `ART_PUBLIC_ORIGIN` and the `ART_MB` service binding into the API;
3. routes `stream.nntune.com/v1/art/*` to the API and checks it answers an image.

Setting it `false` renders none of these, and the next deploy withdraws `ART_ENABLED`, `ART_PUBLIC_ORIGIN` and `ART_MB` (the live-var check allows exactly those two vars to go). The route on the Stream host stays until
`node ci/production-feature-arm.mjs art-route:off` removes it. A deploy does not roll back on its
own; fix forward or revert on `main`.

## Takedown

Write a zero-byte R2 object with `blocked=1` at each
`art/v1/{release|release-group|artist}/{lowercase-mbid}/{size}` key, including linked
copies and originals.
