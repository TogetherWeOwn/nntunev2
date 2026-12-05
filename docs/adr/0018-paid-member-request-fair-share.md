# ADR 0018: Paid-member requests, fair share and request counting

Status: accepted (2026-12-05). Dormant until `REQUEST_FULFILMENT_PAID_MEMBERS`
is on. That one switch opens the member request routes and the queue's
member admission; paid tiers still need their `track_requests` feature row
enabled.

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
member one unit too. Asking again for a request you already support is
free. The quota resets at the start of each UTC month.

**Deduplication.** One fetch serves every request on a target. Each
supporter is charged under the rule above and gets a notice when it is
ready.

**Member status.** Members see only `queued`, `fetching`, `ready` or
`not_found` (shown as "Couldn't find this one"). No status, error or
label names the music source.

**Fair share.** The five-minute cron admits open requests into the job
queue. Each request counts against its first supporter who is not
scheduled for deletion. Each admission goes to the member with the fewest
unfinished jobs, and ties go to the oldest waiting request
(`request_fulfilment::fair_share::pick`). A member alone may use the whole
budget, but a heavy backlog never delays another member's next request by
more than the short pipeline below.

**Global budget.** The source key's cap is the budget, read from Worker
vars, not code:

- `MUSIC_SOURCE_MAX_CONCURRENT_JOBS` (1–8, default the source config's
  owner default of 1) sets the slots held at once. Admission keeps at
  most two unfinished member jobs per slot.
- `MUSIC_SOURCE_MAX_JOBS_PER_HOUR` (1–600, default 12) caps member jobs
  admitted in any rolling hour.

Staging sets both through repository variables of the same names. Raising
the cap at the source is then a variable change and a redeploy.

## Consequences

- Admission, not the tick order, carries fairness: the tick keeps its
  priority-then-age order, and the pipeline it sees stays short.
- The auto-popular feed keeps its own cap and lower priority.
- Admin routes, unlimited requests and retry stay with the configured
  owner; other admins get the member's 404. The owner cannot join a
  request a member already holds, so the owner's progress view and retry
  never cover member requests.
- In member mode, the source's completion callback cannot see non-owner
  jobs, so those jobs rely on the normal poll.
