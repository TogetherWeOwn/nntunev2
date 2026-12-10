# Ripping detector

The detector records how each member's plays look and lists members whose week shows a ripping pattern. It is log-only:
it takes no action on any account, and nothing reads it except the admin suspects list. The owner wants it tuned against
real listening before any account is touched. Setting and runbook: [ops](../ops.md#ripping-detector-log-only).

## What is recorded

One `play_signals` row per play on the browser media relay (`/v1/plays/media`), only while the `ripping_detector`
setting is on: the play's first request time in milliseconds, how many range requests it took, how many started past
byte 0 (`seeks`), how many came more than 40 seconds after the previous one (`pauses`), and the network number
Cloudflare reports. No address is stored. Rows are deleted 30 days after the play began and go with the member. Delivered audio is not copied: the suspects
read joins the ledger, so its hours are audio the relay delivered, not audio the member heard.

The relay sees range requests, not the player. A play served by one long request shows no pause and no seek however the
member used the pause button, so those two counts under-report on today's player. That is the main thing tuning has to
settle.

## Patterns

The thresholds live in [`ripping.rs`](../../workers/api/src/ripping.rs); the replay tests in `ripping/tests.rs` run each
pattern and a set of real-member shapes through the same code.

| Pattern | Shows when, within the last 7 days |
|---|---|
| `round_the_clock` | audio in 20 or more different UTC hours on each of 3 days in a row |
| `all_day` | 20 or more hours of audio started on each of 3 days in a row |
| `sequential_albums` | 8 or more whole releases in one day, every track played 95% or more, in release order |
| `no_breaks` | 40 or more hours with no repeated track, no seek and no pause |
| `machine_regular` | 100 or more track-to-track start gaps with a standard deviation under 50 ms |
| `hosting_network` | half or more of the plays, at least 10, came from a cloud or hosting network |

Either `round_the_clock` or `all_day`, or any two of the listening patterns together, lists the member as strong. The network
pattern never adds strength: a member behind a VPN shows `hosting_network` alone and stays weak. The hosting list is
ASNs of cloud and VPN providers, so a corporate network on one is flagged the same way. `machine_regular` is judged
per run of plays; a silence of 30 minutes starts a new run.

## Rules recorded for later, not built

The owner decided these on 2026-12-09 and asked for them to be written down only. Nothing here exists in code, and
none of it may be built before the owner says detection is good.

- **(a)** 20 or more hours of play a day for 3 days in a row is ripping.
- **(b)** A disabled member's subscription is cancelled at once, with no refund. Only an admin can re-enable.
- **(c)** Zero tolerance on invites: when an invitee is disabled, the direct inviter is disabled too, one level up
  only. Admin accounts and TWO Music's account are exempt.
- **(d)** Bans use only the email and the invite chain. Never card data.
