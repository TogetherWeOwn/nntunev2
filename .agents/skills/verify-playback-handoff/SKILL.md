---
name: verify-playback-handoff
description: Model-check that moving playback between a member's devices never starts a second device while another one sounds. Use before and after any change to the device handoff SQL in workers/api/src/member_devices.rs or to device sync and Play here in apps/web/src/lib/player/connect.svelte.ts.
---

**The promise:** a second device never starts while another one of the member's devices sounds or may still start. If it breaks, one member hears two songs at once, and the device that lost the stream stops in the middle of a song. Only the member can choose otherwise, with "Play here anyway".

`PlaybackHandoff.tla` models one member's devices, and TLC, the TLA+ model checker, tries every order of its steps. A test tries only the orders someone wrote down.

## Check a change

Your change matters here if it touches a row of the [coverage table](#coverage). You need Python 3 and Java 11 or newer. The first run downloads the pinned TLC release and checks its hash.

```sh
python3 .agents/skills/verify-playback-handoff/check.py              # about 26 minutes on 16 cores
python3 .agents/skills/verify-playback-handoff/check.py --self-test  # also removes each guard in turn, a few minutes more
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

**A real bug or a wrong model?** Replay the steps on the real code. API steps go in `member_handoffs_start_one_device_only_after_every_other_has_paused` in `workers/api/tests/catalogue_store_postgres.rs`. Player steps go in `apps/web/src/lib/player/connect.queue-handoff.test.ts`. If the real code takes every step, it is a bug: fix the code. If it cannot take one of them, correct that step in the model and say why in a comment. Never change `OneDevicePlays` or `OnlyWhatWasChosen` to make a run pass.

## Coverage

Sync commit: the one that adds the type `Press` to `apps/web/src/lib/player/mediaController.ts` (#3515).

| File | Code | Model step | Digest |
| --- | --- | --- | --- |
| `workers/api/src/member_devices.rs` | `UPSERT_SQL` | Upsert, Evict | `9f776ba53b83` |
| `workers/api/src/member_devices.rs` | `STEP_SQL` | Step | `313fd7e9e5d2` |
| `workers/api/src/member_devices.rs` | `BESIDE_SQL` | Step | `8f35b18a5a89` |
| `workers/api/src/member_devices.rs` | `HANDOFF_SQL` | Request | `ae10612b7e20` |
| `workers/api/src/member_devices.rs` | `CANCEL_SQL` | Cancel | `3829ea3675dd` |
| `workers/api/src/member_devices.rs` | `REMOVE_SQL` | Leave, SignOff | `6cba07ddfbde` |
| `workers/api/src/worker_entry.rs` | `device_sync` | Upsert, then Step | `5f9739dfb2a6` |
| `apps/web/src/lib/player/connect.svelte.ts` | `localState` | Send | `76d0aa24ddfa` |
| `apps/web/src/lib/player/connect.svelte.ts` | `receive` | Receive, Finish | `fabc105a15e4` |
| `apps/web/src/lib/player/connect.svelte.ts` | `sync` | Send, Lose | `0fb8130325a2` |
| `apps/web/src/lib/player/connect.svelte.ts` | `expire` | Pause, Evict | `940710bbbb84` |
| `apps/web/src/lib/player/connect.svelte.ts` | `goOn` | Request | `069e6d44c2a6` |
| `apps/web/src/lib/player/connect.svelte.ts` | `start` | Leave | `8f3177384de6` |
| `apps/web/src/lib/player/connect.svelte.ts` | `handOff` | Request | `5d63bddaf103` |
| `apps/web/src/lib/player/connect.svelte.ts` | `reclaim` | Request, Resume | `a099924c1afc` |
| `apps/web/src/lib/player/connect.svelte.ts` | `bringBack` | Request | `3cfbf8e51f5d` |
| `apps/web/src/lib/player/connect.svelte.ts` | `take` | Request | `d7b56fa400d8` |
| `apps/web/src/lib/player/connect.svelte.ts` | `arrange` | Request | `ad6324efd9d7` |
| `apps/web/src/lib/player/connect.svelte.ts` | `waitsForSolo` | Request | `72ad22680245` |

Each Rust constant is one SQL statement, so each is one step in the model. A player step is code that runs without an `await`.

**Bounds.** Two devices with three moves, two devices with two moves and one departure, the same with play pressed at any time, two devices with two moves and play pressed at any time, and two devices with one move, one departure, play pressed at any time and one late sync. `--self-test` adds a late sync with two moves and no departure. Three devices with one move, once with a late sync and once with a departure and play pressed at any time. In the runs with a departure the page can be back and play before its sign-off reaches the database. The first of them is repeated for players from before `heard`, whose sign-offs arrive in time.

In six more runs the first device plays alone and the others open later. Two devices with two moves, one departure and play pressed at any time. Two devices with one move and two departures, and the same with one departure and a late sync. Three devices with one move and one departure. In the other two the member can also start anyway: two devices with two moves, and three devices with one. There it is out of reach from the start, `OnlyWhatWasChosen` holds, and `OneDevicePlays` must break.

A device can lose any request or reply.

**Assumptions**

- A device that knew at its last sync that another page is there stops by itself before the API drops it. One that was alone plays on out of reach until it is back or its song ends. The API keeps its name, and a start elsewhere waits until that device reports a pause or signs off, unless the member starts anyway. A page from before that limit, or one that last reported a pause and was then played offline, leaves no name, and both can sound.
- A player never starts by itself while it waits for such a name, however long that takes. A player or an API from before `solo` waits 45 seconds.
- A sign-off can arrive at any time, because the database carries out what the API gave up on. The same is true of a sync, but the model has none on its way once the API drops a device after 45 silent seconds.
- A paused device knows that another one is live. One that still believes it is alone learns it within 15 seconds. Until then it resumes without asking, and the lease refuses it once the other one has started.
- Every start goes through a handoff. A player starts by itself only when nobody can answer: the API has dropped the device it waits for, or device sync has not answered for 8 seconds, or for two syncs in a row when the player knows of no other device. Then the start route must say that nobody else plays, after it asked the others to pause. If that route cannot say, the player waits 43 seconds when another device still played at the last answer. A page that is back says so on that route before it sounds. If nobody answers for 8 seconds it starts all the same, and until the API hears from it, its late sign-off still counts.
- Every player sends `heard`, the newest handoff its last reply settled, and `visit`, how often its page has signed off, unless the run says otherwise. A sign-off without `visit` counts whenever it arrives. A player from before that field can overlap for up to 2 seconds when playback leaves it, if play is pressed during the move or a sync is late.
- In the runs without "play pressed at any time", a paused device plays again only while no move is under way, and the next move either starts from that device or comes after its next sync.
- In the runs without "a late sync", requests from one device reach the database in the order the device sent them.

**One stream.** The model is an account whose plan has one stream, as every plan has now. With more, or while more still play after the owner lowered the plan, a second device may sound beside the first, and the promise is that none starts beyond what the plan allows. The slot choice under the account lock keeps that one (`choose_lease_slot` with `SOUNDING_SQL`), not the order of messages. `plan_streams_postgres_tests.rs` in `workers/api/src` and the player tests named "with two streams" cover it. What a handoff then leaves out (`$9` in `HANDOFF_SQL`, `CONCERNS_SQL`) is not in the model.

**Not covered:** pages from other versions, which the API pauses and refuses by itself (`BESIDE_SQL`), a start and a player while only device sync fails (`STOP_OTHERS_SQL`, `UNSYNCED_SQL`), a member with more than seven such names, a late sync from a device that played alone, if another page closes and opens again before that sync arrives, a third device that asks and cancels, or gets lost, before a player that the member just told to start anyway has heard of it (the lost device is then not told to stop when it is back), a member who pauses that player, moves the lost device's music there, cancels and presses play while the first sync of the lost device and one of that player both still run (it then sounds beside the other until its next sync), a name that ends 25 hours after its device was last heard of and a player that no longer waits after 24, which track, position and queue move, plain Play and Pause sent to another device, the stream lease's own refusals, which the player asks about before a request, a member with more than eight open pages, where the API can drop one that still plays, account changes, and how long a step takes.

## Players from before the last two guards

A player without `AsksAfterPause` and `AsksAfterLeaving` resumes without asking after the API stopped waiting for it. Beside one, a move can start a second device while a third one plays again, or while a page that the browser brought back plays on. Both sound until that player's next sync.

## Update the model

1. Compare each `MOVED` row with its step in `PlaybackHandoff.tla`, and correct the step if it no longer describes the code.
2. For a new guard, add a constant to the model and its clause to `GUARDS`.
3. Run `check.py --self-test`. Each guard must break the model when it is removed.
4. Replace the coverage table with the output of `check.py --digests`, and set the sync commit to the commit you compared. Do both only after steps 1 to 3.

The pstack `/maintain-formal-verification-skill` skill covers changes that nobody rechecked. The digests are the record that survives a squash merge.
