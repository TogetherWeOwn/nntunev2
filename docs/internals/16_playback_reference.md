# Playback reference

The web player is the reference for every NNTune client. This page says what each control does. The same
rules, as steps with exact results, are in
[`fixtures/client-playback/scenarios.json`](../../fixtures/client-playback/scenarios.json). If the two
disagree, the scenarios win, because the web player's tests run them.

## State

A client is always in one state that a listener can see:

- **Queue**: songs in order. A song is in it once. Songs that played stay in it, before the current one.
- **Current song**: one song in the queue, or none when the queue is empty.
- **Playback**: playing or paused.
- **Position**: seconds into the current song.
- **Repeat**: off, queue or one.

Two rules hold after every action. At most one song sounds. A song is opened on the server only when it
is about to play, so selecting a song while paused opens nothing and counts no play.

## Controls

| Control | Web key | While playing | While paused |
| --- | --- | --- | --- |
| Play / Pause | `K`, Space | Pauses at the position | Goes on from the position. From the end of the song, starts it again |
| Next | `N` | Plays the next song | Selects the next song at 0, paused |
| Previous | `P` | From 3 seconds on, restarts the song. Before that, plays the previous song | Selects the previous song at 0, paused, at any position |
| Restart | `0` | Goes to 0 and keeps playing | Goes to 0 and stays paused |
| Jump back / forward | `J` / `L` | Moves 10 seconds, no further than the start or end | The same, and stays paused |
| Seek bar | | Goes to the position and keeps playing | Goes to the position and stays paused |
| Shuffle | `S` | Reorders only the songs after the current one | The same |
| Repeat | `R` | Off, then queue, then one, then off | The same |
| Volume, mute | `Shift+↑` / `Shift+↓`, `M` | Applies at once and stays for the next songs. A key press moves it 5% | The same |
| Speed | | 0.5 to 2 times. Applies at once and stays for the next songs | The same |
| Sleep at end of track | | Stops at the end of this song, then turns itself off | The same |

Restart, jump and the seek bar do nothing until the current song has been opened, for example after a
reload. On the web the same goes for mute, volume, speed and sleep at end of track.

Next and Previous never wrap, even with repeat on. Next does nothing on the last song. On the first song,
Previous restarts the song if it is playing and the position is at least 3 seconds. Before 3 seconds
or while paused, it does nothing. Lock screen and headset controls follow the rules for Play, Pause,
Next, Previous and seek above.

## Queue

- **Play on an album or playlist** resumes the paused song at its current position if it belongs
  to the playable songs in that list. The queue stays as it was and the player does not open the song again.
  Otherwise, Play puts the playable songs in order after the current song.
  Songs that were next stay behind them. Play starts the first playable song that is not hidden.
  If all playable songs are hidden, Play starts the first playable song.
- **Picking a song in a list** queues the whole list and starts that song.
- **Picking a song in the queue** plays it and leaves the order alone.
- **Play next** puts a song right after the current one. A song that is already queued moves there.
- **Add to queue** puts a song at the end. A song that is already queued stays where it is.
- **Moving songs**, the current one included, never interrupts playback. The new order plays from there.
- **Removing another song** never interrupts playback.
- **Removing the current song** stops playback and selects the song that took its place, or the new last
  song. It stays paused.
- **Clear** stops playback and empties the queue.
- **Hidden songs** stay in the queue. Next, Previous and the end of a song skip them.
  A hidden song that the listener picks still plays.
- **Reopening** restores the order and the current song, paused at 0. The web player keeps this for as
  long as the browser tab lives.

## When a song ends

The first line that applies decides:

1. The sleep timer is due: stop at the end of this song.
2. Repeat one: play the song again from 0.
3. A later song in the queue is not hidden: play it from 0.
4. Repeat queue: play the first song that is not hidden.
5. Otherwise: stop at the end of this song. It stays selected.

On the web, moving the seek bar to the very end while playing does not count as an end for sleep at end of
track. Lines 2 to 5 decide what follows, usually the next song, and the timer waits for the next end.

With autoplay on, similar songs join the queue while the last one plays, so line 3 applies.

When the current song is fully buffered, the web player can request the next song a few seconds early.
If the server accepts, the player uses that one request. If the server refuses, the current song keeps
playing and the player asks again at the end. Without an early request, it asks only at the end.
If the server still refuses, the current song stays selected, paused at its end. The listener can pick
the next song again. A refused Next during playback leaves the current song playing.

## Test another client

1. Give the client the songs and releases in `library`. Any audio of the given length will do. A song with
   `available: false` must be listed but not playable.
2. For each scenario, start signed in and online on one device, with autoplay, crossfade and the sleep
   timer off, speed 1, repeat off and nothing hidden. Then set up `given`.
3. Do each step in order. After each one, compare the client with **all** of `expect`.

`position` is in seconds, and `"end"` is the length of the song. Compare it exactly where the test controls
the clock. On a real device allow 2 seconds, and for `previous` check the 3 second limit from both sides.

`opens` lists song IDs in request order. Count early requests, refusals and retries. If the client
can't show requests, skip `opens` and say so. Only check the fields in `expect`.

For `finish` with `buffered: true`, buffer the whole current song before the last 5 seconds and let the
server reply before the song ends. With `buffered: false`, keep part of the song outside the buffer so
the player waits until the end to request the next song. If the step omits `buffered`, either works.

With `upcomingReordered`, check that the queue through the current song stays unchanged and the same
songs follow it in any order except the one in `queue`. For Shuffle, choose a random input that should
move a song. If you cannot control the input, repeat the step as the table says. A single shuffle can
leave the order unchanged by chance.

| Step | Meaning |
| --- | --- |
| `play`, `pause`, `next`, `previous`, `restart`, `jump-back`, `jump-forward`, `clear`, `sleep-at-end-of-song` | Use that control once |
| `press-repeat` | Press Repeat once |
| `system-next` | Press Next on the lock screen or a headset once |
| `system-previous` | Press Previous on the lock screen or a headset once |
| `shuffle-upcoming` | Press Shuffle and check all of `expect` after each press. Retry only if the order stayed the same and every other check passed. Fail after 10 unchanged orders. |
| `seek` | Drag the seek bar to `to` seconds |
| `set-volume`, `press-mute`, `set-speed` | Set the volume (0 to 1) or speed to `to`, or press Mute once |
| `pick`, `remove` | Pick or remove `song` in the queue |
| `move` | Move `song` in the queue to place `to`, counted from 0 |
| `play-release` | Press Play on album `release` (resume if the paused song belongs to it), or pick the song `from` in it |
| `play-playlist` | Press Play on a playlist containing `songs` in order. Resume if the paused song belongs to the playable list |
| `play-next`, `add-to-queue` | Use that action on each of `songs` |
| `hide` | Hide `songs` for this listener |
| `listen` | Let `seconds` of the song play |
| `finish` | Let the song play to its end. To save time, seek to 5 seconds before the end first |
| `refuse` | From now on the server refuses to open `songs`, and only those |
| `reopen` | Web: reload the tab. App: close and open it, or install an update over it |

The web runner is
[`clientPlaybackScenarios.test.ts`](../../apps/web/src/lib/player/clientPlaybackScenarios.test.ts). It
drives the real player with a media element that it controls: `pnpm test clientPlaybackScenarios` in
`apps/web`. A change to how the web player behaves changes the scenarios and this page in the same pull
request.
