---
name: verify-playback-handoff
description: Model-check that moving playback between a member's devices never starts a second device while another one sounds. Use before and after any change to the device handoff SQL in workers/api/src/member_devices.rs or to device sync and Play here in apps/web/src/lib/player/connect.svelte.ts.
---

**The promise:** a second device never starts while another one of the member's devices sounds or may still start. If it breaks, one member hears two songs at once, and the device that lost the stream stops in the middle of a song.

`PlaybackHandoff.tla` models one member's devices, and TLC, the TLA+ model checker, tries every order of its steps. A test tries only the orders someone wrote down.

## Check a change

Your change matters here if it touches a row of the [coverage table](#coverage). You need Python 3 and Java 11 or newer. The first run downloads the pinned TLC release and checks its hash.

```sh
python3 .agents/skills/verify-playback-handoff/check.py              # about 13 minutes on 8 cores
python3 .agents/skills/verify-playback-handoff/check.py --self-test  # also removes each guard in turn, about 14 minutes
```

`check.py` looks for each guard clause in the real source. A clause that is gone is switched off in the model, so TLC shows what can go wrong without it.

| Line | What to do |
| --- | --- |
| `ok` | Nothing. |
| `BROKEN` | Read the steps under it with the pstack `/statechart` skill, then replay them in a test, see below. |
| `GONE` | A guard clause was removed or rewritten. If you only rewrote it, put the new text in `GUARDS` in `check.py`. |
| `MOVED` | Covered code changed. Compare it with its model step, see [update the model](#update-the-model). |
| `STALE` | A run that must break the model did not. The model lost a behavior, or your change made that guard unnecessary. |
| `ERROR` | TLC did not finish. Its last output follows. |

The exit code is 0 when the promise holds, 1 when it breaks, and 2 when the check needs work.

**A real bug or a wrong model?** Replay the steps on the real code. API steps go in `member_handoffs_start_one_device_only_after_every_other_has_paused` in `workers/api/tests/catalogue_store_postgres.rs`. Player steps go in `apps/web/src/lib/player/connect.queue-handoff.test.ts`. If the real code takes every step, it is a bug: fix the code. If it cannot take one of them, correct that step in the model and say why in a comment. Never change `OneDevicePlays` to make a run pass.

## Coverage

Sync commit: `2a6aebb05cb7cc374a3ff40bdce6966c49d50990`.

| File | Code | Model step | Digest |
| --- | --- | --- | --- |
| `workers/api/src/member_devices.rs` | `UPSERT_SQL` | Upsert, Evict | `eb44cbec1f4c` |
| `workers/api/src/member_devices.rs` | `STEP_SQL` | Step | `923999f94a45` |
| `workers/api/src/member_devices.rs` | `HANDOFF_SQL` | Request | `60544e5843fc` |
| `workers/api/src/member_devices.rs` | `REMOVE_SQL` | Leave, SignOff | `29abf1ad4f7c` |
| `workers/api/src/worker_entry.rs` | `device_sync` | Upsert, then Step | `da5a79ee3031` |
| `apps/web/src/lib/player/connect.svelte.ts` | `localState` | Send | `76d0aa24ddfa` |
| `apps/web/src/lib/player/connect.svelte.ts` | `receive` | Receive, Finish | `a910ac247f2e` |
| `apps/web/src/lib/player/connect.svelte.ts` | `sync` | Send, Lose | `89cc3af235b0` |
| `apps/web/src/lib/player/connect.svelte.ts` | `expire` | Pause, Evict | `c145b60ce41c` |
| `apps/web/src/lib/player/connect.svelte.ts` | `goOn` | Request | `c7a447ef3c56` |
| `apps/web/src/lib/player/connect.svelte.ts` | `start` | Leave | `5c5b34d6ad62` |
| `apps/web/src/lib/player/connect.svelte.ts` | `handOff` | Request | `82c536374b9e` |
| `apps/web/src/lib/player/connect.svelte.ts` | `reclaim` | Request, Resume | `b8bb7c096f77` |
| `apps/web/src/lib/player/connect.svelte.ts` | `bringBack` | Request | `16a97d167e33` |
| `apps/web/src/lib/player/connect.svelte.ts` | `take` | Request | `2908ffcc94e4` |
| `apps/web/src/lib/player/connect.svelte.ts` | `arrange` | Request | `7a26d2ef1f2d` |

Each Rust constant is one SQL statement, so each is one step in the model. A player step is code that runs without an `await`.

**Bounds.** Two devices with three moves, two devices with two moves and one departure, the same with play pressed at any time, two devices with two moves and play pressed at any time, and two devices with one move, one departure, play pressed at any time and one late sync. `--self-test` adds a late sync with two moves and no departure. Three devices with one move, once with a late sync and once with a departure and play pressed at any time. In the runs with a departure the page can be back and play before its sign-off reaches the database. The first of them is repeated for players from before `heard`, whose sign-offs arrive in time. A device can lose any request or reply.

**Assumptions**

- A device that sounds knew at its last sync that another page is there, so it stops by itself before the API drops it. One that was alone, or a page from before that limit, plays on out of reach. Then both sound until it is back or its song ends. A sign-off can arrive at any time, because the database carries out what the API gave up on. The same is true of a sync, but the model has none on its way once the API drops a device after 45 silent seconds.
- A paused device knows that another one is live. One that still believes it is alone learns it within 15 seconds. Until then it resumes without asking, and the lease refuses it once the other one has started.
- Every start goes through a handoff. A player starts by itself only when nobody can answer: the API has dropped the device it waits for, or device sync has not answered for 8 seconds, or for two syncs in a row when the player knows of no other device. Then the start route must say that nobody else plays, after it asked the others to pause. If that route cannot say, the player waits 43 seconds when another device still played at the last answer. A page that is back says so on that route before it sounds. If nobody answers for 8 seconds it starts all the same, and until the API hears from it, its late sign-off still counts.
- Every player sends `heard`, the newest handoff its last reply settled, and `visit`, how often its page has signed off, unless the run says otherwise. A sign-off without `visit` counts whenever it arrives. A player from before that field can overlap for up to 2 seconds when playback leaves it, if play is pressed during the move or a sync is late.
- In the runs without "play pressed at any time", a paused device plays again only while no move is under way, and the next move either starts from that device or comes after its next sync.
- In the runs without "a late sync", requests from one device reach the database in the order the device sent them.

**Not covered:** pages from other versions, which the API pauses and refuses by itself (`BESIDE_SQL`), a start and a player while only device sync fails (`STOP_OTHERS_SQL`, `UNSYNCED_SQL`), which track, position and queue move, plain Play and Pause sent to another device, the stream lease's own refusals, which the player asks about before a request, a member with more than eight open pages, where the API can drop one that still plays, account changes, and how long a step takes.

## Players from before the last two guards

A player without `AsksAfterPause` and `AsksAfterLeaving` resumes without asking after the API stopped waiting for it. Beside one, a move can start a second device while a third one plays again, or while a page that the browser brought back plays on. Both sound until that player's next sync.

## Update the model

1. Compare each `MOVED` row with its step in `PlaybackHandoff.tla`, and correct the step if it no longer describes the code.
2. For a new guard, add a constant to the model and its clause to `GUARDS`.
3. Run `check.py --self-test`. Each guard must break the model when it is removed.
4. Replace the coverage table with the output of `check.py --digests`, and set the sync commit to the commit you compared. Do both only after steps 1 to 3.

The pstack `/maintain-formal-verification-skill` skill covers changes that nobody rechecked. The digests are the record that survives a squash merge.
