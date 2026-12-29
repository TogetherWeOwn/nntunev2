# ADR 0018: Paid-member requests, fair share and request counting

Status: accepted (2026-12-05). Dormant until `REQUEST_FULFILMENT_PAID_MEMBERS`
is on alongside the request feature switch. It opens the member request
routes and the queue's member admission; paid tiers still need their
`track_requests` feature row enabled.

## Context

Paid members may request missing songs. NNTune owns the queue, quotas and
MusicBrainz matching. The music source is a generic API that caps NNTune's
key by concurrent jobs and by jobs per period. Members never see the
source's name.

## Decision

**Counting.** One request costs one unit of the plan's monthly quota,
whatever its size: a release (full album) is 1 and each recording is 1.
When `REQUEST_FULFILMENT_FULL_ALBUM` makes the queue fetch a whole album
for one recording, the member still pays only for the recording.
Supporting someone else's open request for the same target costs that
member one unit too, and each such member is counted as a requester of
the one pool entry for that target (amended 2026-12-06, owner order: a
request always uses the requester's allowance, with no duplicate skip).
Asking again for a request you already support is a no-op: it is not
charged again or counted twice, because a member is one requester per
target. A target already in the library cannot be requested (409
`already available`; the UI shows Play). The quota resets at the start
of each UTC month. A request whose fetch failed, or whose match awaits a review no one will give, cannot be
joined: the asker is told the song could not be found and pays nothing.
The unit is spent when the request is made, so admission later serves it
even if the member's plan has since lapsed.

**Deduplication.** One fetch serves every request on a target. Each
supporter is charged under the rule above and gets a notice when it is
ready.

**Member status.** Members see only `queued`, `fetching`, `ready` or
`not_found` (shown as "Couldn't find this one"); a match awaiting review
counts as `not_found`. No status, error or
label names the music source.

**Admission order.** The five-minute cron admits open requests into the
job queue (`request_fulfilment::postgres::member_admissions`). Order is
requester count descending, then oldest `created_at` first. A requester is
a supporter not scheduled for deletion; a request with none is skipped.
This replaces the earlier per-member fair share (amended 2026-12-06,
owner order). Trade-offs, accepted: a light member's single-requester
request can wait behind older requests from a heavy member (bounded by
that member's monthly quota) and behind any request that more members have
asked for; a steady flow of multi-requester requests can delay
single-requester ones. Each ask costs a unit, so pushing a request ahead
is paid and bounded. The short pipeline below bounds the backlog behind
the slots. The cron counts requesters per open request each tick, which is
cheap while the open pool is small.

**Global budget.** The source key's cap is the budget, read from Worker
vars, not code:

- `MUSIC_SOURCE_MAX_CONCURRENT_JOBS` (1–8, default the source config's
  owner default of 1) sets the slots held at once. A job holds its slot
  while the source may still be fetching, not while NNTune pulls the
  finished files. Admission keeps at most two unfinished member jobs per
  slot.
- `MUSIC_SOURCE_MAX_JOBS_PER_HOUR` (1–600, default 12) caps new member
  jobs admitted in any rolling hour. Retries of an admitted job are
  bounded by its attempt limit, not by this cap. Ready-check follow-ups,
  their retries and their weekly rechecks count toward the same cap and
  together take at most half of it, rounded down (amended 2026-12-24).
  At a cap of 1 they run only while no request that can be admitted is
  waiting; while paid members are off, only the owner's own requests can.
  Half is a ceiling for follow-ups, not a guarantee. When an hourly check
  starts slightly earlier than the one before, last hour's jobs still
  count, and members take the room as it frees up. While members keep
  asking for the whole cap, follow-ups can then wait until demand drops.
  This is intended: members come first, and the rolling cap holds.

Staging sets both through repository variables of the same names; the
deploy refuses values outside those ranges. Production runs four
concurrent jobs, set in `ci/production-launch-config.py`. Raising
the cap at the source is then a variable change and a redeploy.

## Consequences

- Admission, not the tick order, carries demand ordering: the tick keeps
  its priority-then-age order, and the pipeline it sees stays short.
- The auto-popular feed keeps its own cap and lower priority.
- Admin routes, unlimited requests and retry stay with the configured
  owner; other admins get the member's 404. The owner cannot join a
  request a member already holds, so the owner's progress view and retry
  never cover member requests.
- Admission runs just before the tick's run lease. Two overlapping cron
  runs could each admit one room's worth; the slot check inside the lease
  still bounds concurrent fetches.
- The completion callback uses the same store as the cron, so it wakes
  member jobs too.
