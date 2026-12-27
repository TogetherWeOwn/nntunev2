# Experiment 5: repeated reads during playback

Protected playback fetches a track in pieces of about 10 seconds. The Stream Worker reads each piece from storage as sealed 64 KiB chunks, plus a digest page that proves them. Before this change, two reads were repeated at every piece edge:

- the chunk that both pieces share, because a piece rarely ends where a chunk ends
- the digest page, because each piece loaded it again

`Reusing` in `workers/stream/src/enrolled_playback/route/reuse.rs` keeps those two reads for the next piece of the same play.

## Result

The target was to remove 99% of the repeated reads during uninterrupted playback. **It passed: 690 repeated reads became 0 across nine cases.** The audio is byte-identical in every case, before and after.

| Case | Repeated reads | Storage requests | MB read |
|---|---|---|---|
| 25 s | 4 → 0 | 6 → 4 | 3.3 → 3.2 |
| 240 s, about 255 kbps | 48 → 0 | 50 → 25 | 9.3 → 7.7 |
| 240 s, about 875 kbps | 48 → 0 | 51 → 26 | 27.9 → 26.2 |
| 240 s, 1,412 kbps | 48 → 0 | 52 → 27 | 44.1 → 42.4 |
| 120 s, 24-bit 96 kHz | 22 → 0 | 28 → 17 | 70.0 → 69.2 |
| 600 s, about 910 kbps | 120 → 0 | 126 → 65 | 72.6 → 68.2 |
| 240 s, about 875 kbps, with the early page read on | 48 → 0 | 51 → 26 | 27.9 → 26.2 |
| Two listeners at once | 96 → 0 | 101 → 51 | 37.2 → 33.9 |
| 64 listeners taking turns | 256 → 0 | 384 → 256 | 211.4 → 202.8 |

A repeated read is any read of a chunk or digest page after the first one in the same play. `results/before.json` and `results/after.json` hold every count and audio hash.

### Retries

One piece of a 240 s track fails, and the player asks again. Every retry gave the same bytes and the same sound, with no stall.

| Failure | Repeated reads |
|---|---|
| Storage answers 503 twice | 48 → 0 |
| Transfer stops halfway | 58 → 8 |
| A byte is damaged in the first chunk | 67 → 17 |
| A byte is damaged in the last chunk | 67 → 17 |
| The piece is lost after the Worker sent it | 66 → 17 |

The remaining repeats are the failed piece itself. The Worker does not keep whole pieces.

### Limits

The reads are kept in the memory of one Worker isolate. The saving shrinks when a play does not stay there.

| Situation | Repeated reads |
|---|---|
| The play moves once to another isolate | 48 → 2 |
| Every piece goes to the other of two isolates | 48 → 26 |
| 65 plays take turns on one isolate, one more than it keeps | 260 → 260 |

How often production plays change isolates has not been measured.

## Repeat it

You need Node 24, OpenSSL, Rust with the `wasm32-unknown-unknown` target, and the `wasm-bindgen` version in `Cargo.lock`. Set `WASM_BINDGEN` if that version is not on your `PATH`.

```sh
tests/experiment-5/repeat.sh
```

The script builds the Worker at `d8779fe294` and in your checkout, plays every case on both, and prints the tables. It fails if less than 99% of the uninterrupted repeats are gone or if any audio differs. To compare against another commit, pass it as the first argument.

## What is real

- **Real:** the browser player's code and its compiled decoder, the compiled Stream Worker, its Durable Object, encryption, and HTTPS.
- **Fake:** the storage server, the API's answers, the sound output, and the clock. The clock stops while a request is open, so a busy computer cannot change a count.
- **Generated:** all audio, keys, and identities.

The checks compare the opened pieces with the source file, and the played samples with the source samples after the player's 5 ms fade-in.
