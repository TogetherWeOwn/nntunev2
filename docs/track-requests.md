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
  you already support costs nothing, and a declined request gives its unit
  back. A missing quota counts as 0.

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

`GET /v1/me/likes/session` takes the header too, but there it is optional and names
an earlier session by its mark, the SHA-256 of the 32 bytes of its binding in base64url.
A browser keeps the mark and not the binding of a session that has left it. The answer
then adds `same_member`, `true` only if that session, ended or not, was this member's,
and `ended`, `true` only if nothing that it sent can still change who can open a
playlist. `DELETE /v1/me/likes/session` with the same header ends such a session. It
answers `404` for a session of someone else and for the current one.

A request to a playlist route may name its session with the header. If the cookie is of
another one by then, the answer is `412` and nothing changes.

`POST /v1/me/playlists/import/key` gives the key that locks playlists which are still
only in a browser. The body names their session by its mark as `sign_in`. Without
`nonce` the answer is a new `nonce` and `key` for anyone who is signed in. With a
`nonce` from before it is the same `key` again, and only for the member of that
session. Anyone else gets `403`. Keys come from the KEK whose version the `nonce`
starts with, so a retired KEK must stay in `prior_keks` as long as such playlists do.

`POST /v1/me/playlists/import` takes the binding as `session_binding` in its body,
next to `playlists`. A missing binding, or one of another session, answers `412` and
stores nothing. A page from before this sends none. It deletes what it could not send when
it signs someone in, or when `GET /api/library` answers `401`. So a refused import without a
binding also sets the cookie `__Host-nntune-old-page`. With that cookie, a request that has
no `x-nntune-session-binding` header gets `503` from the three routes that finish a sign-in,
before anything is used up, and `404` instead of `401` from `/api/library`. The web app of
now sends the header there, so a reload is all it takes. No date makes this safe to leave
out, because a page can stay open for any time. It goes out in the same deploy as the page
check below, which decides the order. In a browser that has the cookie, a web app from before
cannot finish a sign-in for as long as the API has this requirement.

A page from before this can still show the listener before, and nothing gives it away. It can ask
who is signed in and name that one, its Save and Hide name nobody, and a session from before
does not know who was in the browser. So the web app of now sends `x-nntune-page` with every
request, and a write that has a session cookie and no `x-nntune-page` answers `412` and
changes nothing. That starts with the first request to the new API. Every tab that was open
before has to be reloaded once, also in browsers where nobody else ever signed in. Until then
it can read, sign in and sign out. Requests with a bearer token are not affected.

An old page does not say any of this. Hide and Play next do nothing, Save says that it could
not make the playlist, and music stops at the end of the song without a message, because each
song starts with a write (`POST /v1/plays`). A reload that a cache answers with the old page
needs a second one. What an old page already stored for the next listener stays.

[Releases that old pages cannot write to](ops.md#releases-that-old-pages-cannot-write-to) has
the order of a release, what to check before it, and how to go back. The header is a promise
that the page acts only for the listener it shows, so do not add it to an older web app.

`POST /v1/me/library/import`, for saved albums and artists, works the same way, with
`session_binding` next to `items`. `PUT` and `DELETE` below `/v1/me/library/` can name the
binding in the header; one of another session answers `412`. `GET /v1/me/library` and the
import also return `session_binding`, so the page can tell whose items it got.

Hide, the account settings and the taste profile require the header on every change:
`PUT` and `DELETE` below `/v1/me/hidden/`, `PUT /v1/me/settings`, and `PUT` and `DELETE
/v1/me/taste-exclusions`. The binding comes from the `GET` of the same routes. A change without
it, or with one of another session, answers `412` and stores nothing.

The web app names the binding that it knew when the listener pressed. Each of the three keeps the
one of its own answer. A Hide that is pressed while a page reads the list for the first time waits
for that answer. If a read failed or gave no binding, the web app names the one that the library
data in this browser was last checked for, as long as nobody has signed in or out since. The
first likes session check can also identify the page. After a failed list read, an independent
likes check alone can reveal a switch but cannot authorize a change. If the page has no binding or likes check yet,
it asks alongside the first hidden list so a delayed failure cannot start a check for someone
else. A menu that just settled a switch can ask at the press. No change uses a check started
after the press. Before the page holds a session, a press can use only a library binding
already checked for the same generation. Even with a session, if nothing has been asked yet,
the cookie alone cannot tell who pressed. The page asks the listener to reload instead of
trusting a later read. It also leaves out the binding if another store’s first read is still
pending when a faster reply arrives and the listener presses. After a
`412` for another binding, every tab drops what it had for the earlier listener, as it does when
someone signs in in another tab. If there was none to name, the header is left out: an API from
before this stores the change, and this one refuses it. The page asks the listener to reload it. The
affected store also tries to reload its choices automatically unless a newer read has already
started. The next change can use the binding from the new answer.

| Route | Purpose |
|---|---|
| `GET /v1/me/track-requests` | Eligibility, this month's quota (`limit`, `used`, `remaining`, `resets_at`), the caller's requests and `session_binding`. Each request has `progress`: `queued`, `fetching`, `ready`, `incomplete` or `not_found`, which never names the music source. A ready album that the caller can't play in full also has `playable`, see [below](#ready-requests-play-in-full) |
| `POST /v1/track-requests/search` `{query}` | Mirror releases by title or artist (3–100 characters with a 3-character alphanumeric run, 20 results, 2 s deadline) |
| `POST /v1/track-requests/release` `{mbid}` | One release and its tracklist. Each item has `available` (the caller can play it), the caller's own `request_id`/`request_status`, `supporting` (the caller backs an open request) and `open_request` (someone's open request can be joined) |
| `POST /v1/track-requests` `{kind, mbid, release_mbid?}` | Request a `recording` or `release`, or join its open request. Session-bound. A recording may name the release the member picked it on; the mirror must list it on that release, or the answer is 404. Each supporter keeps their own release, so joining never overwrites another member's edition. A 409 `conflict` "could not find this one" refuses, without charge, to join a request whose fetch failed or awaits review; a request the source is asked about again each week (`not_on_source` or `album_tracklist_mismatch`) can still be joined |

Request outcomes:

- `201 created` or `200 joined`/`already_requested`.
- `409 conflict` when the caller can already play the target: a release only
  when each of its positions plays from a copy published under that release.
  A page opened before an album was published links to it from this answer.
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

Admin routes keep the non-enumerable admin posture. Each read below also
answers the plain 404 while the owner's own account is being deleted, or when
the API cannot check that:

| Route | Purpose |
|---|---|
| `GET /v1/admin/track-requests` | Queue: open first, most supported first (200 rows), each with its `revision`, and `session_binding`. An open song request lists in `wanted` each edition and position a supporter still waits for, once, without saying who or how many chose it. A null `release_mbid` means no edition was chosen, a null `place` that none was recorded, and a null `edition` that the mirror can't name it. `published` marks a choice whose music is already here, so only the fulfilment rule or an admin is left to act. `start_unconfirmed` marks a choice, or on the row itself an album request, whose one download was never confirmed. It is never asked for again, so an admin has to upload the album. No other failure is named. `reopened` marks a request only an admin can close |
| `PUT /v1/admin/track-requests/{id}` `{status, expected_status, expected_revision}` | `open`, `fulfilled` or `declined`; audited as `track_request.status_changed`. Session-bound. `409 conflict` with nothing written when the current status is not `expected_status` or the revision is not `expected_revision` |
| `GET /v1/admin/plan-features` | Every plan's `track_requests` switch, quota and `revision`, with `session_binding` |
| `PUT /v1/admin/plan-features/{plan}/track_requests` `{enabled, monthly_quota, expected_revision}` | Edit one paid plan; quota 0–10000 per billing period, or `-1` for unlimited; audited as `plan_feature.changed`. Session-bound. `409 conflict` with nothing written when the revision is not `expected_revision` |
| `GET /v1/admin/track-request-usage/{user_id}` | One member's requests used, allowance and quota period `[period_start, period_end)`. Session-bound. `422` for an unknown member, since admin pages read 404 as a lost session. `limit` is `null` for every admin, a member on a `-1` plan, and a service account while `SERVICE_ACCOUNT_MONTHLY_REQUESTS` is `-1`; other service accounts show that variable's value. An admin who is not the owner also reads `null`, although the owner gate refuses them the member routes |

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
open request, and calls are limited to 30 a minute. `GET` on the same path, with the same key, lists the owner's newest requests with their stage and fulfilment, for the feeder. `POST /v1/internal/track-requests/retry` with `{id, expected_version}` (the `retry_version` that list shows) requeues a failed or parked request as the owner's retry button does. Both answer `409 conflict` while another job works on the same song or album. Revoke or rotate it by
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
the library.

It also answers `live` when all source slots are taken. No fetch runs yet then: the
request keeps its charge and waits first in the queue, and the cron starts it when a
slot is free. When no fetch can start at all, it answers 503, and the request it
made is declined and refunded. That covers a source that is down, a missing
[record of source starts](ops.md#source-start-record-binding) and every other
reason why no start can open. A request that others made stays open. Joining one
costs a unit and is not refunded, and answers `live` also while that request waits.

While `PRIVATE_LISTENING_COHORT` is set, only an account in the cohort can start
a fetch. For a song that is not in the shared library, an account outside the
cohort, one whose invite was revoked, or any account once `expires_at` has passed
gets `{"status":"not_available"}`: nothing is fetched or charged.

## Fulfilment

Members who request the same recording share a request ID. Each keeps the
release they chose. A choice queues the whole release, and supporters of the
same choice share its work. The queue ranks outstanding choices by the number
of active supporters, oldest first on ties. A supporter gets one notice and
sees Ready when the selected recording is published on that release, at their
chosen position if given. The shared request stays open for the others.
Completing another release later preserves the first notice and its time.

The admin queue lists open requests first, then by number of requesters,
oldest first on ties. Its read checks every open request against the shared
library ledger in the transaction that rechecks the admin. A member read
checks only that member's requests. The ledger can settle an album or a
recording requested without a release. A request with any selected release
needs publication evidence for each selection, including when an admin tries
to mark it fulfilled by hand. Reopening a request
refuses while another request for the same target is open. A request reopened
while its audio is already here stays open until an admin resolves it: no sweep
or job fulfils, fetches or announces it again, and its members see it queued
rather than ready. Any other reopened request goes back in the queue.

While paid members are off, each five-minute tick admits up to 16 of the
owner's own open requests, oldest first. A request whose target already has an
unfinished job the owner cannot join, such as one parked in `needs_review`,
waits for that job without taking a place in the 16.

A queued request of either kind brings in the whole release it is confirmed on,
a single or an EP included; a recording matched without a release waits for one.
Nothing new from that release is published until the delivered disc and track
list has every expected position once and every file has downloaded and decoded
as FLAC with a matching audio checksum. ISRCs, or disc and track numbers when
codes are missing, partial or unknown, only nominate the files: codes, tags and
lengths travel with swapped audio. Whether the source delivered a file or the
owner uploaded it, it fills its position only when its exact decoded samples are
the reference recorded at that position of that release. A reference is an
original obtained through a channel independent of the source, such as a label's
master, which is checked against the listing and recorded without being
published (`request_fulfilment/reference.rs`). That channel is the private
`REQUEST_FULFILMENT_REFERENCES` secret: a JSON list of generated or CC0 masters,
each pinned by bytes and SHA-256 to the release, disc, track and recording a
maintainer established for it without any source, with an HTTPS URL to fetch it
from, its licence (`generated` or `CC0-1.0`) and where it came from. Before each
tick the cron fetches every master not yet recorded and refuses one whose bytes
differ from the pin or whose position the edition lists for another recording.
The recording must still occupy that position on replay and when the album
becomes playable. If a catalogue refresh changes it, the old approval stays
with its original recording. Missing or conflicting recording IDs leave the
position unapproved, even for identical samples. A new pin there alone is
refused as `fulfilment_reference_occupied`. To replace the obsolete reference,
pin the independently confirmed master with `withdraws`: the recording and
SHA-256 the obsolete one was pinned to. The cron records it like any master,
and only while every reference at that position is the one named and no
publication is in flight or catalogue change under way
(`fulfilment_reference_claimed` waits for the next tick). It checks again as
it writes, one write per position at a time. It closes the placement gate for
that write and reopens it only once the write has provably committed or
aborted, so neither can start meanwhile, even if a connection or the attempt
is lost. Each tick reopens a gate an earlier attempt left closed once the app
primary shows the import, even after a restart or restore, or shows the write
aborted under the start it began in. A write lost to a restart or restore
shows neither, so the gate stays closed, as it does for a publication claim,
until the Operator reopens it
([steps](#reopening-the-gate-after-a-restart-or-restore)). A write whose
transaction number a crash lost keeps it closed too, and the steps stop. A
reference recorded there meanwhile wins: the same pin counts as recorded, and
any other is `fulfilment_reference_occupied`. The obsolete reference stays recorded and
stops counting once its replacement is recorded. Nothing is deleted, and an
earlier build still sees both and leaves the position unapproved.
A plan with a malformed entry, or two entries at one position, records nothing.
The cron records references on its API login. The fulfilment writer never reads
the import tables: it delivers through the shared catalogue's
`request_fulfilment_references` and `request_fulfilment_decoded` views and the
four import entry points. Until both logins hold what they need, each cron logs
`fulfilment_imports_not_ready` and starts nothing. It marks a request that is at
its files as paused, so the wait spends none of its pull deadline: code that
ships before its grants delays fulfilment and fails no request. This includes
a reference view that predates the recording ID. Before reverting to a writer
that ignores recording IDs, pause imports, drain work and withdraw the import
grants. Leave imports off until recording checks are in place again.
A build from before one job per edition needs more: follow
[Going back to an older build](#going-back-to-an-older-build) first.
Each import records the acoustic fingerprint the core computes from its own
decode, as evidence only, and its version names how it was made: Chromaprint,
or band levels for audio Chromaprint cannot describe, such as a short
interlude or 1000 Hz audio. Audio shorter than one band-level window (a tenth
of its sample rate in whole frames) or below 177 Hz has no fingerprint and is
refused as `fulfilment_fingerprint_unavailable`, so its position has no
reference and its release waits. A publication never
becomes a reference, and references that disagree leave the position with none. Tags, a length, a code, a
fingerprint or an owner who listened never approve audio, so until a reference
exists the delivery waits as `not_on_source`, and a file the owner or another
job already holds there counts only as the exact audio it holds. Two recordings
of a release that share a title and close lengths never confirm it by tracklist
alone, so the request waits in `needs_review`. No route approves a candidate
there, and a request a member supports cannot be retried. It finishes once a
release that lists its recording plays whole, as below. A file whose samples
are another position's reference, whose length is not its position's, or whose
comments name another position, edition or recording fails as
`album_tracklist_mismatch`: a title, disc or track number,
MusicBrainz release or recording id, or an ISRC or barcode the mirror lists
elsewhere. A title fits a position when it is the recording's title, edition
labels aside, or word for word the title the edition prints there, labels
included. The printed title counts only while the mirror confirms its printed
titles, and never when it also names another recording on the release. Every
value of every comment counts on its own, so order and repeats hide nothing. A
value that does not read as its kind, such as `ISRC=XX` or a superscript track
number, and a comment block that does not read whole, hold the delivery as
`not_on_source`; a file without comments is judged by its samples alone. Release-track ids, album and artist names, and codes the mirror
does not list are not compared. Before the new tracks are released, each file's
proof is checked again against the current reference and the audio its ticket
stores; one that no longer holds releases nothing and the delivery waits as
`not_on_source`. A short, unconfirmed or ambiguous delivery waits as
`not_on_source` and the request stays open. A release request takes only files
that fill that release: another release of the same recordings, even one from
the same year that splits them across discs differently, fails as
`album_tracklist_mismatch`, and the request stays open. Like `not_on_source`,
the source is asked again a week later and its new files are judged afresh, so
a request a member also supports, which the owner cannot retry, still completes
once the source corrects it; the owner can retry their own sooner. Until then
the request waits as `not_on_source` does: members can join it and see it
queued, and the owner sees "Not available yet".
Both waits last only while a request on the job is still open: once the owner
has declined or fulfilled each, the source is not asked again, and reopening
one puts the job back in the weekly check.
A delivered file that is not a valid FLAC fails as `fulfilment_invalid_flac`,
and one whose comments or pictures don't read whole as
`fulfilment_unreadable_tags`, both for the owner to retry once the source has a
good copy.
Tracks already serving a position are kept. A new file is stored as a FLAC
without its tags or pictures, and one stored FLAC serves several releases only
when their decoded samples and format are exactly the same, so a retagged or
re-encoded copy reuses it while clean and explicit copies stay separate. Each
release keeps its own titles, order and cover.

Publishing also needs the API's own path to the placement gate, the
[`MB_PLACEMENT_DB` binding](ops.md#placement-coordinator-binding). Without it, or
while it reaches anything but the gate's writable primary, a whole delivery
waits with `fulfilment_placement_closed` and the owner's Complete returns 503.

New imports stay staged until the entire release can be published in one
transaction. Older jobs may already have held tracks with a negative
`catalogue_s3_sources.accepted_seq`. Readers require `accepted_seq > 0`.
Release verifies every position and makes the held and staged tracks visible
together. An interruption leaves previously playable copies alone.

An owner can supply a whole album for a waiting request or an unrequested
release through the admin album API. The client decodes each file and hashes
its samples in the layout of an import's `decoded_sha256`.
`POST /v1/admin/albums/identify` nominates positions whose references have
the same samples. The client ranks editions by how many positions the files
fill, counting each file and position once. A tie requires an explicit choice.
From a song request, up to eight editions its supporters still wait for are
listed even when no file matches them. The request never selects one.
The client compares tags with the listing, including its barcode and ISRCs.
Tags can flag a discrepancy for the owner but never place a file or prove it.
The upload must match the reference samples at the confirmed release, disc
and track. A different take or a missing reference leaves that position open.
A malformed comment or picture block fails as `fulfilment_invalid_flac` with
`tags: "unreadable"`. Preserve the original before repairing tags.

An album nobody requested needs only its
masters in the plan: the next cron records them. A position already holding its
reference takes the same audio again without storing anything. A held file that
is no longer its position's reference gives way to the proven one; a released
track is never replaced. Uploads start only while
`REQUEST_FULFILMENT_START_IMPORTS=1`. Completing the album refuses while any
position is missing or holds other audio, then releases every track in one step
and moves each unfinished job for the release, or for a recording on it, to
`playable`, including one the source is still delivering, one awaiting review
and one that failed. The proven files settle those jobs: no
source candidate is approved or fetched, and a declined request stays declined.
It then fulfils each open request for them that the cron's rule
(`REQUEST_FULFILMENT_PAID_MEMBERS`) serves, with a job or before its first one,
except a delivery reopened by hand. Only supporters whose choice arrived
receive a notice. Its
reply reads the requests back: those it fulfilled and those still open. It
names the open ones that are deliveries reopened by hand, which stay open until
an admin resolves them; the rest wait for the rule, such as one a member joined
while members are not served. Each cron fulfils,
and notifies once, every open request its rule serves whose job is already
playable, so that one is fulfilled by the first cron after members are served
again. Each cron also finishes a job held in review or failed, whoever published
its music: once the catalogue plays a release whole, every position the mirror
lists released with its own recording and proven by its reference, a job for
that release or for a recording it lists moves to `playable`. That fulfils its
open requests the rule serves and notifies each listener once. No candidate is
approved or fetched, and a request reopened by hand or declined stays as it is.
Only
`REQUEST_FULFILMENT_OWNER_ID` may upload, on a fresh session, the sink refuses
real audio unless `REQUEST_FULFILMENT_SOURCE_AUDIO=1`, and one track body is
capped at 64 MiB.

When fulfilment releases a track, it also admits it to each service account
supporting an open request for that recording and any specified release
and position, under the private-listening
cohort's invite that account redeemed, so the bot can play it. This is best
effort inside the release transaction: if the writer's grants
(`scripts/request_fulfilment_grants.sql`) were not re-applied, the ingest still
succeeds and the track is simply not admitted.

### Pausing new imports

The cron starts new imports only while the API Worker var
`REQUEST_FULFILMENT_START_IMPORTS` is exactly `"1"`. An unset value pauses new imports. Paused, the cron records no references and pulls no file. A
request that reaches its files waits there as `fulfilment_imports_paused`,
keeping its source slot and spending no attempt and none of its pull deadline.
Everything else runs: requests are matched and fetched, imports already stored
are released with their notices, and members keep asking and playing. Tracks a
paused request already published stay held until it resumes. Each paused cron
logs `request fulfilment new imports paused: tick ran <true|false>, <n>
releasing, <m> waiting to import`.

In production two `production` Environment variables control this. Both are
unset by default, so production imports nothing until someone opts in:

- `REQUEST_FULFILMENT_PRODUCTION_IMPORTS=true` gives the writer its import
  rights in the deploy's last step. A deploy without it withdraws them, and the
  cron then stops at `fulfilment_imports_not_ready` before it takes a request.
- `REQUEST_FULFILMENT_PRODUCTION_START_IMPORTS=true` renders the Worker var. It
  needs the import rights and the
  [placement coordinator](../containers/mb-import/README.md#publication-during-catalogue-changes).
  Without either, the deploy fails before Stream or the API changes. Unset or
  `false` pauses.

Opting in publishes only albums whose references are recorded. Any other album
is fetched, held as `not_on_source` and fetched again each week.

Any value other than `true`, `false` or unset fails the deploy at the same
point. Both are read only while fulfilment is on: its own switch set to `false`
[ends imports too](#source-connection-fulfilment), whatever these two say.

### Check for open claims before shutdown

Before a planned withdrawal of import rights or a planned fulfilment shutdown,
check that publication has finished. Either change stops the cron from
settling claims. A paused tick can report `0 releasing` while a completed
publication still has an open claim.

1. Pause new imports. Keep existing import rights, the placement coordinator,
   and the scheduled Worker available while claims settle. Pausing imports
   still allows new source jobs. If source calls must stop immediately, do
   not delay shutdown. Do not restart fulfilment to run this check.
2. Wait until more than one minute after the last publication. Confirm that
   a subsequent paused tick reports `tick ran true` and `0 releasing`.
3. With existing read access, run this check on the placement mirror primary
   immediately before the change.

   ```sql
   SELECT in_flight = 0 AND NOT offline AND writer IS NULL AND operation IS NULL
          AND NOT EXISTS (
              SELECT FROM public.nntune_placement_claims_v1
              WHERE retired_at IS NULL
          ) AS drained
   FROM public.nntune_placement_gate_v1
   WHERE singleton AND installed;
   ```

4. Proceed only if the query returns exactly one row with `drained = true`.
   If publication resumes, repeat the check after the next grace period
   and paused tick. If you cannot confirm the result, stop the planned change
   and contact the placement owner. Never clear a hold or retire claims by hand.

Keep stored audio and publication receipts in place for replay.

### Going back to an older build

Production goes back by reverting on `main` and then
[starting a deploy](ops.md#production-deploys). A merge alone deploys nothing. A
build from before one job per edition does not recognise these jobs. With
fulfilment on, it starts open requests again, even one whose start was never
confirmed or whose source job still runs. So switch fulfilment off before
reverting to such a build, and keep it off until this build is live again.

1. **Switch off.** Follow steps 1 and 2 of [switching fulfilment off](#switching-fulfilment-off).
   Keep the source key and both Worker secrets so jobs can resume.
2. **Verify it stopped.** Follow step 3 of [switching fulfilment off](#switching-fulfilment-off).
3. **Revert** the code and deploy it only after step 2, with the variable still `false`. Keep
   the `migrations/` files and their manifest entries: the deploy refuses a
   ledger that lists more than the manifest. Finished albums keep playing.
   Request routes answer 404 until fulfilment is back.
4. **Hold everything as it is.** Do not retry, edit or delete jobs, held
   uploads, publication receipts or the variable. Reopen the placement gate
   only by [its own steps](#reopening-the-gate-after-a-restart-or-restore). A
   start that was never confirmed may still be running at the source.
5. **Go forward.** Deploy this build with the variable still `false` and check
   that `/healthz` reports it. Only then repeat the check in step 1, set the
   same Environment variable to `true` and start another deploy. Each job carries on from
   the source job it recorded. A start that was never confirmed is not sent
   again: the owner uploads that album.

### Recovery access

A maintainer works the
[reopening steps](#reopening-the-gate-after-a-restart-or-restore) with two
read-only recovery roles and nothing else: `nntune_recovery_mirror` on the
mirror for step 1, and `nntune_recovery_reader` on each app primary for the
pins and step 2. Neither can change the gate or any table, and neither holds
a runtime, replay or owner right. Only the Operator reopens a hold (step 4).
A maintainer gets the roles on a login of their own, which the Operator
creates through the provider's role path with no other role, attribute or
grant **[UNVERIFIED — confirm in console: the PlanetScale Postgres role
primitive]**. Evidence records name the roles, never the login.

The Operator sets access up as the database owner through the authorized host
path, before any planned change to an app primary. Run the first block on the
mirror and the second on every app primary the steps may judge, each with
`psql -X -q -At -v ON_ERROR_STOP=1 -v login=<the maintainer's login>`. Either
block can run again, and the first takes away any other right the mirror role
has.

```sql
DO $$BEGIN
  IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'nntune_recovery_mirror') THEN
    CREATE ROLE nntune_recovery_mirror NOLOGIN;
  END IF;
  EXECUTE format('GRANT CONNECT ON DATABASE %I TO nntune_recovery_mirror', current_database());
END$$;
GRANT USAGE ON SCHEMA public TO nntune_recovery_mirror;
REVOKE ALL ON public.nntune_placement_gate_v1, public.nntune_placement_claims_v1 FROM nntune_recovery_mirror;
GRANT SELECT (singleton, writer, operation) ON public.nntune_placement_gate_v1 TO nntune_recovery_mirror;
GRANT nntune_recovery_mirror TO :"login" WITH INHERIT TRUE;
```

```sql
DO $$BEGIN
  IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'nntune_recovery_reader') THEN
    CREATE ROLE nntune_recovery_reader NOLOGIN;
  END IF;
  EXECUTE format('GRANT CONNECT ON DATABASE %I TO nntune_recovery_reader', current_database());
END$$;
GRANT USAGE ON SCHEMA public TO nntune_recovery_reader;
GRANT SELECT (import_id) ON public.flac_imports TO nntune_recovery_reader;
GRANT nntune_recovery_reader TO :"login" WITH INHERIT TRUE;
```

Then run this block with the same flags on the mirror and on each of those app
primaries. It lists each right the login has, including through `PUBLIC` or an
inherited role, to change a table or sequence, run a security definer function
or create objects, in every schema but the system catalogs. It must print no
row. Otherwise withdraw access and stop.

```sql
SELECT c.oid::regclass::text AS object, p.privilege
  FROM pg_class c, unnest(ARRAY['INSERT', 'UPDATE', 'DELETE', 'TRUNCATE']) AS p(privilege)
 WHERE c.relnamespace NOT IN ('pg_catalog'::regnamespace, 'information_schema'::regnamespace)
   AND CASE WHEN c.relkind = 'S'
              THEN p.privilege = 'UPDATE' AND has_sequence_privilege(:'login', c.oid, 'USAGE, UPDATE')
            WHEN c.relkind IN ('r', 'p', 'v', 'm', 'f')
              THEN has_table_privilege(:'login', c.oid, p.privilege)
                OR p.privilege IN ('INSERT', 'UPDATE') AND has_any_column_privilege(:'login', c.oid, p.privilege)
            ELSE false END
UNION ALL
SELECT f.oid::regprocedure::text, 'EXECUTE (security definer)'
  FROM pg_proc f
 WHERE f.pronamespace NOT IN ('pg_catalog'::regnamespace, 'information_schema'::regnamespace) AND f.prosecdef
   AND has_function_privilege(:'login', f.oid, 'EXECUTE')
UNION ALL
SELECT 'schema ' || n.nspname, 'CREATE' FROM pg_namespace n WHERE has_schema_privilege(:'login', n.oid, 'CREATE')
UNION ALL
SELECT 'database', 'CREATE' WHERE has_database_privilege(:'login', current_database(), 'CREATE');
```

Withdraw access when the incident closes. Run the first block below on the
mirror and the second on every app primary that has the role, then remove the
login through the provider's role path. Either block can run again.
Withdrawal leaves any hold in place, so the gate stays closed until access is
set up again and the steps reopen it.

```sql
DO $$BEGIN
  IF EXISTS (SELECT FROM pg_roles WHERE rolname = 'nntune_recovery_mirror') THEN
    REVOKE ALL ON public.nntune_placement_gate_v1, public.nntune_placement_claims_v1 FROM nntune_recovery_mirror;
    REVOKE ALL ON SCHEMA public FROM nntune_recovery_mirror;
    EXECUTE format('REVOKE ALL ON DATABASE %I FROM nntune_recovery_mirror', current_database());
    DROP ROLE nntune_recovery_mirror;
  END IF;
END$$;
```

```sql
DO $$BEGIN
  IF EXISTS (SELECT FROM pg_roles WHERE rolname = 'nntune_recovery_reader') THEN
    REVOKE ALL ON public.flac_imports FROM nntune_recovery_reader;
    REVOKE ALL ON SCHEMA public FROM nntune_recovery_reader;
    EXECUTE format('REVOKE ALL ON DATABASE %I FROM nntune_recovery_reader', current_database());
    DROP ROLE nntune_recovery_reader;
  END IF;
END$$;
```

### Reopening the gate after a restart or restore

A replacement's hold names its import as `writer` and, as `operation`, the
app transaction, primary start and incarnation that write it:
`reference:<transaction>:<start in microseconds>:<incarnation>`. Reopen a hold
only by these steps, whichever build runs. A code rollback never settles one:
earlier builds keep publications out until this build is back or the hold is
reopened here. Neither a missing import nor elapsed time proves the write
ended. Stop at any error, any other output or any doubt, and leave the gate
closed.

Run each block with `psql -X -q -At -v ON_ERROR_STOP=1`, passing its variables as
`-v name=value`.

**Pins.** At launch, and after each app cutover once no replacement holds the
gate, record the app primary's identity with app reader access, through the
authorized read-only path
([restore runbook](database-restore-runbook.md#3-restore-step-order-operator-executes)
step 3), never from a primary under suspicion. Keep every primary's pins in the
operations record. No row means a standby: stop.

```sql
SELECT (pg_control_system()).system_identifier AS system,
       ('x' || left(pg_walfile_name(pg_current_wal_lsn()), 8))::bit(32)::integer AS timeline,
       (SELECT oid FROM pg_database WHERE datname = current_database()) AS database
 WHERE NOT pg_is_in_recovery();
```

**Before a planned change.** Before a planned cutover, restart or stop of an
app primary, check that the operations record holds its pins. The Operator,
who makes the change, makes the primary's stop record (step 3) just before it
stops. Record both in the incident's
[evidence record](database-restore-runbook.md#6-evidence-record-copy-per-incident).
An unplanned change leaves no stop record, so step 3 stops unless step 2 can
still run on the server process that ran the write.

1. **Read the hold** on the authoritative mirror with mirror recovery
   access. Copy both values exactly. No row means no replacement holds the
   gate, and nothing here applies.

   ```sql
   SELECT writer, operation FROM public.nntune_placement_gate_v1
    WHERE singleton AND operation LIKE 'reference:%';
   ```

2. **Judge it** on the app primary the API's binding reaches now, through the
   authorized read-only path, with app reader access. Pass the step 1 values
   as `writer` and `operation`, and the pins as `system`, `timeline` and
   `database`.

   ```sql
   SELECT CASE
     WHEN pg_is_in_recovery() THEN 'standby'
     WHEN :'writer' !~ '^[0-9a-f]{8}-([0-9a-f]{4}-){3}[0-9a-f]{12}$'
       OR :'operation' !~ '^reference:[0-9]+:[0-9]+:[0-9a-f]{32}$' THEN 'unknown'
     WHEN EXISTS (SELECT FROM public.flac_imports WHERE import_id = :'writer'::uuid) THEN 'recorded'
     WHEN ((pg_control_system()).system_identifier,
           ('x' || left(pg_walfile_name(pg_current_wal_lsn()), 8))::bit(32)::integer,
           (SELECT oid FROM pg_database WHERE datname = current_database()))
          IS DISTINCT FROM (:'system'::bigint, :'timeline'::integer, :'database'::oid) THEN 'restored'
     WHEN split_part(:'operation', ':', 3)::bigint
          <> (extract(epoch FROM pg_postmaster_start_time()) * 1000000)::bigint THEN 'restarted'
     WHEN split_part(:'operation', ':', 4) <> current_setting('cluster_name') THEN 'unknown'
     ELSE CASE pg_xact_status(split_part(:'operation', ':', 2)::xid8)
       WHEN 'in progress' THEN 'running' WHEN 'aborted' THEN 'aborted' ELSE 'unknown' END
   END AS verdict;
   ```

   | Verdict | Meaning | Next |
   | --- | --- | --- |
   | `recorded` | The import committed in this history. | Wait for a tick to reopen it. |
   | `aborted` | The write aborted under the start it began in. | Wait for a tick to reopen it. |
   | `running` | The write is still open. | Wait, then judge again. |
   | `restarted` | Same pins, but another server process than the one that ran the write: a restart, or a copy of this primary. | Step 3. |
   | `restored` | Other pins: not the pinned primary. | Step 3. |
   | `standby` | Not a primary. | Stop. |
   | `unknown` | The hold or its write's outcome cannot be read here. | Stop. |

   If a tick passes and step 1 still shows the same hold after `recorded` or
   `aborted`, check the cron's route to the mirror instead of reopening.
   A crash the primary recovers from in place keeps its start. If the crash
   lost the write's transaction number, step 2 fails with `transaction ID
   <number> is in the future`. Stop there.

3. **Prove the write ended.** After `restarted` or `restored`, the server
   process that ran the write may still be running, and nothing on this
   primary shows whether it is. A copy can keep the pins and names of the
   primary it came from, and the provider's event history can leave a
   restore out, so neither proves anything. Reopen only on one of these
   proofs.

   | Proof | Next |
   | --- | --- |
   | Step 2 on another primary, with that primary's pins, reads `recorded` or `aborted`. | Step 4. |
   | Step 2 there reads `running`. | Wait, then judge again there. |
   | A stop record names the pinned system and the hold's start. | Step 4. |
   | None of these. | Stop. |

   Step 2 reads `aborted` or `running` only on the server process that ran
   the write. The Operator, who stops and restarts app primaries, makes each
   one's stop record: run this block on it just before, and record the output
   with the provider's confirmation that the stop completed. Only a record the
   Operator made counts. A record that lacks either value or the confirmation
   proves nothing, and so does one with another start.

   ```sql
   SELECT (pg_control_system()).system_identifier AS system,
          (extract(epoch FROM pg_postmaster_start_time()) * 1000000)::bigint AS start
    WHERE NOT pg_is_in_recovery();
   ```

   Without a proof, leave the gate closed. What is missing is step 2 on the
   server process that began at the hold's start (`operation` field 3), or
   that process's stop record. Never cut back to that other primary afterwards.

4. **Reopen.** Only the Operator reopens, as the database owner through the
   authorized host path, under the incident's authorization
   ([restore runbook](database-restore-runbook.md#0-scope-and-authority)).
   A maintainer's hold values, verdicts and records are a request, not
   evidence. The Operator repeats step 1 and stops unless it reads the same
   values. It then proves the write ended itself: step 2 on the primary the
   proof names, with that primary's pins from the operations record, reads
   `recorded` or `aborted`, or a stop record the Operator made names the
   pinned system and the hold's start. Without that, stop. Otherwise run this
   block on the mirror with the values the Operator read. It must print
   `reopened` once. No row means the hold changed, another owner holds the
   gate or a claim is open: start again at step 1.

   ```sql
   UPDATE public.nntune_placement_gate_v1 SET writer = NULL, operation = NULL
    WHERE singleton AND writer = :'writer' AND operation = :'operation'
      AND operation LIKE 'reference:%' AND in_flight = 0
      AND NOT EXISTS (SELECT FROM public.nntune_placement_claims_v1 WHERE retired_at IS NULL)
   RETURNING 'reopened';
   ```

5. **Confirm.** The next tick records the replacement once, and a later one
   records nothing. Step 1 then returns no row, and repeating the steps
   changes nothing. After a cutover, record the new primary's pins.

### Ready requests play in full

Each edition of an album is its own page and plays only copies published under
that release, each at the disc and track it was published for. A copy on another
edition never counts, not even for the same recording. So a release request is
complete when every position of the release it names has such a copy, and a
recording request when the recording plays on the chosen release. Only a request
without a release accepts a playable copy anywhere. A song with the same title
does not stand in for another: an album can have both a stereo and a mono version.
The request list and the hourly check use this same rule (`AlbumPage::unplayable`).

For a ready release that the member can't play in full, the list says what is
still coming. The stored status stays unchanged.

| `progress` | Meaning |
| --- | --- |
| `queued`, `fetching` | A job works on a missing song or on the edition, or a failed follow-up will be tried again, or the hourly check has yet to queue one |
| `incomplete` | Nothing more is planned but the weekly look for what the source lacks. Also when the list can't read the album or its jobs |

`playable` says whether the member can play any song of the album, on this
edition or another. The web app then links the row to `/album/<requested release>`.
That page shows the requested edition and lists the others. If the requested one
has no track list, the page shows the edition that plays most. `playable` is also
`true` when the list can't tell, for example because the edition has no track list. The check
goes by the owner's copies, so a song that only this member can't play is
`incomplete`. What's new lists only albums that play in full.

On the hour, the cron calls the API through the `READY_CHECK` service binding
so the check runs beside the databases. Only that binding sets the
`ready_check` context property. The check uses the hour to rotate the release
list so repeated timeouts do not always skip the same releases
(`request_fulfilment/ready_check.rs`).

It still checks fulfilled requests and playable jobs while the album is held
back. If a song missing from the page is in the library, but not on that edition or
not at that disc and track,
one `follow-up.release.<mbid>` job fetches the requested release. The worker
rejects a different edition with `album_tracklist_mismatch`. A track missing
from the library gets a `follow-up.recording.<mbid>` job. Neither follow-up adds
a supporter or charges a request. Both yield the source slot to requested work
and share the hourly job budget with member jobs. New follow-ups, retries and
weekly rechecks together take at most half of it, rounded down, in any hour. At
a budget of 1 they take the slot only while no request that can be admitted is
waiting. While paid members are off, only the owner's own requests count as
waiting. Half is a limit, not a guarantee: while members keep asking for the
whole budget, follow-ups can wait until demand drops (ADR 0018). Follow-ups are
queued release by release, so a run that stops early keeps what it queued.
A follow-up that failed because the source was down or throttled
(`source_unavailable`, `source_throttled`) is queued again after an hour, then
after twice as long each time, at most seven times. Any other failure stays
`failed` with its reason. While `REQUEST_FULFILMENT_ENABLED` is not `1` the
check still reports but queues nothing. A job whose target the source
does not carry (reason `not_on_source`, shown to the owner as "Not available
yet" and to members as queued) is matched again after a week. So is one whose
delivery fell short of what was asked: a different disc and track list, codes
that name no listed position, a job for another item, or files without the
requested recording (`album_tracklist_mismatch`,
`fulfilment_occurrence_unconfirmed`, `source_job_mismatch`,
`target_file_missing`). An owner approval the source cannot deliver as a
confirmed album waits the same way. For a follow-up the ready check gives due
weekly retries 15 seconds, oldest first, before the 120-second scan. The scan
uses the remaining follow-up slots, and the rest stay due for a later hour.
`needs_review` is kept for a real doubt between candidates.

Results are in the API Worker's logs, under one `trace_id` per run:

| `event` | Meaning |
| --- | --- |
| `api.ready_check.short` (error) | A request is short and some track has no recorded reason, including a recording that is in the library but not on the album page |
| `api.ready_check.explained` (warn) | Short, but every missing track has a job that says why |
| `api.ready_check.skipped` (error) | One release, or the recordings together, could not be checked; `stage` says why and the run goes on |
| `api.ready_check.done` | The run's totals |
| `api.ready_check.failed` (error) | `stage` says where the check failed. Compare `checked` and `skipped` with `ready`, which is null until the list loads |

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
`MUSIC_SOURCE_API_KEY`, never logging either. The fulfilment worker uses this configuration for the source connection.

Production renders fulfilment on when the resolved
`REQUEST_FULFILMENT_PRODUCTION_ENABLED` is exactly `true`. Set the variable in
the `production` Environment. The deployed API Worker holds the music-source
secrets.
Pausing live fulfilment requires an exact `false` in the workflow and
confirmation of the same value from the GitHub API for the `production`
Environment. That deploy removes the catalogue writer and placement coordinator
bindings and the vars `REQUEST_FULFILMENT_ENABLED`,
`REQUEST_FULFILMENT_SOURCE_AUDIO`, `REQUEST_FULFILMENT_START_IMPORTS`,
`MUSIC_SOURCE_MAX_CONCURRENT_JOBS` and
`SERVICE_ACCOUNT_MONTHLY_REQUESTS`. The cron stays while
`PRODUCTION_SOURCE_RECORD_HYPERDRIVE_ID` is set, because only a scheduled run
can close starts that are still open. The music-P1 fixture shares the writer and
`REQUEST_FULFILMENT_SOURCE_AUDIO`, so both stay while it is on. The fixture
cannot be on together with fulfilment, so this matters only when the same deploy
switches it on. The config also leaves out the 300-second CPU limit; which limit
the live Worker then runs under is unverified.

While fulfilment is live, `ci/production_worker_state.py` fails the deploy, and
fulfilment stays on, when the switch arrives empty, when the Environment
lookup fails or disagrees, when the config is only partly off, or when any other
live var would go.

Keep the variable in the Environment only. The API deploy step reads the switch
after the runner declares the `production` Environment. A repository or
organization copy can affect the rendered configuration. The deploy guard also
reads the Environment directly before accepting a pause.
[GitHub configuration variable precedence](https://docs.github.com/en/actions/reference/workflows-and-actions/variables#configuration-variable-precedence)

### Switching fulfilment off

While fulfilment is off, every request route answers 404. So do the bot's
`POST /v1/live-requests` and the
[service-account key routes](#service-account-keys) that list, issue and revoke.
Keys already issued stay valid for their other scopes and cannot be revoked
there until fulfilment is back. So first:

- Let every `live-play-probe` run finish and confirm that it revoked its key. A
  run cut off by the switch-off cannot.
- Revoke any service-account key that needs revoking. The others can stay.

Before a planned shutdown, [check for open claims](#check-for-open-claims-before-shutdown).

Then:

1. Check that only the Environment has the switch. This prints a count for each
   level and no values:

   ```bash
   for endpoint in repos/TogetherWeOwn/nntunev2/environments/production/variables \
     repos/TogetherWeOwn/nntunev2/actions/variables orgs/TogetherWeOwn/actions/variables; do
     if names=$(gh api --paginate "$endpoint" --jq '.variables[].name'); then
       echo "$endpoint $(grep -cx REQUEST_FULFILMENT_PRODUCTION_ENABLED <<<"$names")"
     else
       echo "$endpoint unreadable"
     fi
   done
   ```

   The counts must be `1`, `0` and `0`, in that order. On any other answer,
   stop until the owner has said which copy is meant and only the Environment
   has one.
2. Ensure the `production` Environment has a
   `PRODUCTION_ACTIONS_ENVIRONMENTS_READ_TOKEN` secret. Use a fine-grained token
   scoped to `TogetherWeOwn/nntunev2` with **Environments: read**. The deploy
   uses it to read the Environment's switch during the pause. An absent, expired,
   or insufficiently scoped credential blocks the pause.
   [GitHub's Environment variable API permissions](https://docs.github.com/en/rest/actions/variables#get-an-environment-variable)

   Set the Environment variable to `false` and redeploy `main`.

   ```bash
   gh variable set REQUEST_FULFILMENT_PRODUCTION_ENABLED --repo TogetherWeOwn/nntunev2 \
     --env production --body false
   gh workflow run deploy-production.yml --repo TogetherWeOwn/nntunev2 --ref main
   ```

   The first deploy after the change logs
   `Request fulfilment goes off with this deploy`. Even if a later step of the
   deploy fails, the API upload may already have paused fulfilment; run the
   checks in step 3 regardless of the workflow result.
3. Verify it stopped. `https://nntune.com/healthz` reports the redeployed
   commit, and a signed-out `GET https://nntune.com/v1/me/track-requests`
   answers 404, not 401. Then run this block twice on the app primary with app
   reader access, at least 10 minutes apart. `running` must be `0` both times
   and `steps` must not change. A tick that began before the deploy counts as
   running until it ends, or for up to 15 minutes from acquisition if it was cut off.

   ```sql
   SELECT (SELECT count(*) FROM public.fulfilment_run_locks
            WHERE name = 'popular_feed' AND expires_at > extract(epoch FROM now())) AS running,
          (SELECT coalesce(sum(version), 0) FROM public.fulfilment_jobs) AS steps;
   ```

Requests, jobs, database rights and Worker secrets all stay. A fetch already
running at the source is not cancelled. To resume, repeat step 1, set the same
variable to `true` and redeploy: each job carries on from the source job it
recorded. To remove fulfilment for good, leave the variable at `false`, then
wait until the record of source starts shows none open. Revoke the key at the
source and delete both Worker secrets, which survive deploys.

Fulfilment starts nothing without the
[record of source starts](ops.md#source-start-record-binding). A start whose
reply is lost is never sent again. The request fails as
`source_start_unconfirmed`, and its slot stays taken until the source itself
says `closed`. A 404, an empty count or time that has passed frees nothing.

The source shows a job only to the key that started it. Let fetches in
flight finish before you revoke or replace the key. Otherwise each one
keeps its slot, and is read about once an hour, until that key works again.
