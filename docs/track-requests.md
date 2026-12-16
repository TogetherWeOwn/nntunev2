# Missing-track requests

The fulfilment queue serves the configured admin owner.
With `REQUEST_FULFILMENT_PAID_MEMBERS = "1"` as well, paid members can request
under the policies below, and the queue admits their requests by demand
([ADR 0018](adr/0018-paid-member-request-fair-share.md)). Retry stays the owner's.

Members on an entitled paid plan, and the configured admin owner, can request a MusicBrainz
recording or release that has no audio yet. Admins work a deduplicated
queue. This is post-launch work: it is dormant until an operator switches
it on.

## Switch

The API Worker var `TRACK_REQUESTS_ENABLED` or `REQUEST_FULFILMENT_ENABLED`
must be exactly `"1"` (production sets the latter with the fulfilment arm),
and the `REQUEST_FULFILMENT_OWNER_ID` secret must name the owner. Any
other value, or no value, leaves every route below answering a normally
sized request with the plain unknown-path 404 before authentication or any
database read. A body over the shared body limit is refused before route
matching with `400 invalid_request`, so it never reaches that 404. Migration
`0066_track_requests.sql` only adds tables and seeds paid-tier defaults.
It changes no existing rows.

Switch-on order:

1. Apply `0066` through the normal migration procedure. It seeds every
   paid tier **disabled**, so switching on opens the routes to admins
   only.
2. Confirm the MusicBrainz mirror binding serves the target environment,
   then merge a reviewed PR that adds `TRACK_REQUESTS_ENABLED = "1"` to the
   production API's `[vars]` in `workers/api/wrangler.toml`. Never set it in
   the dashboard: the next deploy replaces dashboard vars.
3. Confirm `GET /v1/admin/plan-features` shows every paid tier
   `enabled: false`.
4. Enable tiers one by one with `PUT /v1/admin/plan-features/{plan}/track_requests`
   only after the licence gate below is met.

Licence gate: search, release view and request titles read the mirror's
core tables. ADR 0016 keeps a mirror fed by the filtered hourly Live Data
Feed under that feed's non-commercial licence. Before you enable any paid
tier, the target mirror must be built from the CC0 core exports (or a feed
with verified commercial coverage). Admin-only use, with every paid tier
disabled, is limited to the private non-commercial deployment that ADR 0016
covers.

Switch-off is a reviewed PR that removes that line again; the deploy it
triggers drops the var. Requests already stored stay in place and become
visible again when the var returns.

## Who may request

- Admins (`users.role = 'admin'`): always, with no monthly limit.
- Members: the live subscription must resolve to an entitled paid plan
  (`billing::resolve_effective_plan`), and that plan's `plan_features`
  row for `track_requests` must be enabled. The reserved `free` plan never
  qualifies.
- Each new request or joined request costs one unit of the plan's
  `monthly_quota` for the UTC calendar month. Asking again for a request
  you already support costs nothing. A missing quota counts as 0.

Seeded defaults: Plus 5, Pro 15 and Max 40 per month, all disabled until
an admin enables them. A spend re-resolves the caller's live plan and its
feature row inside the transaction, so a downgrade, lapse or admin edit
that lands mid-request governs it. Member reads re-check their own
requests for fulfilment at most four times a minute.

## Routes

Member routes require a cookie session, and mutations require the exact
Origin. A presented bearer gets the 404, except on create and the member
list, which also take a `requests:write` key
([service keys](#service-keys)).

Every cookie route, member and admin, read or write, requires the
`x-nntune-session-binding` header. The page gets it first from
`GET /v1/me/likes/session`; the summary and both admin reads also return
it as `session_binding`. A missing binding, or one from a session that was
since replaced, answers `412` before any rate slot, sweep or write. On admin
routes the `412` comes only after admin sign-in: anyone who is not a
signed-in admin gets the plain 404 first. A
navigation cannot send the header, so it cannot reach the queue read's
sweep. Member rows carry no `revision`.

| Route | Purpose |
|---|---|
| `GET /v1/me/track-requests` | Eligibility, this month's quota (`limit`, `used`, `remaining`, `resets_at`), the caller's requests and `session_binding`. Each request has `progress`: `queued`, `fetching`, `ready` or `not_found`, which never names the music source |
| `POST /v1/track-requests/search` `{query}` | Mirror releases by title or artist (3–100 characters with a 3-character alphanumeric run, 20 results, 2 s deadline) |
| `POST /v1/track-requests/release` `{mbid}` | One release and its tracklist. Each item has `available` (the caller can play it), the caller's own `request_id`/`request_status`, `supporting` (the caller backs an open request) and `open_request` (someone's open request can be joined) |
| `POST /v1/track-requests` `{kind, mbid, release_mbid?}` | Request a `recording` or `release`, or join its open request. Session-bound. A recording may name the release the member picked it on; the mirror must list it on that release, or the answer is 404. Each supporter keeps their own release, so joining never overwrites another member's edition. A 409 `conflict` "could not find this one" refuses, without charge, to join a request whose fetch failed or awaits review; a request waiting for its album (`not_on_source`) can still be joined |

Request outcomes:

- `201 created` or `200 joined`/`already_requested`.
- `409 conflict` when the caller can already play the target.
- `402 plan_limit_exceeded` when the quota is spent. The response carries
  `x-plan-limit: track_requests_month=<n>` and
  `x-plan-reset: next-utc-month`. Both headers are exposed to the
  configured web origin.
  The refusal names no date. The web client has two date sources: the
  page's inline spent-quota line uses the summary's `resets_at`, while the
  paywall dialog always uses the start of the next UTC month by the
  browser clock. They can differ when the browser clock is wrong, or across
  a month rollover when a summary read before midnight UTC still names the
  earlier reset.
- `403 forbidden` when the caller is not eligible.
- `409 account_deleting` on any member POST while the account is in
  deletion grace, even once ineligible. No rate slot is claimed.

Admin routes keep the non-enumerable admin posture:

| Route | Purpose |
|---|---|
| `GET /v1/admin/track-requests` | Queue: open first, most supported first (200 rows), each with its `revision`, and `session_binding` |
| `PUT /v1/admin/track-requests/{id}` `{status, expected_status, expected_revision}` | `open`, `fulfilled` or `declined`; audited as `track_request.status_changed`. Session-bound. `409 conflict` with nothing written when the current status is not `expected_status` or the revision is not `expected_revision` |
| `GET /v1/admin/plan-features` | Every plan's `track_requests` switch, quota and `revision`, with `session_binding` |
| `PUT /v1/admin/plan-features/{plan}/track_requests` `{enabled, monthly_quota, expected_revision}` | Edit one paid plan; quota 0–10000 per billing period, or `-1` for unlimited; audited as `plan_feature.changed`. Session-bound. `409 conflict` with nothing written when the revision is not `expected_revision` |
| `GET /v1/admin/track-request-usage/{user_id}` | One member's requests used, allowance (`limit: null` for admins and the owner) and quota period `[period_start, period_end)`. Session-bound. `422` for an unknown member, since admin pages read 404 as a lost session |

Admin writes carry the revision the page last saw. Every status change,
including the automatic fulfilment sweep, and every plan write bumps the
revision, so a stale tab gets `409 conflict` instead of undoing a newer
change.

### Service keys

`POST /v1/track-requests` and `GET /v1/me/track-requests` also answer an
`ntk_` key with the `requests:write` scope (ADR 0010). They run exactly as
for a cookie member, as the key's own user: the request counts against that
user's allowance and adds that user as a supporter of the target, even when
someone else's request is already open. Asking again is the same
`already_requested` no-op. A key needs no Origin or session binding, and the
list's `session_binding` is `null`. Poll a request by its `kind` and `mbid`:
`status` is `open`, `fulfilled` or `declined`, and `progress` is the member
stage.

Eligibility is the cookie rule, with one addition. A service account (a
`service_accounts` row) may file whatever the owner gate or paid mode. It
spends one unit per request like a member, against the API Worker var
`SERVICE_ACCOUNT_MONTHLY_REQUESTS` (Worker default 5000, `-1` unlimited, which the production deploy sets; a value
that is not a whole number from -1 to 1000000 reads as the default) in the
same quota window, with declined requests refunded. Calls stay limited to
20 creates a minute, and the fulfilment queue's source budget bounds the
work. A key on any other account follows the cookie rules, so
under the owner gate it gets the 404. Search, release and retry stay
cookie-only. Mint the key on the service account's session with
`requests:write`; keys minted before this scope existed lack it.

### Seed feeder route

`POST /v1/internal/track-requests` takes `{"kind", "mbid"}` like the owner's
request and files it as the configured owner in the same queue, so the same
cron fulfils it. It answers only to `Authorization: Bearer <REQUEST_SEED_KEY>`
(a Worker secret of at least 32 characters, from the production Environment
secret `PRODUCTION_REQUEST_SEED_KEY` when fulfilment is armed). With no key set
or a missing or wrong bearer it is the unknown-path 404. A repeat joins the
open request, and calls are limited to 30 a minute. `GET` on the same path, with the same key, lists the owner's newest requests with their stage and fulfilment, for the feeder. `POST /v1/internal/track-requests/retry` with `{id, expected_version}` (the `retry_version` that list shows) requeues a failed or parked request as the owner's retry button does. Revoke or rotate it by
setting the Environment secret to a new value and re-arming. Deleting it does not
clear the Worker secret, because Wrangler keeps secrets across deploys.

### Service-account keys

A service account has no browser session, so its key cannot come from
`POST /v1/credentials`. The same seed key (and the same 404 for anything
else) also serves `GET /v1/internal/service-credentials` (each service
account with its keys' ids, prefixes, scopes and revocation, never a
secret), `POST /v1/internal/service-credentials` (`{"user_id", "label"}`
issues a 365-day key with exactly `library:read`, `stream:read` and
`requests:write`; the secret is in that 201 body only) and
`POST /v1/internal/service-credentials/revoke` (`{"user_id", "id"}`). Issue and
revoke are audited under the owner. `scripts/service_key.py` drives them: it
writes the secret to a 0600 file and can pipe it to `wrangler secret put`,
and never prints it. Issue the new key, prove it, then revoke the old one.
The `live-play-probe` workflow (manual, `main` only, `production` Environment)
uses the same routes to issue a temporary bot key, time the bot's live-play
calls, and revoke it; a run that cannot revoke fails and names the key's label.
Each run, and a final step that runs even on cancel, also revokes any
`live-play-probe-*` key an earlier run left behind.

### Live requests

`POST /v1/live-requests` with `{"mbid"}` (a recording) is the bot's "play it
now": a service-account key with `requests:write` only; a member or session gets the
unknown-path 404 and a key without that scope 403. It answers `{"status":"available","track"}` when the
track is already playable for the account, or is published to the shared
library and so is admitted to the account on the spot (never fetched a second
time or charged), `{"status":"not_available"}` when
no source candidate is confirmed to be that recording or the shared library
holds it in a way the account cannot be given (nothing is fetched or
charged), and otherwise `{"status":"live","request_id","track"}` after
starting a fetch of the whole release the recording is confirmed on, first in
the queue. The source takes album jobs only at normal priority, and the
recording plays once its complete release is published, like any request. The
request is charged like any other (a repeat or a join costs what ADR 0018 says),
and the normal callback, pull and ingest finish it, so the next play comes from
the library. A source that is down gives 503 and the request it made is declined
and refunded.

## Fulfilment

An open request is fulfilled when a shared library ledger row (`library`
with a NULL owner) carries its release MBID or recording MBID, compared
case-insensitively. The admin queue lists open requests first, then by
number of requesters, then oldest first. Its read sweeps every open request and
reads the queue in the transaction that rechecks the admin. A member read
sweeps only that member's requests. The ingest write path is
unchanged. Admins can also fulfil or decline by hand. Reopening a request
refuses while another request for the same target is open.

A queued request of either kind brings in the whole release it is confirmed on,
a single or an EP included; a recording matched without a release waits for one.
Nothing new from that release is published until the delivered disc and track
list has every expected position, each with its own recording's ISRC, and every
file has downloaded and decoded as FLAC with a matching audio checksum. A short or
unconfirmed delivery waits as `not_on_source` and the request stays open. Tracks
already serving a position are kept, and one stored FLAC serves several releases
only when its bytes are identical, so differently tagged clean and explicit
copies stay separate.

Each track is stored in its own transaction, so fulfilment publishes it held:
its `catalogue_s3_sources.accepted_seq` is negated, and every playability read
requires `accepted_seq > 0`. When the last file of the release is stored, one
statement flips every held track of the job back, so the new tracks become
playable together and an interrupted publication leaves none of them playable.
A new reader of `catalogue_s3_sources` must keep the `accepted_seq > 0` filter.

The owner can supply a whole album by hand on the track requests admin page when the source
cannot (`request_fulfilment/manual_album.rs`). The owner names the intended
release, and each FLAC must carry that release and the recording MusicBrainz
lists at its own disc and track in its Vorbis tags (`MUSICBRAINZ_ALBUMID`,
`MUSICBRAINZ_TRACKID`, `DISCNUMBER`, `TRACKNUMBER`, as Ingest Companion writes
them), so a clean or explicit copy cannot fill the other edition. Uploads are
held like the source's. Completing the album refuses while any position is
missing, then releases every track in one step and moves each unfinished job
for the release, or for a recording on it, to `playable`, so every waiting
request is fulfilled and notified once on its own id. A job the source is still
delivering is left to finish. Only `REQUEST_FULFILMENT_OWNER_ID` may upload, the
sink refuses real audio unless `REQUEST_FULFILMENT_SOURCE_AUDIO=1`, and one
track body is capped at 64 MiB. Previews do not build this path.

When fulfilment releases a track, it also admits it to each service account
supporting an open request for that recording, under the private-listening
cohort's invite that account redeemed, so the bot can play it. This is best
effort inside the release transaction: if the writer's grants
(`scripts/request_fulfilment_grants.sql`) were not re-applied, the ingest still
succeeds and the track is simply not admitted.

### Ready requests play in full

Each edition of an album is its own page and plays only its own copies or
copies from outside the album, never another edition's. So a release request is
complete when each of its tracks has its own recording playable on the page of
the edition it names (another recording with the same title never counts), and a
recording request when the recording is playable anywhere.

The cron checks every ready request on its first run of each hour
(`request_fulfilment/ready_check.rs`). A release track that is not in the
library is queued as a `follow-up.recording.<mbid>` job: no request is mapped
to it, so nothing is charged, it yields the source slot to requested work, and
it shares the hourly job budget. A follow-up that cannot be fetched stays
`failed` with its reason and is not tried again. A job whose target the source
does not carry (reason `not_on_source`, shown to the owner as "Not available
yet" and to members as queued) is matched again after a week, and an owner
approval the source cannot deliver as a confirmed album waits the same way; `needs_review` is kept for a real doubt
between candidates.

Results are in the API Worker's logs, under one `trace_id` per run:

| `event` | Meaning |
| --- | --- |
| `api.ready_check.short` (error) | A request is short and some track has no recorded reason, including a recording that is in the library but not on the album page |
| `api.ready_check.explained` (warn) | Short, but every missing track has a job that says why |
| `api.ready_check.done` | The run's totals |
| `api.ready_check.failed` (error) | The run did not finish; `stage` says where |

## Data

- `plan_features`: per-plan feature switch and quota.
- `track_requests`: one row per request. A partial unique index allows
  only one `open` row per kind and MBID. Titles are CC0 MusicBrainz core
  data that the server copies from the mirror.
- `track_request_supporters`: who asked and when. Rows cascade with
  account deletion. A resolving admin's deletion only clears `resolved_by`.

## Source connection (fulfilment)

`workers/api/src/music_source_runtime.rs` builds the generic music-source
configuration only when the var `REQUEST_FULFILMENT_ENABLED` is exactly
`"1"`, then reads the Worker secrets `MUSIC_SOURCE_BASE_URL` and
`MUSIC_SOURCE_API_KEY`, never logging either. No caller uses it yet.

Production arms it only when the repository variable
`REQUEST_FULFILMENT_PRODUCTION_ENABLED` is exactly `true`: the next deploy
adds the var and both secrets from the `production` Environment, or fails.
Switch-off: unset the variable and redeploy, then revoke the key at the
source and delete both Worker secrets, which survive deploys.
