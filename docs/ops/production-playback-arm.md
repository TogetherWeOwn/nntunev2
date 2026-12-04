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
`invite_ids`, a future `expires_at` and an optional `library_scope` naming the
playback pins. Playback stops at that deadline until a new arm. When ingest
is armed too, its policy must use the same environment, library,
configuration and root version, and its media root must equal the playback
root key, so ingested objects play. Only the arm phases read these values.
Both Workers carry `PRIVATE_PLAYBACK_CUSTODY_FINGERPRINT`, an HMAC keyed by the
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

Keep `PRIVATE_PLAYBACK_PRODUCTION_PIPELINED_FIRST_BYTE` unset until the
[Kofra staging A/B](private-staging-rearm.md) qualifies the pipelined read
and the production release review approves it. Set it to `true` in the
production Environment for both arm phases. The Stream deploy renders
`PRIVATE_PLAYBACK_PIPELINED_FIRST_BYTE = "true"`, and both phases verify
that binding on the serving Stream version. An unset, empty or `false`
value requires the binding to be absent, as does a Stream disarm. To return
to the serial read, clear the variable and run `api-disarm`, `stream-arm`,
then `api-arm`. Preflight rejects the variable at repository or organization
scope.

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

Keep the variable unset until native grants can serve tracks in private music
storage. Today a native grant streams only from the legacy R2 cache, and
production music is in Kofra storage. `/v1/credentials` and `ntk_` keys need
only the ingest arm, so keys can be issued while headless playback stays off.
Before treating headless playback as live, run the headless acceptance client
(`workers/api/tests/api_acceptance.py --require-stream`) against
`https://nntune.com` with the intended client's own key and Access token, on a
library track held only in Kofra storage. It must get a `206` range read whose
bytes match the known object.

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
