---
name: verify-playback-handoff
description: Model-check that moving playback between a member's devices never starts a second device while another one sounds. Use before and after any change to the device handoff SQL in workers/api/src/member_devices.rs or to device sync and Play here in apps/web/src/lib/player/connect.svelte.ts.
---

**The promise:** a second device never starts while another one of the member's devices sounds or may still start. If it breaks, one member hears two songs at once, and the device that lost the stream stops in the middle of a song.

`PlaybackHandoff.tla` models one member's devices, and TLC, the TLA+ model checker, tries every order of its steps. A test tries only the orders someone wrote down.

## Check a change

Your change matters here if it touches a row of the [coverage table](#coverage). You need Python 3 and Java 11 or newer. The first run downloads the pinned TLC release and checks its hash.

```sh
python3 .agents/skills/verify-playback-handoff/check.py              # about 80 seconds on 8 cores
python3 .agents/skills/verify-playback-handoff/check.py --self-test  # also removes each guard in turn
```

`check.py` looks for each guard clause in the real source. A clause that is gone is switched off in the model, so TLC shows what can go wrong without it.

| Line | What to do |
| --- | --- |
| `ok` | Nothing. |
| `BROKEN` | Read the steps under it with the pstack `/statechart` skill, then replay them in a test, see below. |
| `GONE` | A guard clause was removed or rewritten. If you only rewrote it, put the new text in `GUARDS` in `check.py`. |
| `MOVED` | Covered code changed. Compare it with its model step, see [update the model](#update-the-model). |
| `STALE` | A run that must break the model did not. The model lost a behavior, or your change fixed a known gap. |
| `ERROR` | TLC did not finish. Its last output follows. |

The exit code is 0 when the promise holds, 1 when it breaks, and 2 when the check needs work.

**A real bug or a wrong model?** Replay the steps on the real code. API steps go in `member_handoffs_start_one_device_only_after_every_other_has_paused` in `workers/api/tests/catalogue_store_postgres.rs`. Player steps go in `apps/web/src/lib/player/connect.queue-handoff.test.ts`. If the real code takes every step, it is a bug: fix the code. If it cannot take one of them, correct that step in the model and say why in a comment. Never change `OneDevicePlays` to make a run pass.

## Coverage

Sync commit: `d53960456309685353696eb4e0413ab4e5e51ca0`.

| File | Code | Model step | Digest |
| --- | --- | --- | --- |
| `workers/api/src/member_devices.rs` | `UPSERT_SQL` | Upsert, Evict | `04a03a116c2a` |
| `workers/api/src/member_devices.rs` | `STEP_SQL` | Step | `8f6898b8ade5` |
| `workers/api/src/member_devices.rs` | `HANDOFF_SQL` | Request | `a15f0ee383c9` |
| `workers/api/src/member_devices.rs` | `REMOVE_SQL` | Leave | `4edba4d04d62` |
| `workers/api/src/worker_entry.rs` | `device_sync` | Upsert, then Step | `2792edc5dd3f` |
| `apps/web/src/lib/player/connect.svelte.ts` | `localState` | Send | `76d0aa24ddfa` |
| `apps/web/src/lib/player/connect.svelte.ts` | `receive` | Receive, Finish | `c44144270852` |
| `apps/web/src/lib/player/connect.svelte.ts` | `sync` | Send, Lose | `75295e49ac66` |
| `apps/web/src/lib/player/connect.svelte.ts` | `handOff` | Request | `a39b3731f0a8` |
| `apps/web/src/lib/player/connect.svelte.ts` | `reclaim` | Request, Resume | `57ee4ae4e062` |

Each Rust constant is one SQL statement, so each is one step in the model. A player step is code that runs without an `await`.

**Bounds.** Two devices with three moves, and two devices with two moves and one departure. A device can lose any request or reply.

**Assumptions**

- A device that sounds syncs at least every 45 seconds, unless the handoff still waits for it.
- Pressing play again on a paused device happens while no move is under way, and the next move either starts from that device or comes after its next sync.
- Requests from one device reach the database in the order the device sent them.

**Not covered:** which track, position and queue move, plain Play and Pause sent to another device, the stream lease's own refusals, account changes, and how long a step takes.

## Known gaps

`check.py` keeps both of these broken on purpose, so that you notice when one is fixed.

- **Play pressed on the old device while a move is under way.** The API lets the new device start once the old one reports itself paused. If the member presses play there before it has heard of the move, both sound until its next sync.
- **A late sync.** A sync the player gave up on can reach the database after a newer one. Its old "paused" then counts as the answer to a newer move.

## Update the model

1. Compare each `MOVED` row with its step in `PlaybackHandoff.tla`, and correct the step if it no longer describes the code.
2. For a new guard, add a constant to the model and its clause to `GUARDS`.
3. Run `check.py --self-test`. Each guard must break the model when it is removed.
4. Replace the coverage table with the output of `check.py --digests`, and set the sync commit to the commit you compared. Do both only after steps 1 to 3.

The pstack `/maintain-formal-verification-skill` skill covers changes that nobody rechecked. The digests are the record that survives a squash merge.
