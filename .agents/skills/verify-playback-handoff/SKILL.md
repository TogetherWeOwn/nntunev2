---
name: verify-playback-handoff
description: Model-check that moving playback between a member's devices never starts a second device while another one sounds. Use before and after any change to the device handoff SQL in workers/api/src/member_devices.rs or to device sync and Play here in apps/web/src/lib/player/connect.svelte.ts.
---

**The promise:** a second device never starts while another one of the member's devices sounds or may still start. If it breaks, one member hears two songs at once, and the device that lost the stream stops in the middle of a song.

`PlaybackHandoff.tla` models one member's devices, and TLC, the TLA+ model checker, tries every order of its steps. A test tries only the orders someone wrote down.

## Check a change

Your change matters here if it touches a row of the [coverage table](#coverage). You need Python 3 and Java 11 or newer. The first run downloads the pinned TLC release and checks its hash.

```sh
python3 .agents/skills/verify-playback-handoff/check.py              # about 3 minutes on 8 cores
python3 .agents/skills/verify-playback-handoff/check.py --self-test  # also removes each guard in turn, about 7 minutes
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

Sync commit: `c05fa6d501fa32190ca94cb423f5f7967fcefd3d`.

| File | Code | Model step | Digest |
| --- | --- | --- | --- |
| `workers/api/src/member_devices.rs` | `UPSERT_SQL` | Upsert, Evict | `04a03a116c2a` |
| `workers/api/src/member_devices.rs` | `STEP_SQL` | Step | `a445d89d852d` |
| `workers/api/src/member_devices.rs` | `HANDOFF_SQL` | Request | `a15f0ee383c9` |
| `workers/api/src/member_devices.rs` | `REMOVE_SQL` | Leave | `4edba4d04d62` |
| `workers/api/src/worker_entry.rs` | `device_sync` | Upsert, then Step | `bb6548c2a4dd` |
| `apps/web/src/lib/player/connect.svelte.ts` | `localState` | Send | `76d0aa24ddfa` |
| `apps/web/src/lib/player/connect.svelte.ts` | `receive` | Receive, Finish | `59f10c27e0b5` |
| `apps/web/src/lib/player/connect.svelte.ts` | `sync` | Send, Lose | `d0bc8f7a3b90` |
| `apps/web/src/lib/player/connect.svelte.ts` | `handOff` | Request | `a39b3731f0a8` |
| `apps/web/src/lib/player/connect.svelte.ts` | `reclaim` | Request, Resume | `57ee4ae4e062` |

Each Rust constant is one SQL statement, so each is one step in the model. A player step is code that runs without an `await`.

**Bounds.** Two devices with three moves, two devices with two moves and one departure, two devices with two moves and play pressed at any time, and two devices with one move, play pressed at any time and one late sync. `--self-test` adds the last one with two moves. The run with a departure is repeated for players that send no `heard`. A device can lose any request or reply.

**Assumptions**

- A device that sounds syncs at least every 45 seconds, unless the handoff still waits for it.
- Every player sends `heard`, the newest handoff its last reply settled, unless the run says otherwise. A player from before that field can overlap for up to 2 seconds when playback leaves it, if play is pressed during the move or a sync is late.
- In the runs without "play pressed at any time", a paused device plays again only while no move is under way, and the next move either starts from that device or comes after its next sync.
- In the runs without "a late sync", requests from one device reach the database in the order the device sent them.

**Not covered:** which track, position and queue move, plain Play and Pause sent to another device, the stream lease's own refusals, account changes, and how long a step takes.

## Known gaps

`check.py` keeps these broken on purpose, so that you notice when one is fixed. In each, a move does not wait for a device that plays, and both sound until that device's next sync.

- **A third device plays again.** A move from one device to another does not wait for a third one whose row says paused, even if its member pressed play a moment ago.
- **A late sync hides a third device.** A sync the player gave up on puts an old "paused" over that device's newer report. The next move between the other two does not wait for it.
- **A page that left comes back.** A page signs off as it goes. If the browser restores it and play is pressed before its first sync, the move no longer waits for it.

## Update the model

1. Compare each `MOVED` row with its step in `PlaybackHandoff.tla`, and correct the step if it no longer describes the code.
2. For a new guard, add a constant to the model and its clause to `GUARDS`.
3. Run `check.py --self-test`. Each guard must break the model when it is removed.
4. Replace the coverage table with the output of `check.py --digests`, and set the sync commit to the commit you compared. Do both only after steps 1 to 3.

The pstack `/maintain-formal-verification-skill` skill covers changes that nobody rechecked. The digests are the record that survives a squash merge.
