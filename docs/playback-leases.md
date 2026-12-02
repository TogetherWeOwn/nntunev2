# Playback leases

This is the play lifecycle every NNTune client follows: the web player,
native apps and headless API clients. `POST /v1/plays` is the single
enforcement point. The stream Worker has no database, so subscription,
monthly hours, concurrency and the lease are all checked there before a
play grant is minted.

## Authentication

Each route below accepts either:

- a session cookie with the exact configured `Origin`, or
- an `ntk_` API key with the `stream:read` scope, sent as
  `Authorization: Bearer ntk_...`. No cookie or `Origin` is needed. The
  key acts only for its own account.

A presented bearer is the only auth mode for that request. A wrong scope
gets 403, including a `plays:write` key, which covers play events only.
An invalid, revoked or expired key gets a plain 404, even when a valid
cookie is also sent. Each key may make 300 playback calls a minute across
all addresses. Past that, calls get `429` with `Retry-After`.

Grants from `POST /v1/plays` stream through the stream Worker's
`GET /play/{track_id}` route. Tracks that are only in opt-in private
music storage play only in the web player today. If a start succeeds but
the stream request cannot serve the track, end the play to free its
lease.

## Lifecycle

1. **Start:** `POST /v1/plays` with
   `{"track_id": "...", "session_id": "<player id>"}`. The `session_id`
   names the lease holder. Pick one random value per player or device, at
   most 128 bytes, with no personal data. The response is
   `{grant, play_id, lease_epoch, expires_at, lease_expires_at,
   heartbeat_interval_secs}`.
2. **Stream:** `GET /play/{track_id}` on the stream origin with
   `Authorization: Bearer <grant>`, using single `bytes=` ranges.
3. **Renew the grant:** before `expires_at`, send `POST /v1/plays` again
   with the same `track_id`, `session_id` and `play_id`. This continues the
   same play and epoch and skips the start gates. A bearer renewal for a
   play that is no longer live gets `409 conflict` and never starts a new
   play; start one without `play_id` instead.
4. **Heartbeat:** every `heartbeat_interval_secs` (15 s), send
   `POST /v1/plays/heartbeat` with
   `{"session_id", "play_id", "lease_epoch"}`. The lease lapses 45 s after
   the last start, renewal or heartbeat. The reply's `lease` is `active`
   (extended to `lease_expires_at`), `superseded` (another holder took the
   lease; stop) or `expired` (start a new play).
5. **End:** when the track finishes or the player stops, send
   `POST /v1/plays/{play_id}/end` with `{"session_id", "lease_epoch"}`.
   The lease is freed at once, so the next `POST /v1/plays` can start
   without waiting for the 45 s TTL. The reply is always 200 with `lease`:
   - `released`: this call freed the lease. Heartbeats or renewals for
     that play that arrive later cannot revive it.
   - `expired`: the lease had already ended, including by an earlier end.
     Retrying an end after a network error is safe.
   - `superseded`: another holder owns the lease. It was not changed.

   Stop reading with the old grant before you end the play. The grant is
   not revoked, and it stays valid until its own `expires_at`, as after a
   takeover.

## Handoff between tracks

NNTune uses **release, then start**: end the old play, then start the next
one. There is no atomic replace. A player that needs gapless playback must
buffer within the current play. Prefetching the next track needs a second
lease under another `session_id` (see concurrency below).

If an end fails ambiguously, retry it. If the retry also fails, the lease
lapses 45 s after its last heartbeat at the latest.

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
Private listening sessions keep one lease per account.

Each play is metered on its own `play_id`, as with one lease. Two
concurrent plays count their delivered seconds separately toward the same
monthly total.

## Monthly hours (`stream_seconds_month`)

- Usage is metered from the audio bytes the stream Worker actually
  delivers for each play, converted to seconds from the track's size and
  duration. Client-reported time is never an input, and heartbeats or ends
  never add or refund time.
- Each play is metered once, by its `play_id`. Renewing a grant continues
  the same play. A new start is a new play.
- Ending a play stops nothing on the stream side. Bytes fetched later with
  the old grant still count against the same play, so stop reading before
  you end.
- The monthly cap is checked when a play starts, against the usage
  already recorded. The stream Worker reports delivered bytes in batches,
  so recent seconds can post after a quick handoff. A play that crosses
  the cap finishes, and a start made once that usage is recorded gets
  `402 plan_limit_exceeded`.
