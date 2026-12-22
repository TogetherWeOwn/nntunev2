# NNTune v2 cache policy (R2 TTL / eviction + archive reservation)

Authoritative TTL and eviction policy for the six audio/art/archive R2
buckets in the table below (`docs/ops.md` also inventories two
ingest-scratch buckets, which are outside this table — see below).
Bucket names below are exact; Worker
configs must use them verbatim. This document creates no buckets,
renames nothing, and binds nothing — it pins how long entries live and
which buckets a Worker may never consume.

> Target note (2026-11-13): [ADR 0015](adr/0015-standard-s3-storage-boundary.md)
> approves a direction where the storage provider owns caching and NNTune reads
> media through a read-only standard S3 GET. This policy describes the merged
> implementation and is unchanged until that migration lands.

## S3 media target (not provisioned)

The old archive R2 reservation is not the target storage contract. Media uses
one S3 bucket per environment, with endpoint, hostname and bucket names from
configuration (for example `nntune-staging` and `nntune-prod`, not fixed names).
The ingest role has `rw` access; the metered stream Worker has `ro` access and
proxies ranged GETs. Provider caching, retention and repair stay behind S3;
there is no new app-side popularity-cache requirement. Use disposable buckets
only until provider production-readiness. No bucket, binding, TTL or existing
reservation guard changes through this document. Artwork rights and existing
non-media metadata caching are unchanged.

## Historical implementation buckets

| Bucket | Env | Consumer | Edge `Cache-Control` on reads | R2 object lifetime / eviction |
|---|---|---|---|---|
| `nntunev2-audio-staging` | staging | stream Worker (`AUDIO_CACHE`) | prescribed `no-store`; not yet wired (see deltas) | content-addressed blobs per `workers/stream/src/cache.rs` (`audio/<sha256>` + `track/<id>` pointers; ADR-0013 retains ADR-0003's `audio/{hh}/{hh}/{sha}` layout and retires `track` pointer lookups for `track_media`-backed ones — see sources); no R2 lifecycle rule reported for this bucket (`docs/ops.md` audio-bucket R2 lifecycle subsection; see TTL section); timed `track` pointers hard-miss after 3,900 s (see TTL section) |
| `nntunev2-audio-prod` | prod | stream Worker (`AUDIO_CACHE`) | prescribed `no-store`; not yet wired (see deltas) | same as staging |
| `nntunev2-art-staging` | staging | MusicBrainz Worker artwork cache (`ART_CACHE`) | `public, max-age=86400, immutable` prescribed where art bytes are served; lookup/search JSON headers below are implemented | immutable objects per mb test fixture (`art/{hh}/{hh}/{sha}-{size}`; ADR-0003 prescribes `art/{hh}/{hh}/{sha}` with no `-{size}` suffix — see sources); R2 lifecycle metadata not reported in `docs/ops.md` (see TTL section) |
| `nntunev2-art-prod` | prod | MusicBrainz Worker artwork cache (`ART_CACHE`) | same as staging | same as staging |
| `nntunev2-archive-staging` | staging | **none — reserved; no Worker binding in this repo (CI-enforced)** | n/a (no reads) | reserved; no bucket lock configured; no object expiry |
| `nntunev2-archive-prod` | prod | **none — reserved; no Worker binding in this repo (CI-enforced)** | n/a (no reads) | reserved; no bucket lock configured; no object expiry |

### Bucket sources (verified 2026-10-18; audio authorization reconciled with ADR-0013 on 2026-11-03)

- `nntunev2-audio-staging` / `nntunev2-audio-prod`: env and `AUDIO_CACHE`
  consumer per `workers/stream/wrangler.toml` (top-level prod binding,
  `env.staging` staging binding, `env.production` prod binding) and the
  `docs/ops.md` environments matrix plus worker-bindings row for `stream`.
  Object shape (`audio/<sha256>` blobs plus `track/<id>` pointers, deduped,
  immutable) per `workers/stream/src/cache.rs`, which describes
  `ContentCache` as the in-memory stand-in that production swaps for R2
  calls with identical semantics. This shape is unreconciled with the
  ADR R2 layout: ADR-0003 prescribes
  `audio/{sha256hex[0:2]}/{sha256hex[2:4]}/{sha256hex}`, retained by
  ADR-0013, which also retires this in-memory `track/<id>` pointer cache
  in favour of `track_media`-backed lookups (ADR-0013 consequences).
  Serve authorization is not a cache-shape question: the stream Worker
  verifies a track-bound signed grant — minted at the API issuance gate
  after entitlement checks — before touching any source, then serves
  shared collection bytes. The per-user mapping and `user_cache_grants`
  checks this bullet originally prescribed were ADR-0003's BYOP
  own-provider rule, superseded 2026-11-03 by ADR-0013; no per-user
  mapping, grant row, or namespaced key is part of the serve path. Edge
  `no-store` is prescribed but unwired: no `Cache-Control`
  string exists in `workers/stream/src`. On merged main the public fetch
  serves `GET /play/{track_id}` (`routes::decide_public_route` dispatching
  to the wasm `play_fetch`; the `routes::decide_public_fetch` `404` is
  off-route only), and the `play_fetch` R2-hit path sets only
  `content-type`, `accept-ranges` and `content-length` (plus
  `content-range` on a partial response) — no `Cache-Control`. The
  `respond`/`respond_body` pool replies likewise set only `content-type`
  (plus `retry-after` when carried). The portable `play_route` serve
  outcome extends its headers with `PlayResponse::cache_headers`, which
  emits only `Cache-Status` plus `Age` telemetry — not `Cache-Control` —
  and the wasm runtime path does not call it (see prescribed-vs-wired
  evidence). Application freshness
  (distinct from R2 lifecycle): timed `track/<id>` entries serve fresh for
  `CACHE_FRESH_TTL_SECS = 300`, then stale for `CACHE_SWR_WINDOW_SECS =
  3_600` while owing background revalidation, then hard-miss past 3,900 s
  (`get_track_at` returns `None`; `play.rs` falls through to the miss path
  and re-fetches upstream; `workers/stream/README.md` documents the MISS).
  Untimed `put_track` entries never go stale. R2 lifetime: no lifecycle is
  configured in any checked-in manifest (lifecycle is Cloudflare-side, not
  a Wrangler field), and `docs/ops.md` (audio-bucket R2 lifecycle
  subsection) reports no lifecycle rule for the audio buckets — verified
  absence of any reported rule, not an assertion of live Cloudflare-side
  state — see TTL section.
- `nntunev2-art-staging` / `nntunev2-art-prod`: env and `ART_CACHE`
  consumer per `workers/mb/wrangler.toml` (default and `env.production`
  use the production bucket, `env.staging` the staging bucket) and the
  `docs/ops.md` environments matrix plus
  worker-bindings row for `mb`. Lookup/search JSON edge headers are wired
  per `workers/mb/src/lib.rs` (`LOOKUP_CACHE_TTL_S = 86400`,
  `SEARCH_CACHE_TTL_S = 300`, `cache_control`, `json_headers`,
  `cache_ttl == None` renders `no-store`, KV keys
  `mb:lookup:<kind>:<mbid>` and
  `mb:search:<kind>:<normalized q>:<limit>:<offset>` with
  matching TTLs). Art-byte `public, max-age=86400, immutable` is prescribed
  where unauthenticated serving lands; no R2 image-body serving path exists
  yet (entities carry `caa_url`; see deltas). Object shape unreconciled
  (both recorded, neither authoritative here): the mb test fixture uses
  `art/ab/cd/<sha>-500` (`workers/mb/src/lib.rs`
  `caa_url_builder_embeds_bucket_and_key`); `caa_url_for_art`
  (`workers/mb/src/lib.rs`) only formats `r2://{bucket}/{key}` on a
  caller-supplied key and is unused by runtime response handling; ADR-0003
  prescribes `art/{sha256hex[0:2]}/{sha256hex[2:4]}/{sha256hex}` with no
  `-{size}` suffix, original only at launch (ADR-0003 R2 layout section).
  R2 lifetime: `docs/ops.md` does not report lifecycle
  metadata for the art buckets — see TTL section.
- `nntunev2-archive-staging` / `nntunev2-archive-prod`: reserved with no
  Worker consumer per the reservation guard below (CI-enforced). No
  `archive` `bucket_name` appears in `workers/stream/wrangler.toml`,
  `workers/mb/wrangler.toml` (per-env `ART_CACHE` art names only),
  `workers/repair/wrangler.toml` (`INGEST_SCRATCH` only),
  `workers/transcode/wrangler.toml` (`INGEST_SCRATCH` only),
  `workers/ingest/wrangler.toml` (`INGEST_SCRATCH` and
  `AUDIO_PUBLISH` buckets plus its never-bind-archive comment with
  the documented §4.2 audio-publication exception), or
  `apps/web/wrangler.toml` (no R2 bindings); `docs/ops.md` lists both as
  reserved with no consumer and the binding manifest intentionally leaves
  archive unmapped. No reads, no bucket lock, and no object expiry per
  the TTL and guard sections.

## What "TTL" means here

No R2 object-expiry lifecycle state is asserted here beyond what
`docs/ops.md` reports. Lifecycle is Cloudflare-side, not a Wrangler field,
so no checked-in manifest configures it. The observed archive-bucket
metadata (`docs/ops.md`, metadata GETs 2026-10-17) shows no
completed-object expiry on the archive buckets. `docs/ops.md`
(audio-bucket R2 lifecycle subsection) reports no lifecycle rule for the
audio buckets — verified absence of any reported rule, not an assertion of
live Cloudflare-side state — and no lifecycle metadata for the art
buckets, so this doc claims no R2 object-expiry lifecycle state for audio
beyond that subsection and none for art beyond "not reported", and does
not assert an unwired multipart-abort rule on audio/art. Among the six
table buckets,
the only lifecycle rule observed in `docs/ops.md` is the enabled `Default
Multipart Abort Rule` on the archive buckets (age `604800` seconds, no
prefix condition; it aborts incomplete multipart uploads after 7 days and
does not expire completed objects). The two ingest-scratch buckets are
outside this table and keep their own rule: the enabled 7-day delete rule
`expire-ingest-scratch-after-7-days` on `ingest-scratch/` (age `604800`
seconds, action `deleteObjectsTransition`); `docs/ops.md` reports no
expiry outside that prefix. The TTL column therefore governs
**downstream copies only** (edge Cache API, KV, browser/CDN via
`Cache-Control`), never R2 lifecycle state. Deleting or overwriting an
R2 object does not purge edge/client copies already served; those linger
up to their served `max-age`.

Application freshness and retention are separate from R2 lifecycle. Timed
`track/<id>` entries hard-miss after 3,900 s of age
(`CACHE_FRESH_TTL_SECS = 300` fresh plus `CACHE_SWR_WINDOW_SECS = 3_600`
stale-while-revalidate in `workers/stream/src/cache.rs`; `get_track_at`
returns `None` past both and `workers/stream/src/play.rs` falls through to
the miss path and re-fetches upstream; `workers/stream/README.md`
documents the MISS). Separately, ADR-0003 prescribes a 30-day idle
art-pointer clear (retained), and ADR-0013 prescribes the audio GC:
score-ordered watermark eviction under one global byte cap, deleting an
R2 object once zero `track_media` mappings and zero art pointers
reference its hash under the serialized recheck. The per-user grant set
in ADR-0003's original sweep retired with `user_cache_grants`
(ADR-0013 cap/eviction and retained sweep rules). "Lives until
explicitly deleted" in this doc refers
to R2 lifecycle only, not to those freshness/GC paths.

Implemented edge headers (verified in code):

- MusicBrainz lookups: `public, max-age=86400`, backed by KV key
  `mb:lookup:<kind>:<mbid>` with a matching 24 h TTL.
- MusicBrainz search: `public, max-age=300`, backed by KV key
  `mb:search:<kind>:<normalized q>:<limit>:<offset>` with a matching 5 min TTL.
- MusicBrainz failures (400/404/500): `no-store`, written to neither
  cache. A successful search with zero hits counts as a success.
- API mirror reads (`workers/api/src/catalogue_cache.rs`): search results for
  5 min, and recording and release names for 24 h, in the edge Cache API only.
  Entries are keyed by query or MBID and release build, never by member.
  Availability and library membership are read fresh on every request. The
  member charts (`/v1/charts/...`) cache their ranked rows for 15 min the
  same way; they hold counts of plays that at least 3 members made, never a
  member.

Sources: `workers/mb/src/lib.rs` (`LOOKUP_CACHE_TTL_S`, `SEARCH_CACHE_TTL_S`,
`lookup_cache_key`, `search_paged_cache_key`, `cache_control`, `json_headers`,
success-path `cache.put` with matching TTLs, `cache_ttl: None` for
failures).

Audio blobs are content-addressed and immutable: identical plaintext
uploaded for two tracks is stored once, and a `track/<id>` pointer swap
never mutates a blob. R2 eviction is therefore safe to defer at the
lifecycle layer (no completed-object expiry observed on archive buckets;
no audio-bucket rule reported and art R2 lifecycle not reported — see
above). Timed `track/<id>`
pointers still go cold at the application layer: past the 300 s fresh plus
3,600 s SWR windows the entry hard-misses and the play path re-fetches
upstream, so "no stale pointers" is not claimed. Orphaned blobs are
reclaimed by an explicit operator pass; the stream Worker runs no
background reaper (ADR-0013 prescribes the cache-GC Workflow lane —
watermark eviction plus ADR-0003's retained orphan sweep — that deletes
R2 objects once unreferenced).

## Archive reservation guard

The two archive buckets are reserved capacity. They are not evidence of
an archival pipeline, not scratch space, and not a fallback cache. No
Worker in this repository may declare an R2 binding whose `bucket_name`
or `preview_bucket_name` targets an archive bucket, in any supported
manifest or environment override. This is a repository CI policy, not a
Cloudflare access-control boundary: it does not prevent writes through API
or S3 credentials, or from Workers deployed outside this repository. No
bucket lock is configured on either archive bucket.

CI enforces this in `.github/workflows/ci.yml`
(archive-guard plus guard-unit-test steps, in the `release-checks` job): `.github/scripts/check_archive_bindings.py` examines tracked TOML
files repo-wide (`git ls-files`, so custom config paths such as
`infra/archive.toml`, a root `wrangler.toml`, or `crates/x/wrangler.toml`
are covered and untracked dependency trees cannot hide manifests), and
rejects recognizable JSON Wrangler configs rather than silently skipping
them. Untracked files are ignored and commented-out example bindings are
ignored because TOML parsing skips comments. It inspects only
`r2_buckets` binding tables and fails when `bucket_name` or
`preview_bucket_name` contains
`archive` (case-insensitive), including per-environment overrides.
Coverage is pinned by
`.github/scripts/test_check_archive_bindings.py` (env-override,
preview-bucket, custom-path, outside-roots, untracked-ignored,
commented-ignored, and JSON-rejected cases; live-repo manifests pass).
The guard is name-based on purpose: renaming a bucket to dodge it breaks
the exact names in `docs/ops.md` first.

## Prescribed-versus-wired status (verified 2026-10-17; audio row reconciled 2026-11-03)

Each row pins what this policy prescribes against what the edge serves
today. "Unwired" means no code path sets the header — it is a status
fact, not a request to change behavior. Bucket binding and
physical-bucket alignment stay with their owner lanes; this table records
header status only. This section changes no cache semantics, bucket
wiring, expiry, GC, or refill behavior.

| Bucket(s) | Prescribed edge `Cache-Control` | Wired behavior today | Evidence |
|---|---|---|---|
| `nntunev2-audio-staging`, `nntunev2-audio-prod` | `no-store` (this table above; deltas below) — authoritative for the real grant-gated play route | **Unwired on the Worker.** No `Cache-Control` string exists anywhere in `workers/stream/src`. The grant-gated play route has merged (PR #900): on main the public fetch serves `GET /play/{track_id}` via `routes::decide_public_route` and the wasm `play_fetch` (verified v2 track-bound grant before any source contact, R2-hit serving, delivered-byte interval metering), while `routes::decide_public_fetch`'s `404` is off-route only. The wasm R2-hit path sets only `content-type`, `accept-ranges` and `content-length` (plus `content-range` on a partial response) — no `Cache-Control`; the `respond`/`respond_body` pool adapters likewise set only `content-type` (plus `retry-after` when carried). The portable `play_route` serve outcome extends its headers with `PlayResponse::cache_headers`, which emits only `Cache-Status` (`HIT`/`MISS`/`STALE`) + `Age` — freshness telemetry, not a browser/CDN directive — and the wasm runtime path does not call it; the deploy-config slice must not wire `cache_headers()` onto edge responses without resolving ADR-0013's retained no-hit-oracle rule (no hit/miss headers). **Separate synthetic demo (exempt):** the web helper `AUDIO_CACHE_CONTROL` (`private, max-age=60, must-revalidate`) is wired only on `/api/demo/audio` (no auth, no R2; pinned by `player-seek.spec.ts`), and is explicitly not the contract for the real play route. | `workers/stream/src/play.rs` (`PlayResponse::cache_headers`), `workers/stream/src/cache.rs` (`CacheStatus::header_value`), `workers/stream/src/routes.rs` (`decide_public_route`, `PUBLIC_FETCH_STATUS`, `decide_public_fetch`), `workers/stream/src/play_route.rs` (portable serve outcome extending `cache_headers()`), `workers/stream/src/runtime.rs` (`fetch`, `play_fetch`, `respond`, `respond_body`); demo-only: `apps/web/src/lib/player/cacheHeaders.ts` (`AUDIO_CACHE_CONTROL`), `apps/web/src/routes/api/demo/audio/+server.ts`, `apps/web/tests/player-seek.spec.ts`, `docs/adr/0013-shared-popularity-cache.md` (no hit oracles; telemetry-only `cached_hit` retained from `docs/adr/0003-cache-scope.md`) |
| `nntunev2-art-staging`, `nntunev2-art-prod` (lookup/search JSON) | `public, max-age=86400` (lookup), `public, max-age=300` (search), failures `no-store` | **Wired — matches this table.** Success responses carry `Cache-Control: public, max-age=<ttl>` via `cache_control(ttl)`; failures (`cache_ttl: None`) render `no-store` in `json_headers` and are written to neither cache. | `workers/mb/src/lib.rs` (`cache_control`, `json_headers`, and the `cache_ttl == None` assertions such as `lookup_missing_is_404_and_not_cached`; the only literal `no-store` header assertion is the healthz test) |
| `nntunev2-art-staging`, `nntunev2-art-prod` (art bytes) | `public, max-age=86400, immutable` wherever unauthenticated serving lands; gated art follows ADR-0003 (deltas below) | **Unwired on R2-backed art bytes.** No R2 image-body serving code path exists yet: the MusicBrainz Worker returns artwork URLs (e.g. `caa_url` on its entities) and never proxies full images inline, so there is nowhere to set the header on bucket-backed bytes. **Conflicting sources (both recorded, neither authoritative here):** ADR-0003 requires membership/entitlement-gated art to be served through the authenticated handler with `private`/`no-store`, not a public R2 URL — that rule wins for gated art. Separately, the synthetic web demo serves its placeholder via `ARTWORK_CACHE_CONTROL` (`public, max-age=31536000, immutable`) on `/api/demo/artwork` (no R2, no entitlement check; pinned by `cacheHeaders.test.ts` and `player-seek.spec.ts`), explicitly exempt from this prescription. | `workers/mb/src/lib.rs` (entities carry `caa_url`; no image-body response path), deltas below; `docs/adr/0003-cache-scope.md` (CAA/verified Bounds: authenticated handler, `private`/`no-store`); demo-only: `apps/web/src/lib/player/cacheHeaders.ts` (`ARTWORK_CACHE_CONTROL`), `apps/web/src/routes/api/demo/artwork/+server.ts` |
| `nntunev2-archive-staging`, `nntunev2-archive-prod` | n/a (no reads) | **n/a — no reads, no binding.** No Worker in this repository may bind an archive bucket (CI-enforced); neither stream nor MusicBrainz manifests target one. | `.github/scripts/check_archive_bindings.py` plus the `release-checks` job in `.github/workflows/ci.yml`; `workers/stream/wrangler.toml`, `workers/mb/wrangler.toml`, `workers/repair/wrangler.toml`, `workers/ingest/wrangler.toml`, `apps/web/wrangler.toml` |

## Header-consistency deltas (verified 2026-10-16; stream-audio bullet reconciled 2026-11-03)

- MusicBrainz JSON headers match this table exactly (lookup 86400,
  search 300, errors `no-store`); no delta.
- Stream audio edge `Cache-Control` is **prescribed but not yet wired**:
  the grant-gated play route has merged on main (PR #900) and serves
  `GET /play/{track_id}`, but its wasm R2-hit responses set no
  `Cache-Control` (only `content-type`, `accept-ranges`,
  `content-length`, plus `content-range` on partials); the deploy-config
  slice owns wiring the prescribed header.
  Audio plays are authorized per play by a track-bound signed grant —
  minted at the API issuance gate after entitlement checks and verified
  by the stream Worker before any source contact — and metered by
  delivered-byte intervals keyed `(user, track, play)`, so the
  prescription is `no-store`: browser replay must not skip grant-expiry
  checks, logout handling, or usage metering. The deploy-config slice
  applies it; this table is the
  conformance target for the real play route. The web `AUDIO_CACHE_CONTROL`
  (`private, max-age=60, must-revalidate`, wired only on synthetic
  `/api/demo/audio` and pinned by `player-seek.spec.ts`) is an intentional
  demo exemption, not the play-route contract.
- Art bytes: the MusicBrainz Worker returns artwork URLs and never
  proxies full images inline, so no R2-backed art-byte `Cache-Control`
  code path exists yet. Art objects are immutable content-addressed blobs,
  so the prescription is `public, max-age=86400, immutable` wherever
  unauthenticated serving lands. Same conformance-target status as stream,
  with two recorded exceptions: membership/entitlement-gated art follows
  ADR-0003's authenticated-handler `private`/`no-store` rule (which wins
  over this row for gated art), and the synthetic `/api/demo/artwork`
  placeholder's `public, max-age=31536000, immutable` is an intentional
  demo exemption.
- Name-alignment deltas: none remaining. `workers/stream/wrangler.toml`
  binds the exact per-environment audio names and
  `workers/mb/wrangler.toml` binds the suffixed art names per environment.
  Neither targets an archive bucket, so the guard passes.
