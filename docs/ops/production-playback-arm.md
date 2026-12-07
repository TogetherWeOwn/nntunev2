# Production private playback arm

Private playback uses the protected
[feature-arm workflow](../../.github/workflows/production-feature-arm.yml),
dispatched one phase at a time from main, like the ingest arm.

Set `PRIVATE_PLAYBACK_PRODUCTION_ENABLED=true`
and the four `PRIVATE_PLAYBACK_PRODUCTION_` UUIDv4 pins `ENVIRONMENT`,
`LIBRARY`, `S3_CONFIGURATION` and `ROOT_VERSION` in the production Environment.
Keep `PRODUCTION_PRIVATE_PLAYBACK_ROOT_KEY` (64 lowercase hex),
`PRODUCTION_PRIVATE_PLAYBACK_CUSTODY_SECRET`, `PRODUCTION_PLAY_GRANT_SECRET` and
`PRODUCTION_METER_SINK_SECRET` (each at least 32 characters and distinct) in
its protected secrets. Also keep `PRODUCTION_PRIVATE_LISTENING_COHORT` there:
the owner-only policy with a key-field `owner_user_id`, up to eight
`invite_ids` and a future `expires_at`. For `music-fixture-admit`, include
`library_scope` naming the playback pins, list the redeemed invite and keep
the cohort JSON to 1,024 bytes. `api-arm` reads this cohort and
`music-fixture-admit` checks it before writing. Playback stops at the cohort
deadline until a new arm.
Use an ownerless catalogue library for playback and a separate owner-bound
library for programmatic uploads. Establish the playback namespace with a
`NULL` owner under the protected database change for the same environment.
The arms share environment, configuration,
root version and media root key. Both Workers carry
`PRIVATE_PLAYBACK_CUSTODY_FINGERPRINT`, an HMAC keyed by the
root key over the other three secrets, so readback can prove they match.

1. `stream-arm` builds Stream at the exact SHA and deploys it with the
   read-only pair and the four custody secrets. The readback pins the build,
   `nntune-prod`, the endpoint and region, the configuration and root version,
   the API and `NNTP_POOL` bindings and the rendered custody fingerprint. Both Stream
   phases refuse while the API routes playback. Readback refuses a writer pair,
   an ingest secret, the cohort, a read observation or a leftover smoke expiry.
   `ci/production-stream-deploy.sh` refuses to activate with under 50 minutes
   of job time left. On any unconfirmed outcome it restores the prior version
   and requires it on three consecutive reads.
2. `api-arm` then refuses playback unless the serving Stream reads back armed
   at the same SHA with the same pins. The API receives the custody secrets,
   the cohort and the `STREAM` binding beside the ingest arm. It compares the
   rendered fingerprint with the serving Stream before deploying, and again in
   readback. Readback refuses any inherited Stream read pair.
3. To switch off, run `api-disarm` first, then `stream-disarm`. To rotate
   custody, run `api-disarm`, `stream-arm`, then `api-arm`. An API deploy
   without playback deletes any kept cohort, because an expired cohort would
   lock the owner out of Library. Other disarmed secrets stay inert, and Kofra
   objects are retained.

Before `stream-arm` deploys, `ci/production-kofra-probe.sh` proves the
production pairs against `nntune-prod`. The writer conditionally creates the
one fixed probe object, and a conflicting create must be refused. The
read-only pair must read it back with the same SHA-256. A key for the wrong
bucket, endpoint or region fails there, before any version changes.
The lane cannot open real media, because no owner upload is published to
Library yet. After the first published upload, the release operator proves an
authenticated playback open and a bounded range read on the apex before
treating playback as live.

Both arm phases first run `ci/production-kofra-probe.sh` with the writer and
reader that dispatch will deploy, so `api-arm` re-proves the writer it ships.

After the [Kofra staging A/B](private-staging-rearm.md) qualifies and release review
approves, set `PRIVATE_PLAYBACK_PRODUCTION_PIPELINED_FIRST_BYTE=true` in the production
Environment for both arm phases. Both verify the serving Stream selector. False,
unset or disarmed states require its absence. To return to serial, clear the
variable and run `api-disarm`, `stream-arm`, then `api-arm`.

If an API or Stream phase ends unfinished after recording its prior version,
whether it failed, was cancelled or timed out, a separate `recover` job runs
`ci/production-restore-prior.sh` after the phase job exits. GitHub's
cancellation cutoff therefore cannot stop it. It restores that version and
requires it on three consecutive reads. If it cannot confirm the prior
version, reconcile the Worker by hand before the next dispatch.

A first launch admitted on a staging receipt may never have deployed Stream.
Then `stream-arm` records the prior version as `absent`, and an unconfirmed
first deploy has nothing to restore. It stays inert, because `api-arm` refuses
playback until Stream reads back armed. Rerun `stream-arm` to replace it.

## Headless playback

[Headless playback](../playback-leases.md) lets an `ntk_` key start plays and
stream them from `https://stream.nntune.com`. It rides on `api-arm`, and only
when the production Environment variable
`HEADLESS_PLAYBACK_PRODUCTION_ENABLED=true` is set with both the ingest arm
(which installs the native REST keyring behind `/v1/credentials`) and the
playback arm (which installs `PLAY_GRANT_SECRET`). The rendered API config then
carries `HEADLESS_PLAYBACK = "1"` and
`STREAM_PUBLIC_ORIGIN = "https://stream.nntune.com"`. Any other value fails
the render, and an empty or `false` value leaves both unset. Readback requires
both vars exactly when the variable is `true`, and refuses them otherwise.
Preflight refuses the variable when it is set at repository or organization
scope. Before the deploy and again in readback, Cloudflare's domain inventory
must map `stream.nntune.com` only to the production `nntune-stream`, and no
Workers Route in the zone may cover its `/play/` path, because a route takes
precedence over a custom domain. The mapping must be enabled and belong to the
`nntune.com` zone that is scanned. The deploy step rechecks both right before
activation. Make no Workers Route or custom domain change on `nntune.com`
while a headless `api-arm` runs. A change made after the readback check is not
detected until the next arm, and grants already issued stay valid until they
expire. The
armed smoke also requires `GET https://stream.nntune.com/play/feature-arm-smoke`
without a grant to answer 401. That proves only that the origin is attached and
holds the grant secret, not that any track plays.

Production uses the [service-account grant path](../playback-leases.md#service-accounts-private-library)
for Kofra-only headless plays. Apply the production publication migration
through `app-migrate`. Use `music-fixture-scope` to create the pinned, ownerless
playback library. Both fixture database phases require a reviewed backup and
an admission naming the exact phase.

After the Stream arm and fulfilment writer grants, use `api-arm` with the keyring
and `MUSIC_P1_PRODUCTION_FIXTURE_ENABLED`. Keep headless playback and request
fulfilment off. Set `PRODUCTION_MUSIC_P1_FIXTURE_PLAN` with the owner, an expiry
within 30 minutes and two recording/release positions in fixture order. With a
fresh admin session, POST each committed CC0 FLAC to `/v1/admin/music-fixture/upload`.
Read back each job's `track`, `recording`, `object` and `media_version`. Set
`PRODUCTION_MUSIC_P1_ADMISSION` with those pins keyed by fixture filename under
`tracks`, plus `issuer`, `recipient` and `invite_id` for the redeemed invite.
Keep the same production Environment `PRODUCTION_PRIVATE_LISTENING_COHORT`
used for the fixture API arm. The admission checks its owner, invite list,
library scope and expiry before it writes either track.
Run `music-fixture-admit` to verify and admit both tracks atomically, then
withdraw database and fixture-admission custody.

Issue the key through `/v1/credentials` with a fresh session for the admitted
account. Remove the fixture selector and plan before the final headless
`api-arm`, then confirm both fixture bindings are absent. With the new key,
list tracks, read the fixture by recording MBID and start a fixed-window play.
Match a `206` range from its `stream_url` against the known fixture bytes.

To list tracks that request fulfilment has already published to the ownerless
library, run `music-fixture-admit` with `PRODUCTION_MUSIC_P1_ADMISSION` set to
`issuer`, `recipient`, `invite_id` and `library_tracks`: 1 to 64 distinct
catalogue track IDs. Each track must have a completed ingest job owned by the
issuer and a validated winner on the pinned configuration, root version and
`nntune-prod` locator. Its job ID and digest come from that publication. One
transaction admits every listed track, or none. A replay adds no rows; an
existing admission only moves forward to a newer publication of the same
track. This step only adds admissions; it never removes music, catalogue
rows or stored objects.

To roll back fixture access, revoke the issued key if present and run
`api-disarm`. Keep the `production-custody-check` Environment free of secrets.
If the custody probe refuses the run, remove any matching repository,
organization or custody-check Environment secret before retrying. Wait for any
issued play grants to expire before closing the rollback. The ownerless library,
fixture admission rows and service-account row persist. If the rows must be
undone, use the reviewed PlanetScale backup and rehearsed production restore
path after accounting for later writes.

The apex stays behind Access. A machine client needs both its `ntk_` key and a
Cloudflare Access service token included by its own `non_identity` policy on
the production Access application. One token and one policy per client, so
either can be revoked alone. The first-launch Access verifier
(`ci/production-first-launch.mjs`, used by the cutover and smoke-window phases)
still expects exactly the owner and release-smoke policies, so remove the
client policies before rerunning either phase and restore them afterwards.

`stream.nntune.com` is a Workers custom domain on `nntune-stream`, attached by
the operator outside the deploy lanes. After any Stream deploy, confirm it is
still attached. It has no Access application. Until `stream-arm` installs the
play-grant secret, the route answers 500 to any `/play/` request and serves
no bytes.

To switch headless playback off, clear the variable and run `api-arm` again,
or run `api-disarm`. Revoking a key in `/v1/credentials` stops that key's API
calls at once without a deploy, including grant renewals. A play grant already
issued stays valid until its own `expires_at`.
