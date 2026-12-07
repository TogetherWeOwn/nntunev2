# NNTune v2 handoff

Source and evidence snapshot for 2026-11-21 (UTC) at `main` revision
[`eb7d2ee62b2048a07a997ebe09f3d781922ca8e6`](https://github.com/TogetherWeOwn/nntunev2/commit/eb7d2ee62b2048a07a997ebe09f3d781922ca8e6).
Start with the [roadmap](../ROADMAP.md) for agreed scope and the
[M1 matrix](m1-exit-traceability.md) for the staging exit.

## Storage and catalogue

- The target in [ADR 0015](adr/0015-standard-s3-storage-boundary.md) is
  authenticated programmatic ingest of owner-supplied audio, ciphertext-only
  uploads to standard S3, scoped plaintext digest deduplication and seekable
  authenticated reads. Keep the existing readers and inventory during the
  transition. The replacement must retire the obsolete NZB fetch, verify and
  repair path.
- Main contains the [v1 ingest session contract](programmatic-ingest-contract.md),
  inactive request and replay helpers, and code for sealing, exact upload receipts and full
  readback. [#1659](https://github.com/TogetherWeOwn/nntunev2/pull/1659) pins the
  returned media version, [#1661](https://github.com/TogetherWeOwn/nntunev2/pull/1661)
  pins each sidecar version, and [#1662](https://github.com/TogetherWeOwn/nntunev2/pull/1662)
  assembles the completed inventory. [#1663](https://github.com/TogetherWeOwn/nntunev2/pull/1663)
  feeds those pins into the [enrolled verifier](../crates/nntune-core/src/digest_readback.rs)
  and returns in-memory evidence after authenticated readback, digest and FLAC validation.
- Next, persist the exact version pins in fenced ingest state and wire
  verified readback into publication. Session routes, authorised
  dedupe reuse, catalogue publication through the new path and encrypted range
  playback still need integration and qualification. Follow ADR 0015 for
  specialist acceptance on the exact design, verified producer outputs,
  disposable-bucket validation, coexistence and retirement.
- The former MusicBrainz mirror was retired. Offline CC0 projections have
  landed, including [release labels](https://github.com/TogetherWeOwn/nntunev2/pull/1576).
  The bounded replacement still needs an accepted import and read activation.
  Weekly refresh automation remains disabled. Use the
  [ADR 0007 amendment](adr/0007-mb-mirror.md#2026-11-07-amendment-retirement-and-conditional-bounded-replacement)
  and [attribution inventory](attributions.md#scope-and-provenance).

## Player

- The Library uses a persistent native player with
  [accessible absolute seek](https://github.com/TogetherWeOwn/nntunev2/pull/1540),
  [playback speed](https://github.com/TogetherWeOwn/nntunev2/pull/1545),
  [sleep timer](https://github.com/TogetherWeOwn/nntunev2/pull/1547) and
  [Media Session position](https://github.com/TogetherWeOwn/nntunev2/pull/1601).
  These landed controls still need the real curated-track staging journey.
- The [signed R2 rendition receiver](https://github.com/TogetherWeOwn/nntunev2/pull/1651)
  serves an exact Ogg/Opus artifact when given a valid rendition grant. Grant
  issuance, the browser relay and rendition-compatible meter inputs are
  separate work. This receiver is distinct from ADR 0015's encrypted S3 path
  and from displaying the quality of the rendition actually played.
- The 2026-11-04 deferrals still apply to audio leveling, verified
  played-rendition quality details and speculative next-track prefetch.
  [Now Playing lyrics UI](https://github.com/TogetherWeOwn/nntunev2/pull/1572)
  is preparation. Source rights and activation remain subject to the
  [attribution contract](attributions.md#scope-and-provenance).

## Release

The owner decision of 2026-12-07 retired the staged M1 exit gate described in
earlier snapshots of this file: every merge to `main` now deploys production
directly ([Production deploys](ops.md#production-deploys)), and a
`preview:site`-labeled PR is the pre-merge check a staging journey used to be.
The [M1 matrix](m1-exit-traceability.md#matrix) still tracks which journey
legs are parked pending a real curated, admin-published release; the
fresh-account Library empty-array assertion
(E2E evidence contract) and the populated-catalogue
legs stay blocked on that, not on a release gate.
Consult [GitHub releases](https://github.com/TogetherWeOwn/nntunev2/releases)
for published release history.
