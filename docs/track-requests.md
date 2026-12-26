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
| `POST /v1/track-requests` `{kind, mbid}` | Request a `recording` or `release`, or join its open request. Session-bound. A 409 `conflict` "could not find this one" refuses, without charge, to join a request whose fetch failed or awaits review |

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

Admin routes keep the non-enumerable admin posture. Each read below also
answers the plain 404 while the owner's own account is being deleted, or when
the API cannot check that:

| Route | Purpose |
|---|---|
| `GET /v1/admin/track-requests` | Queue: open first, most supported first (200 rows), each with its `revision`, and `session_binding` |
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
starting one single-track fetch at the highest priority. The request is
charged like any other (a repeat or a join costs what ADR 0018 says), and the
normal callback, pull and ingest finish it, so the next play comes from the
library. A source that is down gives 503 and the request it made is declined
and refunded.

## Fulfilment

An open request is fulfilled when a shared library ledger row (`library`
with a NULL owner) carries its release MBID or recording MBID, compared
case-insensitively. The admin queue read sweeps every open request and
reads the queue in the transaction that rechecks the admin. A member read
sweeps only that member's requests. The ingest write path is
unchanged. Admins can also fulfil or decline by hand. Reopening a request
refuses while another request for the same target is open.

While paid members are off, each five-minute tick admits up to 16 of the
owner's own open requests, oldest first. A request whose target already has an
unfinished job the owner cannot join, such as one parked in `needs_review`,
waits for that job without taking a place in the 16.

When fulfilment publishes a track, it also admits it to each service account
supporting an open request for that recording, under the private-listening
cohort's invite that account redeemed, so the bot can play it. This is best
effort inside the publish transaction: if the writer's grants
(`scripts/request_fulfilment_grants.sql`) were not re-applied, the ingest still
succeeds and the track is simply not admitted.

### Ready requests play in full

Each edition of an album is its own page and plays only its own copies or
copies from outside the album, never another edition's. So a release request is
complete when each of its tracks has a playable match on the page of the edition
it names (same recording, or same title ignoring case), and a recording request
when the recording is playable anywhere.

The cron checks every ready request on its first run of each hour
(`request_fulfilment/ready_check.rs`). A release track that is not in the
library is queued as a `follow-up.recording.<mbid>` job: no request is mapped
to it, so nothing is charged, it yields the source slot to requested work, and
it shares the hourly job budget with member jobs. New follow-ups, retries and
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
yet") is matched again after a week. For a follow-up the ready check does this,
oldest first, with what is left of the half; the rest stay due for a later hour.
`needs_review` is kept for a real doubt between candidates.

Results are in the API Worker's logs, under one `trace_id` per run:

| `event` | Meaning |
| --- | --- |
| `api.ready_check.short` (error) | A request is short and some track has no recorded reason, including a recording that is in the library but not on the album page |
| `api.ready_check.explained` (warn) | Short, but every missing track has a job that says why |
| `api.ready_check.skipped` (error) | One release, or the recordings together, could not be checked; `stage` says why and the run goes on |
| `api.ready_check.done` | The run's totals |
| `api.ready_check.failed` (error) | The run did not finish; `stage` says where, with the totals so far |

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

Production arms it only when the `production` Environment variable
`REQUEST_FULFILMENT_PRODUCTION_ENABLED` is exactly `true`: the next deploy
adds the var and both secrets from the same Environment, or fails.
Only a set `false` switches it off again. That deploy removes the cron, the
catalogue writer binding and the vars `REQUEST_FULFILMENT_ENABLED`,
`REQUEST_FULFILMENT_SOURCE_AUDIO`, `MUSIC_SOURCE_MAX_CONCURRENT_JOBS` and
`SERVICE_ACCOUNT_MONTHLY_REQUESTS`. The music-P1 fixture shares the writer and
`REQUEST_FULFILMENT_SOURCE_AUDIO`, so both stay while it is on. The fixture
cannot be on together with fulfilment, so this matters only when the same deploy
switches it on. The config also leaves out the 300-second CPU limit; which limit
the live Worker then runs under is unverified.

While fulfilment is live, `ci/production_worker_state.py` fails the deploy, and
fulfilment stays on, when the switch arrives empty, when the config is only
partly off, or when any other live var would go.

Keep the variable in the Environment only. GitHub
[takes the Environment's copy](https://docs.github.com/en/actions/reference/workflows-and-actions/variables#configuration-variable-precedence)
over a repository copy, and a repository copy over an organization one. So a
repository `false` does nothing while the Environment says `true`, and deleting
the Environment's copy hands the switch to the next copy down. With no copy
left the switch arrives empty, so the deploy fails while fulfilment is live.

### Switching fulfilment off

While fulfilment is off, every request route answers 404. So do the bot's
`POST /v1/live-requests` and the
[service-account key routes](#service-account-keys) that list, issue and revoke.
Keys already issued stay valid for their other scopes and cannot be revoked
there until fulfilment is back. So first:

- Let every `live-play-probe` run finish and confirm that it revoked its key. A
  run cut off by the switch-off cannot.
- Revoke any service-account key that needs revoking. The others can stay.

Then:

1. Check that only the Environment has the switch. This prints a count for each
   level and no values:

   ```bash
   for level in environments/production/variables actions/variables actions/organization-variables; do
     if names=$(gh api --paginate "repos/TogetherWeOwn/nntunev2/$level" --jq '.variables[].name'); then
       echo "$level $(grep -cx REQUEST_FULFILMENT_PRODUCTION_ENABLED <<<"$names")"
     else
       echo "$level unreadable"
     fi
   done
   ```

   The counts must be `1`, `0` and `0`, in that order. On any other answer,
   stop until the owner has said which copy is meant and only the Environment
   has one.
2. Set it to `false` and redeploy `main`. Without `--env production` this
   writes a repository copy and fulfilment stays on:

   ```bash
   gh variable set REQUEST_FULFILMENT_PRODUCTION_ENABLED --repo TogetherWeOwn/nntunev2 \
     --env production --body false
   ```

   The first deploy after the change logs
   `Request fulfilment goes off with this deploy`. If it fails, or no deploy
   since the change logged that line, treat fulfilment as still on.
3. Verify it stopped. `https://nntune.com/healthz` reports the redeployed
   commit, and a signed-out `GET https://nntune.com/v1/me/track-requests`
   answers 404, not 401. Then run this block twice on the app primary with app
   reader access, at least 10 minutes apart. `running` must be `0` both times
   and `steps` must not change. A tick that began before the deploy counts as
   running until it ends, or for 15 minutes if it was cut off.

   ```sql
   SELECT (SELECT count(*) FROM public.fulfilment_run_locks
            WHERE name = 'popular_feed' AND expires_at > extract(epoch FROM now())) AS running,
          (SELECT coalesce(sum(version), 0) FROM public.fulfilment_jobs) AS steps;
   ```

Requests, jobs, database rights and Worker secrets all stay. A fetch already
running at the source is not cancelled. To resume, repeat step 1, set the same
variable to `true` and redeploy: each job carries on from the source job it
recorded. To remove fulfilment for good, leave the variable at `false`, then
revoke the key at the source and delete both Worker secrets, which survive
deploys.
