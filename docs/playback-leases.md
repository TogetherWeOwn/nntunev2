# Playback leases

This is the native play-grant lifecycle for headless API clients and
native apps. The web player uses a separate private-browser variant of
`POST /v1/plays`, with its own receipt and media route, which this guide
does not describe. `POST /v1/plays` is the single enforcement point. The stream Worker has no database, so subscription,
monthly hours, concurrency and the lease are all checked there before a
play grant is minted.

Headless playback is behind the API Worker's `HEADLESS_PLAYBACK` var, which
is off by default. While it is off, the play routes accept only a session
cookie and the end route does not exist. Everything below about `ntk_` keys
and ending a play applies once it is on.

## Authentication

Each route below accepts either:

- a session cookie with the exact configured `Origin`, or
- an `ntk_` API key with the `stream:read` scope, sent as
  `Authorization: Bearer ntk_...`. No cookie or `Origin` is needed. The
  key acts only for its own account.

A presented bearer is the only auth mode for that request. A wrong scope
gets 403, including a `plays:write` key, which covers play events only.
A key can start plays only for tracks in its account's own library; any
other track gets 404.
An invalid, revoked or expired key gets a plain 404, even when a valid
cookie is also sent. Each key may make 300 playback calls a minute across
all addresses. Past that, calls get `429` with `Retry-After`. Bearer lookups
are also limited to 300 a minute per client address, shared by every key
and client on it, and that limit answers with a plain 404 before the
per-key budget is checked. A `429` therefore comes only from requests that
clear the address limit.

**Approval for member keys (off by default).** While the admin setting
`api_playback_approval_required` is `1`, `POST /v1/plays` with a member's key
answers `403 api_playback_not_approved` unless an admin approved that member.
Heartbeat, end and a renewal naming a live play stay open, so a play in
flight finishes; a service account and cookie sessions are never gated; a store
error answers `503`. Admins read `GET /v1/admin/api-playback` (the switch, members with an
active `stream:read` key or an approval, and totals; no key material) and write
`PUT /v1/admin/api-playback/{user_id}` `{"approved": true|false}` (audited as
`api_playback.approved` / `api_playback.revoked`, idempotent, `422` for an
unknown member). Both are session-only like the rest of `/v1/admin`.

Grants from `POST /v1/plays` stream through the stream Worker's
`GET /play/{track_id}` route at the returned `stream_url`. Send a grant only
to that URL, never to an origin you configured yourself. A `null`
`stream_url` means this environment has no approved stream origin, so
playback is unavailable. Tracks that are only in opt-in private
music storage play only in the web player today, so while private playback
is on, a new start for one answers `404` and takes no lease. Such a start
answers `503` when the stream Worker cannot say whether it holds the track;
retry it. Renewals are not checked. If a start succeeds but the stream
request cannot serve the track, end the play to free its lease.

## Lifecycle

1. **Start:** `POST /v1/plays` with
   `{"track_id": "...", "session_id": "<player id>"}`. The `session_id`
   names the lease holder. Pick one random value per player or device, at
   most 128 bytes, with no personal data. The response is
   `{grant, play_id, lease_epoch, expires_at, lease_expires_at,
   heartbeat_interval_secs, stream_url}`.
2. **Stream:** `GET` the returned `stream_url` with
   `Authorization: Bearer <grant>`, using single `bytes=` ranges.
3. **Renew the grant:** before `expires_at`, send `POST /v1/plays` again
   with the same `track_id`, `session_id` and `play_id`. This continues the
   same play and epoch and skips the start gates. A key's renewal first
   rechecks that the track is still in the account's library and gets 404
   if it is not, whether or not the play is live. Otherwise a renewal for a
   play that is no longer live gets `409 conflict` and never starts a new
   play; start one without `play_id` instead. The same `409` answers a
   renewal whose play ends or is taken over while the request runs, even
   with `"takeover": true`, and the current holder keeps the lease.
4. **Heartbeat:** every `heartbeat_interval_secs` (15 s), send
   `POST /v1/plays/heartbeat` with
   `{"session_id", "play_id", "lease_epoch"}`. The lease lapses 45 s after
   the last start, renewal or heartbeat, and never later than the play's
   fixed deadline: the track's duration plus 120 s, or 15 minutes when the
   duration is unknown. Heartbeats cannot extend a play past that deadline;
   start a new play to keep listening. The reply carries `lease_epoch` and
   a `lease` of `active` (extended to `lease_expires_at`), `superseded`
   (another holder or a newer start with the same `session_id` took the
   lease; stop) or `expired` (start a new play).
5. **End:** when the track finishes or the player stops, send
   `POST /v1/plays/{play_id}/end` with `{"session_id", "lease_epoch"}`.
   The lease is freed at once, so the next `POST /v1/plays` can start
   without waiting for the 45 s TTL. Once the request is authorized, the
   lease outcome is a 200 carrying `lease_epoch` and `lease`. An account
   that is being deleted gets `409 account_deleting` instead. A `429`
   means the end never ran and the lease is unchanged: wait for
   `Retry-After`, then retry before starting the next play.
   - `released`: this call freed the lease. Heartbeats or renewals for
     that play that arrive later cannot revive it.
   - `expired`: the lease had already ended, including by an earlier end.
     Retrying an end after a network error is safe.
   - `superseded`: another holder, or a newer start with the same
     `session_id`, owns the lease. It was not changed.

   Stop reading with the old grant before you end the play. The grant is
   not revoked, and it stays valid until its own `expires_at`, as after a
   takeover.

## Handoff between tracks

Clients should **release, then start**: end the old play, then start the
next one. The server does not require it. A start with the same
`session_id` while the old play is live replaces the lease at once, and the
old play's heartbeats then report `superseded`. Either way, the old grant
is not revoked and can still fetch audio until its own `expires_at`, so stop
reading with it first. A player that needs gapless playback must buffer
within the current play: start the next play early only once the whole old
track is buffered, because the browser media relay stops serving a play
the moment a newer start replaces its lease. Prefetching the next track
needs a second lease under another `session_id` (see concurrency below).

If an end fails ambiguously, retry it. If the retry also fails, the lease
lapses 45 s after its last heartbeat or renewal, or at the play's deadline
if that is sooner.

## Concurrency

An account may hold as many live leases as its plan's
`max_concurrent_streams`, one per player. Give each concurrent player its
own `session_id`. A start from a `session_id` that already holds a lease
replaces that player's track and does not use another lease.

When every lease is live, a new start gets `429` with `Retry-After` (when
the first lease lapses), unless it sends `"takeover": true`. A takeover
displaces the lease that would lapse first. That player's next heartbeat
reads `superseded`. Ending a play frees its lease for the next start at
once. A plan with `max_concurrent_streams` of zero refuses every start.

The web player's private listening counts against the same limit, without a
`Retry-After` and without a takeover. A session that plays keeps its place, a
new one takes a free place, and once the plan is full a start gets `404`. To
make room, the player asks for a handoff first, see
[Connected devices](#connected-devices). A device that reported a pause after
its play began needs no place, and one that played alone when it was lost
keeps its own.

The owner sets each paid plan's limit, 1 to 63, under "Devices per plan" on
`/admin/invite-policy`. That page reads `GET /v1/admin/plan-streams` and writes
`PUT /v1/admin/plan-streams/{plan_id}`
`{"max_concurrent_streams": 2, "expected": 1}`, where `expected` is the limit
the page showed: `409` means it has changed since. Both are session-only like
the rest of `/v1/admin`, a write needs a sign-in of the last ten minutes, and
each change is audited as `plan.max_concurrent_streams_changed`. Service
accounts have [their own limit](#service-accounts-private-library), which no
route changes.

The API reads the plan under the account lock at every new start, so an edit
counts from the next one and needs no deploy. After a lowered limit the songs that play go on to their end. The next
song on any of those devices starts only while fewer others play than the
limit allows. One that follows by itself is refused, so that device stops. One
that a member picks waits for its turn, and the device plays its song until
then. A member without a paid plan has one stream.

Each play is metered on its own `play_id`, as with one lease. Two
concurrent plays count their delivered seconds separately toward the same
monthly total.

## Monthly hours (`stream_seconds_month`)

- Usage is metered from the audio bytes the stream Worker actually
  delivers for each play, converted to seconds from the track's size and
  duration, or at a nominal rate when the track has no usable size or
  duration. Client-reported time is never an input, and heartbeats or ends
  never add or refund time.
- Each play is metered once, by its `play_id`. Renewing a grant continues
  the same play. A new start is a new play.
- Each play accumulates the unique byte ranges delivered, so fetching a
  range again adds nothing.
- Ending a play stops nothing on the stream side. New ranges fetched later
  with the old grant still count against the same play, so stop reading
  before you end.
- The monthly cap is checked when a play starts, against the usage
  already recorded. The stream Worker reports delivered bytes in batches,
  so recent seconds can post after a quick handoff. A play that crosses
  the cap finishes, and a start made once that usage is recorded gets
  `402 plan_limit_exceeded`.

## Service accounts (private library)

A service account (for example a music bot) has a row in
`service_accounts` (migration 0071). That row is its internal service plan:
no subscription, price or monthly hours, and `max_concurrent_streams`
(default 3). With headless playback and private playback both on, its
`stream:read` key plays only the private-library tracks the owner admitted
to that account. Member upload namespaces and other members' admissions
never match.

- `POST /v1/plays` returns a private grant and the same `stream_url`. Send
  it to `GET /play/{track_id}` like any grant. Stream reads the track from
  private storage, and every read re-checks the key, the admission and the
  lease.
- The grant covers one fixed window: the track's duration plus slack,
  capped at 900 seconds and at the private-listening expiry.
  `heartbeat_interval_secs` is `null`. Heartbeat and renewal (a `play_id`
  in the body, which answers `409`) are not available for these plays.
- End works as in step 5 above (`POST /v1/plays/{play_id}/end`): it
  frees the stream at once, so the next track on a new `session_id` does
  not wait for the grant window to lapse. The ended play's grant stops
  resolving too, because every read re-checks the lease.
- Each `session_id` holds at most one play. Starting the next track on the
  same `session_id` replaces that play at once, and its old grant stops
  resolving. A new `session_id` takes a free stream, or gets `429` with
  `Retry-After` while every stream is live.
- `service_accounts.max_concurrent_streams` alone limits these sessions. After
  it was lowered, a session's next track is refused while the others fill it. A
  handoff between a member's devices, or between browsers signed in to the
  service account itself, never ends one, and such a browser takes one of the
  same streams or is refused.
- A track the account was not granted answers `403`.
- **Live plays.** A start for a track the account has no private-library row
  for, but an open live request is still fetching or being pulled into NNTune
  (a request this account supports, started at the music source), gets a live
  grant instead: `stream_url` is the same `GET /play/{track_id}`, and the
  bytes are the source's own, read while it downloads. Seeks work as above
  with single `bytes=` ranges, and `Content-Range` keeps one total for the
  life of the play. The lease, window, concurrency, `session_id` replacement
  and end are those of a private-library play (no heartbeat). Every read
  re-checks the lease, so a replaced, ended or lapsed play gets no further
  range read; a revoked key's live play ends with its window (at most 900 s)
  or its end call. A track with no open live request still answers `403`. A
  source that stalls or fails answers `502` with `Retry-After`, or `404` once
  the download is gone.

## Connected devices

The web player's "Connect to a device" lets a member see their other live
players and control them. These routes take a session cookie and the exact
`Origin` only; a bearer key gets `404`, and a member only ever sees their own
account's devices. There is no push channel: each player polls.

- `POST /v1/me/devices/sync` is the poll. A player sends its `device_id`, a
  generic `label` (browser and OS, never a name), a `kind` and optionally its
  playback `state`. It gets back the member's live devices, its own pending
  commands and `poll_hint_ms` (2 s while another device or an older page is
  live, else 15 s).
  A device is its playback `session_id` and is live for 45 s after its last
  sync, the lease TTL. A member keeps at most 8; a ninth evicts the one seen
  longest ago. One device may sync at most four times a second (`429`).
  A sync may also carry the device's remaining `queue` (`ids` from its current
  entry on, at most 2000, the longest playlist, and a `rev` naming that list)
  and `queue_of`, another of the member's devices. Every device in the reply
  has its stored `queue_rev`, so a player sends its queue only when that
  differs, and the `queue_of` device also has its `queue`. A player sends
  no queue to an API whose reply has no `queue_rev`. The reply also names the
  member's newest handoff. Coordinated players send `coordinated: true`,
  `accepted: 0` and `queue_version: 5` from their first poll and name
  queues with the `q5-` prefix.
  The destination reports the accepted sequence only after playback starts.
  An earlier paused selection cannot confirm a move whose reply was lost.
  The API lists compatible peers together so a player that starts pulls
  locally cannot pick a coordinated source. Update the API and reload both
  players before transferring. An older API rejects the new sync field.
- Play here, and moving playback to another device, go through
  `POST /v1/me/devices/{device_id}/handoff` with the device whose track,
  place and queue it takes (`from`). A sender pushing its own selection sets
  `local: true` so a previous move cannot redirect it to the old destination.
  The handoff names the device that supplied the queue even when the
  receiver initiated the move. On ordinary Play that source names the
  receiver in `follow`. Once the receiver accepts, the source remembers
  it across local resume attempts there and return attempts that never
  start. The receiver includes the transfer sequence in its queue revision
  only after playback starts. That lets the source recognize the edited
  queue if a resume replaced the handoff before the source saw acceptance.
  Returning Play asks the receiver directly
  for a fresh pause with its edited queue and position, waiting for it to
  report again if it went quiet. A different move supersedes that choice.
  A receiver can go offline between starting and acknowledging. While its
  answer is pending, the source keeps the move in place. A fresh acceptance
  lets it ask for the receiver's current queue and position. A pause without
  acceptance leaves the original play available for confirmation.
  Other moves send `local: false`. The API refuses an omitted direction
  or a source or destination without the coordinated queue format.
  The member has one handoff at a time;
  each request takes the next number under a row lock, so the API's order
  decides, and a newer request replaces an older one even while that one's
  start is on its way. Two members' devices pressing Play here a moment
  apart each read the same phone pause, so no client-side wait can pick one
  of them: only the API can.
- A handoff waits on every device that may be sounding or about to start:
  the source even if its last report said paused, each device reporting
  playback or holding a start command, each an earlier
  handoff waited on that has not yet answered, and the earlier destination
  once its start went out. Each is sent a pause. The reply names in `heard`
  the newest handoff it settles for the device that asked, and the player
  repeats that number on its next sync. Only a paused sync that carries this
  handoff's number answers it. A report from before the device knew cannot
  count, even if a reply was lost or the report reached the database late.
  A player that sends no `heard` answers with the first paused sync after the
  one that showed it the handoff. If its member resumes in between, both
  devices can sound until its next sync. An API from before `heard` refuses
  it with `400`, and the player syncs again at once without it. A pending start
  or automatic advance holds up the next handoff. Until a start finishes,
  the player withholds the track ID so a pending play request cannot confirm
  a move. Remote Play that needs a local handoff keeps the paused track
  available until that handoff delivers the start. A newer handoff to
  another device cancels that start.
  A lease takeover does not show that a device is silent, because audio it
  has buffered goes on. A device's own sign-off (`DELETE`) or its
  subsequent paused report clears its wait before eviction. After either of
  them no move waits for that player, so beside other devices it registers a
  resume through another handoff before it can sound again. That holds for a
  page the browser brings back too. The sender cannot resume on an old grant
  while the destination is loading, even if the transfer reply went missing.
  A device that is gone for good never answers. Once it has dropped off the
  list, only the player that sent it the music (`follow`) still waits for it,
  and the next request from any other player goes ahead.
- A player that plays beside another page stops by itself 43 s after it sent
  the last sync that got an answer. The API drops it at 45 s and lets another
  one start, and nothing tells the API whether a silent device was killed or
  only lost its network. If the API answers again within five minutes, the
  player goes on where it stopped, unless its member paused it or another
  device started. It waits one more sync, so that a start already waiting
  elsewhere goes first. `poll_hint_ms` says whether another page is there. A
  player that was alone at its last answer plays on without a network. The API
  keeps its name when it drops it, and a start elsewhere waits for it, see
  below. A sync says in `bounded` whether the player knew of another page, so
  one whose replies were lost counts as alone. A page from before this limit
  leaves no name. Beside one, both can sound until it is back or its loaded
  song ends.
- A page from an older version takes no part in handoffs, and it and a newer
  page do not list each other. The API holds them to one player. While a newer
  page plays, or a start for it is on its way, each sync of an older page that
  plays brings a `pause`, and a new start from it is refused like any other
  start the member may not make (`404`). A newer page that only asks for a
  start stops nothing, because it may be refused. The older page can sound
  until its next sync, within 2 s beside a newer page and 15 s after it lost
  its network. A page that has not synced yet is not known as older, so its
  first start goes through and its first sync stops it. A newer page hears in
  `older_ago_ms` how long ago an older page last said that it plays. Beside one
  it asks for a handoff, which waits for that page like for any device. An API
  from before this leaves the field out, and then both can sound.
- A player asks others to stop only for a start that the API would grant.
  Just before the handoff it sends the browser's `POST /v1/plays` with
  `check: true`, which passes every gate of a new start and then keeps
  nothing, so the playing device stays on its lease. A play that goes on is
  checked with its own `play_id`, and once another play has replaced it the
  player needs a new one. After a refusal nobody is stopped, and the player
  says that it could not start. An API from before `check` answers `400`, and
  the player then learns the outcome only from the start itself.
- While a start for one device is on its way, the API refuses a new start from
  any other (`404`), apart from the next song of a queue that plays. That one's
  pause is on its way too, so it would count as a play that nobody heard. A
  `check` still passes, because the handoff that follows it goes last.
- Play on a device that has just made way does not take the song back while the
  other device still loads it. What this device knows of that can be a sync
  old, so the press asks for a new one first. If the other device has started
  by then, the press moves playback back.
- A track or queue entry the member picks takes the same path as Play here.
  Beside other devices what was selected stays until that check has passed.
  Then the pick shows, and it starts when the API delivers the start.
  It starts in the queue as it is by then. What the member changed meanwhile
  stays, and a pick that they took out does not start.
  The API stops waiting for a device 45 s after its last sync, unless that
  device played alone. A request
  lasts 30 s, so Play here and a pick renew theirs with `after` before it runs
  out. A player that came back in a gap between two requests would find nobody
  waiting and play on.
- A device that played alone may still sound out of reach, and only its next
  report tells. A pick, Play and Play here therefore send `solo: "wait"`, and
  the API holds that start until the device reports a pause or signs off.
  Replies name such a device in `solo`, first of all one that has missed a
  sync. The player says whom it waits for. 45 s after that device's last word
  it offers "Play here anyway", which is the same request without `solo`. Only
  that press starts it, never a clock. Play pressed during the wait brings up
  the offer.
  Cancel (`solo: "cancel"` with `after`) ends the request, so whoever comes
  back plays on. The wait also ends after 10 minutes, after the page slept or
  was left, and when an API from before `solo` answers, because that one would
  start after 45 s.
  A player asks to wait for 24 h after the device's last word. The API keeps
  the name for 25 h, so none disappears under a start that waits, and keeps
  seven for each member. Later, or with more of them, a start goes ahead and
  both can sound. So they can when a device reported a pause and was then
  played without a network, because nothing tells the API.
- A player that hears another device play at the same time, or that has not
  heard of one for 17 s, asks the start route whether another device has
  replaced its play, and then stops. A page from before picks waited starts one
  without asking anybody. The question names the newest play that this page
  opened: the next song's is opened before the current one ends, and the API
  then no longer knows the current one.
- Device sync can fail while starts still work. The player then sends the same
  `check: true` with `stop_others: true`, and the API also pauses every other
  device that plays or is about to and says in `playing` whether one still
  does. The player asks again each second and starts by itself once nobody
  plays, or after 43 s. A device named in `solo` is waited for here too. The
  player first gives device sync 8 s, or two failed syncs in a row if it knows
  of no other device. If the start route gives no answer
  either, or an older API refuses the question with `400`, the player starts at
  once, or 43 s after the press if another device still played at the last
  answer.
- A player whose syncs fail says in `device` on that same route what it does.
  The API keeps that as the device's row, so a start elsewhere waits for it as
  for any other. It answers `stop: true` while a pause waits there, or `404`
  once another play has replaced this one, and the player stops. The start
  elsewhere goes out when the player has said so. These answers also renew its
  43 s. An API from before `device` answers `400`, and the player then asks
  only whether its play was replaced. It asks that too when its syncs work
  again and show a move that it had missed, which can be older than its start.
- A plan can let several devices play at once. While fewer play than it
  allows, nobody is stopped: `check: true` answers `room: true`, and the player
  starts without a handoff. Once it is full, a handoff stops as many devices as
  the plan is over, which is one unless the owner lowered it. The device whose
  current song began first stops, or, when music moves, the one that it comes
  from. Only the devices that have a part in the handoff see it (`concerns`),
  because a player drops its own pending start for any newer handoff that it
  hears of. A device that played alone when it was lost keeps its place for as
  long as the API keeps its name. A start waits for it only when such devices
  fill the plan. When two starts race for the last place, the lock decides, and
  the other one gets `404`. `max_streams` in a sync reply is the limit.
  The limit that counts is the one at the moment the API grants the start,
  under the account lock. A handoff keeps the limit that it made room under,
  and a start that follows `room: true` says `beside: true`. If the owner has
  lowered the limit since, that start gets `404` while too many others play.
  They play on, and the player asks for a new turn. A limit lowered after the
  grant does not stop that start any more: the play exists and is metered, so
  it sounds beside the others until its song ends or it is paused. The next
  song of a queue gets its grant shortly before the last one ends. A
  device beside another page still stops by itself after 43 s without an
  answer, because the API gives its place away after 45 s. An older page is
  refused when the plan is full, and it is not paused before that.
- Once every wait has answered, the destination's next sync carries the
  start: a `transfer` with the source's stored position and queue, or `play`
  when it is its own source. It is delivered once, within 30 s of the
  request. A player gives up after that plus 2 s, or as soon as the handoff is
  neither `pending` nor `accepted`, because its receiver then reported silence
  without starting. It asks for playback back where it was with `after`, which
  the API accepts only while that handoff is still the newest and started
  nothing. The player confirms a local return
  only after audio starts. Otherwise it reports an unconfirmed move.
  A player that was stopped for a press elsewhere asks the same way.
  Connect notices are
  spoken from a status region outside the queue panel, so a screen reader
  hears them with the queue closed.
- When a start fails on the receiver, or the reply that carried it is lost,
  that receiver asks for the device that was stopped for it, which then goes
  on with its own track where it was. A pause on the receiver is no failure,
  and neither is a tap that its browser asks for. A page from an older version
  cannot get its playback back this way.
- A paused player sounds again only once a start naming its own `play_id`
  confirms it still holds the lease. A failed request or mismatched reply
  leaves the original play paused with its privacy unchanged. A missing
  play alone cannot authorize a fresh start. For `displaced: true` the
  API checks the member's lease names another player that is live, or that
  played alone when it was lost. It waits for a live one's pause even if its
  cached state already says paused. The start command
  carries the lease check after that pause so a poll can recover the same
  selection even if the request reply arrives late or never arrives.
  A player with no
  grant also checks with the API after a move, even
  if the destination has dropped off the list. Its last position and order
  come from its own pause report when it reconnects.
- `POST /v1/me/devices/{device_id}/commands` sends `play`, `pause`, `next`,
  `previous`, `volume` or `transfer` to another live device (`404` when it is
  not the member's or not live). At most 60 a minute per account. A command is
  held 30 s and delivered once, by the target's next sync. Direct transfer
  commands are only for legacy destinations.
- `DELETE /v1/me/devices/{device_id}` signs a closing tab off. It is best
  effort, since a closed tab also lapses on its own. The browser can bring the
  page back before the sign-off arrives, even minutes later, because the
  database carries out a request that the API or the page gave up on. So the
  page counts its sign-offs. `visit` in a sign-off is the visit it ends, and
  everything the page says after it carries the next number, with or without
  device sync. A sign-off changes nothing once the API has heard from a later
  visit. One without `visit`, from an older page, always counts. A sync names
  its visit only once the page has signed off. An API from before `visit`
  refuses that with `400`, and the player then leaves it out until its next
  visit. It keeps sending `heard`.
  After a sign-off the page's play takes no place, so a reloaded page, which
  is a new device, can start without stopping another one. The play stays
  valid, because the page can come back. A page that went away without a
  sign-off takes its place until 45 s after its last start or renewal.
  Leaving the player shell inside the app (for example navigating to `/pricing`)
  sends the same sign-off as closing the page. Signing out
  (`POST /v1/session/logout` or `/v1/session/revoke-all`) clears the matching
  auth session's browser devices, away entries, and lease places on the server,
  leaving other auth sessions and service-account streams untouched.
  A lone paused browser with an already-loaded non-protected song can also
  resume locally when `POST /v1/plays` cannot reach the network, and re-checks
  against other devices once back online; HTTP refusals, protected playback,
  and devices beside another page still stay paused.

The web player names its sign-in in `x-nntune-session-binding`. If the cookie is
of another one by then, all four routes answer `412` and change nothing, so the
songs of the listener before never reach the devices of the next.

A `transfer` carries track ids (up to the same 2000) and a position, never a grant, URL or receipt.
The selected entry must resolve in its own slot. A later entry cannot take
its place. The sender confirms a move only on a fresh playing report for
the exact recording and edition it sent.
The target starts the track through its own `POST /v1/plays`, so the plan,
monthly hours and private-listening rules apply to it exactly as to any other
start. The sending player must end its own play first, or the target's start
can fail the concurrent-stream limit with `429`.

## Protected pieces

The protected player reads a track as 10 second sealed pieces instead of one
file. It is off by default and sits beside `/v1/plays/media`, which does not
change. `PROTECTED_PLAYER` is `off`, `admin` or `on` ([ops](ops.md#protected-player-on-production));
off, the piece route and a `client_pub` start answer as unknown routes.
`GET /v1/me/likes/session` adds `"protected_player": true` for an account the switch admits and
nothing otherwise; the web Worker allows WebAssembly in its CSP only while its own
`PROTECTED_PLAYER` is not `off`.

- **Start.** The browser start (`POST /v1/plays` with `x-nntune-browser-playback`)
  may carry `client_pub`, the lowercase hex of a 65-byte uncompressed P-256
  point. Protected starts and renewals send the engine's `protocol`. The API
  and Stream accept the current and previous versions. A missing version on
  a keyed start or stored open play means v2, the last implicit protocol.
  Stream keeps that version with the play for key derivation and sealing.
  The API then asks Stream to open the key agreement over the `STREAM`
  binding (`POST /internal/play-open`, authorized by the custody key through
  `play_open_signature` in `crates/nntune-core/src/playback_custody.rs`) and
  adds `serverPub` and `protocol` to the reply. A protected start always takes
  over the account's one stream, as a pressed play does.
- **Trap.** The lease and receipt commit before Stream is asked, so a refused
  open answers `503` and leaves a lease the client never learns of. The next
  start takes over; nothing else clears it.
- **Piece.** `GET /v1/plays/pieces/{track}/{tab}/{play}/{n}` shares every check
  of the media route in `workers/api/src/browser_playback_relay.rs`, plus the
  switch. A play's first piece runs them and the rest ride a pass held for at
  most five minutes, on both the API and Stream, so a replaced lease or a
  demoted role stops new passes at once and a held one at its end. It differs in three ways: a lease that no longer holds the play is
  `409` `superseded` (media keeps `404`), a client `Range` is never forwarded,
  and the reply is an opaque `application/octet-stream`, never audio.
  Stream seals and sends a piece while it reads storage, so a storage failure
  after the first byte ends the body early and the player asks for the piece again.
- **Pace.** Stream charges each granted piece to the account's listening clock
  and answers `429` `piece_budget_exhausted` with `Retry-After` when there is
  no room; the API passes it through. The Durable Object keeps each play's
  transport key sealed under a key derived from `PLAY_GRANT_SECRET`, so rotating
  that secret ends the open plays: their pieces answer `404` and the player starts again.
- **Renewal.** Each renewal raises the lease epoch and the open play lasts only
  as long as its grant, so a renewal must resend `client_pub` and takes a new
  `serverPub`; without it, pieces answer `404`.
- **Media route.** The receipt does not record that a play is protected, so the
  same play can still be read whole through `/v1/plays/media`. The clock paces
  nothing until that route is closed for the accounts that use pieces.
