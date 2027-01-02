# Experiment 2: seek cost

**Verdict: missed.** A jump fetches 1.39 MB today, on CD audio with an even bitrate. The target of 100 times less can't be reached without playback that stops after every jump. The best design found here fetches 68 KB, 20 times less, and never stops at 20 Mbps. It is a prototype in this folder. No product code changes.

All 240 single jumps landed on audio that matches an independent decode, sample for sample. So did the quick jumps and drags, except one of today's quick jumps that played nothing before the next jump.

## Results

Each row is 40 jumps to random places in one synthetic track, over a 20 Mbps link with 120 ms to the first byte. Both versions get the same targets.

| | Even CD audio | CD song | 96 kHz, 24-bit song |
| --- | --- | --- | --- |
| Bytes per jump, today | 1,387 KB | 2,092 KB | 5,289 KB |
| Bytes per jump, prototype | 68 KB | 66 KB | 235 KB |
| **Fewer bytes** | **20 times** | **32 times** | **23 times** |
| Median wait for sound | 1,042 to 212 ms | 1,071 to 264 ms | 2,431 to 436 ms |
| Jumps that stop again after they start | 2 to 0 | 1 to 0 | 6 to 0 |
| Jumps that start late, by up to 130 ms | 0 to 0 | 3 to 0 | 0 to 0 |
| Storage bytes per jump | 1,462 to 153 KB | 2,219 to 272 KB | 5,377 to 471 KB |

The "song" tracks have quiet and loud parts, so their bitrate changes. Bytes are the sealed response bodies received by the time the seek call finishes, without HTTP headers. Counted when the sound starts instead, the prototype still fetches 21, 33 and 23 times less.

The storage row predates #3302, which reuses the last chunk and digest page within a play. Both versions now read a little less from storage than shown. The bytes sent to the player are the same.

Ten jumps in one play, one second apart:

| | Even CD audio | CD song | 96 kHz, 24-bit song |
| --- | --- | --- | --- |
| Bytes | 15.9 to 6.2 MB | 24.2 to 5.4 MB | 53.2 to 17.5 MB |
| Longest silence after one jump | 18.4 to 0.3 s | 24.4 to 0.7 s | 20.2 to 0.9 s |

A listener who jumps once and stays ten seconds fetches between 3% more and 15% less than today. That takes 7 requests instead of 2.4 to 2.8.

## The browser's own player

The protected player is off by default in production. Members use the browser's `<audio>` element. CI measured it twice in Chromium 159, with the same 8 jumps each time, in a 4 minute, 35.3 MB synthetic FLAC over a local link held to 20 Mbps and 120 ms to the first byte.

| | No seek table in the file | Seek table every 10 seconds |
| --- | --- | --- |
| Bytes received until sound, mean | 988 KB | 1,424 KB |
| Bytes received until sound, range | 384 to 1,787 KB | 621 to 2,085 KB |
| Requests per jump | 5 to 15 | 0 or 1 |
| Median wait for sound | 1,084 ms | 606 ms |
| Longest wait for sound | 2,335 ms | 953 ms |
| Sound heard after the target | 1 to 25 ms | 1 to 26 ms |

The left channel of the file counts hundredths of a second, so the sound itself names its position. Each reading covers 23 ms of audio. The two runs agree within 2% on mean bytes and median wait. A seek table cuts the median wait by 44%, but this file is synthetic and a jump fetches more. The file differs from the tracks above, so don't compare the two tables closely.

## Why 100 times is out of reach

- **A jump is one 10 second piece.** One hundredth of it is 100 ms of audio.
- **A FLAC frame is 93 ms.** Playback can't start inside a frame. The engine also waits for 100 ms of audio before it plays. With a perfect map of the file and no overhead, that is 52 times less on even CD audio, 90 on the CD song and 77 on the 96 kHz song. An engine that started on a single frame would send 108 to 262 times less, then run out before the next answer arrived.
- **The next audio takes a round trip.** To play on without a stop, the first answer must also cover the 120 ms until the second. That limits any design to 32, 56 and 42 times.
- **Shorter answers stop.** With 100 ms of audio per answer, the prototype reaches 52, 70 and 55 times less. Of its 120 jumps, 116 then stop for up to 345 ms.
- **Storage has its own floor.** Audio is encrypted in 64 KiB chunks, and each read also loads a digest page.

## What goes wrong today

Issue #3299 tracks these. "Today" means the player this experiment measured. Its first fix came later. The player now asks for a piece only where a drag rests, learns where pieces start, and no longer asks for an extra piece after a jump. Once the listener has stayed 2 seconds after a start or jump, it asks for the next piece earlier by the time the last one took to load. With the same seeds, before and after that fix. The 96 kHz song starts from 52.3 MB here and not from the 53.2 MB above, because #3330 changed how the end of a track is cut in between:

| | Even CD audio | CD song | 96 kHz, 24-bit song |
| --- | --- | --- | --- |
| Requests per drag | 61 to 1.8 | 63.4 to 2.6 | 61 to 1.6 |
| Longest silence after a drag | 9.5 to 1.6 s | 19.1 to 2.0 s | 10.0 to 3.0 s |
| Bytes for ten quick jumps | 15.9 to 13.1 MB | 24.2 to 13.8 MB | 52.3 to 36.6 MB |
| Longest silence after a quick jump | 18.4 to 18.4 s | 24.4 to 19.2 s | 20.2 to 17.2 s |

One jump, then 45 seconds of listening, on slower links. Each cell is 40 jumps: how many listens stop again after the sound starts, and their silence added up.

| | Even CD audio | CD song | 96 kHz, 24-bit song |
| --- | --- | --- | --- |
| 3 Mbps | 16 to 16, 28.3 to 28.3 s | 14 to 4, 21.9 to 4.4 s | 40 to 40, 534.9 to 499.0 s |
| 5 Mbps | 8 to 8, 10.2 to 10.2 s | 10 to 2, 2.7 to 1.7 s | 40 to 27, 162.1 to 77.1 s |
| 10 Mbps | 4 to 4, 2.3 to 2.3 s | 1 to 1, 0.6 to 0.6 s | 9 to 9, 14.7 to 14.7 s |
| 20 Mbps | 2 to 2, 0.6 to 0.6 s | 1 to 1, 0.1 to 0.1 s | 5 to 5, 2.0 to 2.0 s |

The 96 kHz song averages 3.7 Mbps, so a 3 Mbps link can't keep it playing.

Whole song from 0:00, no jump, on slower links (`main` to this fix: stops and total silence after sound starts; modelled link and piece server):

| Track and link | `main` | This fix |
| --- | --- | --- |
| Even CD audio, 1.5 Mbps | 12 stops, 33.3 s | 0 stops, 0.0 s |
| Even CD audio, 2 Mbps | 12 stops, 11.1 s | 0 stops, 0.0 s |
| Even CD audio, 2.2 Mbps | 12 stops, 5.1 s | 0 stops, 0.0 s |
| CD song, 1.5 Mbps | 3 stops, 7.6 s | 0 stops, 0.0 s |
| CD song, 2 Mbps | 3 stops, 7.6 s | 0 stops, 0.0 s |
| CD song, 3 Mbps | 2 stops, 2.7 s | 0 stops, 0.0 s |
| 96 kHz, 24-bit song, 3 Mbps | 11 stops, 31.7 s | 11 stops, 28.7 s |
| 96 kHz, 24-bit song, 4 Mbps | 4 stops, 9.8 s | 0 stops, 0.0 s |
| 96 kHz, 24-bit song, 5 Mbps | 4 stops, 5.8 s | 0 stops, 0.0 s |
| 96 kHz, 24-bit song, 6 Mbps | 4 stops, 4.6 s | 0 stops, 0.0 s |
| 96 kHz, 24-bit song, 6.25 Mbps | 3 stops, 3.7 s | 0 stops, 0.0 s |

At 20 Mbps a track start still asks for 1 piece (`[0]`), and all three tracks play cleanly from 0:00.

Then the player began to play a piece while it still arrives (#3255). `run.mjs` now hands over the bytes as the link delivers them. The prototype plays whole answers, so its numbers stay the same. With the same seeds, before and after that change:

| | Even CD audio | CD song | 96 kHz, 24-bit song |
| --- | --- | --- | --- |
| Median wait for sound after a jump, 20 Mbps | 1,042 to 531 ms | 1,071 to 615 ms | 2,432 to 1,036 ms |
| The same, 5 Mbps | 2,670 to 1,106 ms | 2,563 to 1,498 ms | 8,111 to 4,648 ms |
| Listens of 40 that stop, 3 Mbps | 16 to 1 | 4 to 0 | 40 to 40 |
| Listens of 40 that stop, 5 Mbps | 8 to 1 | 2 to 0 | 27 to 0 |
| Longest silence after a quick jump, 20 Mbps | 18.4 to 19.4 s | 19.2 to 19.7 s | 17.2 to 19.0 s |

The last row gets a little worse. The listening clock refills with time, and sound that starts sooner leaves it less time between two quick jumps.

- **It guesses the piece from the average bitrate.** On the CD song, a jump needs 1.7 pieces on average and up to 3.
- **It starts before it has enough.** A jump near the end of a piece plays, then stops for up to 1.2 s until the next piece arrives.
- **Every jump costs at least 10 seconds of the listening clock.** The clock holds 60 seconds, so quick jumps soon wait for it to refill.
- **A drag of the seek bar sends a request for each input event.** That is 60 requests for a one second drag. If the pool admits each request before its cancel arrives, the drag ends in 9 to 19 s of silence. If not, it ends in 1.4 to 2.8 s.

## The prototype

The client asks for a time instead of a piece number. The server reads one 64 KiB chunk near the expected place, reads frame numbers from the FLAC headers and moves closer until it holds the right frame. It returns 400 ms of whole frames and the byte where they end. The client reads on from that byte. How far it reads ahead grows with how long the listener stays.

The shipped engine plays this unchanged. `candidate.patch` is the client half. The server half is `sliceAt` and `sliceFrom` in `server.mjs`. No Rust version exists yet.

400 ms is too short on a slow link. A product version should set the length from the response times it sees. At 10 Mbps with 260 ms to the first byte, this is how many of 40 jumps stop, and the longest stop:

| | Even CD audio | CD song | 96 kHz, 24-bit song |
| --- | --- | --- | --- |
| Today | 3, up to 1,033 ms | 1, up to 1,147 ms | 13, up to 3,201 ms |
| Prototype | 7, up to 27 ms | 4, up to 35 ms | 40, up to 399 ms |

## Repeat it

You need Node 24 and the `flac` command (1.4.3 here). Run these from the repository root. The first run writes about 120 MB of synthetic tracks to `nntune-experiment-2` in the system's temporary folder.

```sh
cd tests/experiment-2
node --no-warnings run.mjs --out results/today.jsonl
node --no-warnings run.mjs --candidate --out results/prototype.jsonl
node --no-warnings run.mjs --candidate --lead-ms 100
node --no-warnings run.mjs --mbps 10 --first-byte-ms 260
node --no-warnings run.mjs --candidate --mbps 10 --first-byte-ms 260
node --no-warnings run.mjs --check-speed
node --no-warnings run.mjs --admit-ms 20
node --no-warnings run.mjs --mbps 3 --listen-ms 45000
```

The speed check plays both CD tracks in full at 1.5× and 2× and fails on clock refusals, playback errors, or stalls.

Repeat runs print the same numbers, because one virtual clock drives the timers, the network and the audio thread. `results/` holds every jump, including the browser's own player in `default-player.jsonl`.

`parity.mjs` checks the piece ranges, sealed sizes, storage reads and pacing in `server.mjs` against the Rust crates. All 67 comparisons match.

```sh
cp ../../Cargo.lock parity/
cargo build --manifest-path parity/Cargo.toml
node parity.mjs parity/target/debug/seek-cost-parity
```

To measure the browser's own player, save this as `apps/web/tests/seek-cost.spec.ts` and run `pnpm --dir apps/web test:e2e seek-cost`. The spec isn't kept, because it measures and checks nothing.

```ts
import { test } from '@playwright/test';

test('measure what a seek costs in the default player', async ({ browser }) => {
	test.setTimeout(900_000);
	const script = '../../../tests/experiment-2/default-player.mjs';
	const { measureDefaultPlayer } = await import(script);
	const rows: unknown[] = await measureDefaultPlayer(() => browser.newPage(), [150, 60, 200, 30, 120, 215, 95, 45]);
	for (const row of rows) console.log(JSON.stringify(row));
});
```

To run the existing player tests on the prototype, apply the patch, test and undo it. All 934 passed. `playback.test.ts` came later and counts whole pieces, so leave it out.

```sh
cd ../..
git apply tests/experiment-2/candidate.patch
pnpm --dir apps/web exec vitest run src/lib/player --exclude '**/engine/playback.test.ts'
git apply --reverse tests/experiment-2/candidate.patch
```

## What is real and what is assumed

- **Real:** the player TypeScript, the shipped WebAssembly engine and worklet, the sealed piece format, and FLAC files made by `flac -5`.
- **Assumed:** the link, 50 ms for each storage read after the first, and 10 ms for the pool to admit a request. Byte counts for single jumps don't depend on them.
- **Not tested:** a real browser with the protected player, a phone, real music, the Worker's CPU time for the frame search, and the live service.
