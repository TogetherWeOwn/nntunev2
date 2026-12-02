# workers/mb — MusicBrainz mirror read API

Rust (`workers-rs` → `wasm32`) read API over the `nntunev2-mb` Postgres
database (via Hyperdrive). Schema: `migrations/0001_mb_mirror.sql`
(mirror tables plus the single-row `mb_import_state` snapshot),
`0016_mb_track.sql` (`mb_track` listing source),
`0017_mb_replication_packet_ledger.sql` (per-packet SLO ledger) and
`0030_mb_mirror_w6b.sql` (release groups, curated URL relationships,
music-video pairs and ISRCs).
Decision: `docs/adr/0007-mb-mirror.md`.

## Endpoints

| Method | Path | Notes |
|---|---|---|
| `GET` | `/healthz` | Unauthenticated Worker health check; `{"ok":true}`, `Cache-Control: no-store`; does not access bindings |
| `GET` | `/v1/mb/artist/:mbid` | Artist lookup over Hyperdrive (`MB_DB`); success `Cache-Control: public, max-age=86400` |
| `GET` | `/v1/mb/release/:mbid` | Release lookup (includes the stored `caa_url`); same caching as artist |
| `GET` | `/v1/mb/recording/:mbid` | Recording lookup; same caching as artist |
| `GET` | `/v1/mb/release/:mbid/recordings` | Recordings of a release in album order (`medium_no`, then `track_no`, then MBID), listed from `mb_track` membership, `LIMIT 1000`; existing release with no recordings is `200` with an empty list, missing release is `404`; same caching as lookups |
| `GET` | `/v1/mb/release-group/:mbid` | Release-group lookup; success is the flat group fields (`mbid`, `name`, `artist_mbid`, `type`) plus `"kind": "release_group"`; same caching as other lookups |
| `GET` | `/v1/mb/release-group/:mbid/releases` | Discography: releases of the group oldest-first (`year NULLS LAST`, then title, then MBID), `LIMIT 1000`; success is `{"release_group_mbid", "releases": [...]}` with release rows shaped like release lookups; existing group with no releases is `200` with an empty list, missing group is `404`; same caching as lookups |
| `GET` | `/v1/mb/artist/:mbid/urls` | Curated external links (allowlisted relationship names only): `{"artist_mbid", "urls": [{"url_mbid", "url", "link_name"}]}`, ordered by URL then link name, `LIMIT 100`; missing artist is `404`, an artist with no curated links is `200` with an empty list; same caching as lookups |
| `GET` | `/v1/mb/recording/:mbid/videos` | Music videos: the recording's `music video` pairs (either direction) joined to the other side's video-marked stream URLs: `{"recording_mbid", "videos": [{"recording_mbid", "url", "link_name"}]}` ordered by video recording, URL, link name, `LIMIT 500`; missing recording is `404`, no videos is `200` with an empty list; same caching as lookups |
| `GET` | `/v1/mb/recording/:mbid/isrcs` | ISRCs in code order: `{"recording_mbid", "isrcs": [...]}` (uppercase canonical codes); `LIMIT 100`; missing recording is `404`, no ISRCs is `200` with an empty list; same caching as lookups |
| `GET` | `/v1/mb/search?q=&type=&limit=&offset=` | `type` in `artist\|release\|recording`; `q` 2-100 chars; trigram (`pg_trgm`) ordered by similarity; paged: `limit` defaults to `MAX_PAGE_SIZE` (25), over-limit clamped (never rejected), `limit=0` is `400`, `offset` defaults to 0 and is capped at `MAX_SEARCH_OFFSET` (1000, 40 pages at 25) — above the cap short-circuits to a 200 with `"results": []` and the effective offset echoed without touching KV or Postgres, at or below the cap queries as before; past-the-end (at or below the cap) is a 200 with `"results": []`; success `Cache-Control: public, max-age=300` |

(Table sources: routes `workers/mb/src/lib.rs:1132-1159`; healthz
`lib.rs:424-431,1049-1058`; lookup SQL/TTL `lib.rs:39-40,129-151`;
recordings SQL `lib.rs:155-171` plus repo `lib.rs:874-895`; search
validation/SQL `lib.rs:545-613,184-207`; `Cache-Control` rendering
`lib.rs:943-972`; W6b routes `lib.rs:2902-2915`; W6b SQL
`lib.rs:219-283`; W6b DTOs/decoders `lib.rs:789-850`;
W6b trait defaults `lib.rs:1011-1055` and repository
`lib.rs:2183-2353`; W6b handlers `lib.rs:1509,1547,1584,1621,1658`.)

Errors are JSON (`{"code", "message", "retryable"}`) with `Cache-Control: no-store`:
malformed `:mbid` (must be UUID), unknown `type`, and short/long/control-character queries
are `400` (`invalid_request`); empty/whitespace `q` is a stable coded `400`
(`MB_SEARCH_EMPTY_QUERY`, registry: `docs/api-errors.md`), never a scan;
a well-formed MBID with no row and unknown routes are `404`
(`not_found`); a mirror read that misses its deadline or cannot connect is a
retryable `503` (`service_unavailable`), any other mirror read failure a generic
`500` (`internal_error`); both carry the fixed `"unexpected error"` message, so
no DB detail leaves the worker.
Every Hyperdrive connect and every repository query runs under its own
1500 ms deadline (`DB_OPERATION_DEADLINE_MS`, covering the 600 ms search
SLO with headroom for a cold start); a timeout is the retryable `503`,
never a 500 or a 404. A search runs every similarity tier (below) under
that one deadline. Connect also sets `statement_timeout` to the same budget,
so a timed-out query is aborted server-side instead of holding its
pooled backend connection. Each failed repository call emits one staged
`mb.db.failed` log line (`stage` of `connect`/`query`/`decode`/`timeout`
plus build identity — no SQL, parameters, driver text or user input) so
operators can tell a hung connect from a failed query.
(Sources: `workers/mb/src/api_error.rs:17-41,66-110`;
`docs/api-errors.md:74-83`; unknown-route handler `lib.rs:1707-1723`;
deadline + staged-failure seam `lib.rs:674-728`; staged emission
`lib.rs:1278-1292,1347-1428`.)
Lookup success is the flat entity fields plus `"kind"`;
search success is `{"q", "type", "limit", "offset", "results": [{"mbid", "name"|"title",
"score"}]}`; release results also carry `artist_mbid`/`artist_name`
(null when the release has no artist) so callers can verify
"Artist - Album" queries against the artist instead of the title-only
score; release-recordings success is `{"release_mbid",
"recordings": [{"mbid", "release_mbid", "title", "track_no",
"duration_ms", "medium_no"}]}`. The listing reads `mb_track`
(`migrations/0016_mb_track.sql`), which stores every track appearance
with its medium position — unlike `mb_recording.release_mbid`, which
keeps one canonical release per recording and would drop a reissue's
shared tracks; a bare recording lookup answers `medium_no: null`.
W6b reads follow the same pattern: the group lookup returns the flat
group fields plus `"kind"`; each listing returns its parent MBID plus a
typed array (`releases` shaped like release rows, `urls`/`videos`
with the row's own recording/url MBID, URL and link name, `isrcs` as
plain canonical codes). A listing for a missing entity is `404`; an
existing entity with zero rows is a cacheable `200` with an empty
array. Interactive reads never call musicbrainz.org.
(Sources: `"kind"` tag `workers/mb/src/lib.rs:294-319`; search hits
`lib.rs:322-360`; recordings envelope `lib.rs:490-517`; null medium on
bare lookups `lib.rs:140-147`; `mb_track` rationale
`migrations/0016_mb_track.sql:1-21,23-31` and `lib.rs:157-171`;
Hyperdrive-only reads `lib.rs:816-895`.)

## Caching

- Order per read: edge Cache API, then KV, then Hyperdrive Postgres.
  (Sources: edge check `workers/mb/src/lib.rs:974-977`; KV-then-DB cores
  `lib.rs:462-484,490-517,545-613`; edge store `lib.rs:961-972`.)
- Lookups: KV key `mb:lookup:<kind>:<mbid>` (lowercase MBID), 24 h TTL;
  the same TTL is served as `Cache-Control` and stored via the Cache API.
  (Sources: key `lib.rs:244-246`; TTL `lib.rs:39`; headers `lib.rs:943-951`.)
- Release recordings: KV key `mb:release-recordings:<mbid>` (lowercase
  MBID), same 24 h TTL and edge treatment as lookups. An existing
  release with zero recordings is a cacheable success; a missing
  release (`404`) is not cached.
  (Sources: key `lib.rs:250-252`; core `lib.rs:490-517`.)
- W6b reads: KV keys `mb:lookup:release-group:<mbid>`,
  `mb:group-releases:<mbid>`, `mb:artist-urls:<mbid>`,
  `mb:recording-videos:<mbid>` and `mb:recording-isrcs:<mbid>`
  (lowercase MBID), same 24 h TTL and edge treatment as lookups. An
  existing entity with zero rows is a cacheable success; a missing
  entity (`404`) is not cached. Cached bodies are validated like the
  other kinds: the group body needs `"kind": "release_group"` with the
  request MBID; listings must be typed arrays within their hard caps —
  1000 group releases (release-shaped rows), 100 artist URLs, 500
  recording videos, 100 ISRCs (uppercase canonical shape) — with
  UUID-shaped ids and string URLs/names. Anything else is a miss that
  falls through to the repository.
  (Sources: keys `lib.rs:544-571`; validators `lib.rs:1247-1464`;
  handlers `lib.rs:1509,1547,1584,1621,1658`.)
- Search: KV key `mb:search:<kind>:<normalized q>:<limit>:<offset>`
  (query trimmed, lowercased, whitespace collapsed; SQL binds the same
  normalized value), 5 min TTL, so one page can never serve another
  page's cached body.
  (Sources: normalizer `lib.rs:236-241`; keys `lib.rs:244-252,531-536`;
  TTL `lib.rs:40`; core `lib.rs:545-613`.)
- Only successes are cached (a successful search with zero hits counts).
  400/404/500 responses are `no-store` and written to neither cache.
  KV failures degrade to plain DB reads; a missing `MB_CACHE` binding
  disables KV, a missing/unreachable `MB_DB` yields the retryable `503`
  (`service_unavailable`), as does any connect or query that exceeds its
  deadline (staged `timeout`, never cached); a rejected query or
  undecodable row is the generic `500`.
  (Sources: success-only envelope `lib.rs:398-422`; KV degrade/no-op
  `lib.rs:772-805`; `repo_error_response` maps repository stages to
  503/500 and `src/api_error.rs` registers both codes.)
- Cached bodies must stay compatible with the fresh DTOs or they are
  treated as misses and fall through to the repository. Numeric optionals
  must fit the fresh signed width (`year`/`track_no`/`medium_no` are
  `i16`, `duration_ms` is `i32`): out-of-range, huge unsigned and
  fractional values miss on lookups and on every release-recordings row.
  Release search hits must carry string `artist_mbid`/`artist_name` when
  present and non-null. There is no positivity rule: negative values,
  zero, null, uppercase UUIDs and extra fields stay hits, and
  artist/recording hits never require release fields. Absent optionals
  stay hits on release-recordings rows and release-search artist fields;
  lookups still require every always-emitted key present. Both edge Cache
  API hits (including entries written before a deployment) and KV hits use
  these validators. An unreadable or incompatible edge body falls through
  to KV, then the repository; a healthy result replaces the rejected edge
  entry without flushing caches or changing keys/TTLs. A DB miss/error
  stays non-cacheable. Valid edge responses retain their body and headers.
- Release responses currently preserve the stored `caa_url` unchanged, so
  lookup cache keys remain environment-independent. When public R2 hosts are
  activated and URLs become environment-specific, include the environment in
  lookup cache keys before rewriting `caa_url`.
  (Sources: `caa_url` read through unchanged `lib.rs:909-916`; rewrite
  helper unused by responses `lib.rs:82-90`; env-free keys `lib.rs:244-252,531-536`.)
- Cover art bytes are intended for the per-environment R2 art buckets
  (`nntunev2-art-staging` / `nntunev2-art-prod`, `docs/ops.md` inventory;
  key form `art/{hh}/{hh}/{sha}-{size}` per `docs/cache-policy.md:17` and
  the `caa_url_for_art` helper doc example `art/ab/cd/<sha>-500`
  `lib.rs:82-89`; ADR 0003 shows `art/{hh}/{hh}/{sha}` without the
  `-{size}` suffix, original only at launch). Public release `caa_url`
  generation remains deferred until bucket bindings and public hosts are
  activated; this worker never proxies full images inline.
  (Sources: buckets `workers/mb/src/lib.rs:62-66`;
  `workers/mb/wrangler.toml:53-58,75-77,100-102`;
  `docs/ops.md:63-64,330,373`;
  `docs/adr/0003-cache-scope.md:69-77`; JSON-only routes `lib.rs:1132-1159`.)

## Search access path

`search_sql` filters with `pg_trgm`'s `%` through the title GIN index and
orders by `score DESC, label, mbid`. `%` admits rows at or above
`pg_trgm.similarity_threshold`, and the GIN index can only discard rows
that share too few of the query's trigrams. At the default floor (0.3) a
common word such as "the" already shares enough trigrams, so on the
6M-release mirror one query can send hundreds of thousands of rows to the
heap recheck.

`PgRepo::search` therefore deepens the floor (`SEARCH_SIMILARITY_TIERS`:
0.7, 0.5, 0.4, then the 0.3 default) inside one read-only transaction
with `SET LOCAL`, and stops at the first tier that fills the page. The
result is exact: rows below a floor score lower than every row above it,
so a full page at a higher floor is the page the 0.3 query returns. All
tiers share the one 1500 ms deadline. Release hits read the artist name
through a scalar subquery that Postgres evaluates after the top-N sort,
one primary-key probe per returned hit.

## p95 methodology (acceptance input)

Staging measures, per endpoint, over 1k requests (50 concurrent) against
staging Hyperdrive + KV:

- `lookup p95 < 250 ms` (cache miss) / `< 50 ms` (cache hit)
- `search p95 < 600 ms` (trigram, `LIMIT 25`)

Numbers are recorded here once staging exists; this slice defines the
method, not the measurements.
(Source: `docs/adr/0007-mb-mirror.md:44-46` — numbers land in this README
once staging measures exist.)

### Replication SLO

> **Superseded decision (2026-11-03):** [ADR 0012 §5](../../docs/adr/0012-compliant-youtube-video-and-brainz-data.md)
> and the amended [ADR 0007](../../docs/adr/0007-mb-mirror.md) replace
> hourly replication with twice-weekly CC0 core dumps (freshness
> target ≤4 days; no supporter tier, account or token). The
> per-packet contract below documents the ledger/evaluator as built
> for the old hourly design — do not configure monitoring against
> the 2-hour rule for the CC0 mirror. Retiring or replacing this
> evaluator is part of the follow-on mirror build change.

The SLO contract is the per-packet rule from ADR 0007: **each packet must
be applied within 2 hours of publication**. The evaluator does not calculate
or report a replication-lag p95. The **p95 source**, if a manual p95
statistic is computed per the operational procedure (which must define its
population and reporting window), is the `lag_secs` value of each applied
packet in `mb_replication_packet`, not the aggregate `mb_import_state`
snapshot; a manual p95 over the observed packet records in the reporting
window is only a reporting statistic, never the alert rule (a p95 under 2
hours would tolerate 5% of packets over budget). Published but
not-yet-applied packets have no `lag_secs` yet, so a manual p95 excludes
them. The **breach definition** is any packet with `lag_secs > 7200` seconds (exactly 7200 passes), or any missing sequence between the lowest observed packet and the reported latest packet sequence whose publication is either unknown or more than 7200 seconds before evaluation. A missing sequence recorded as pending
(`record_published`) that is still inside its 2-hour budget is in flight,
not a breach: it counts as `pending_count` instead, so a normal hourly
apply window does not fire the breach counter. A sequence re-recorded
with a different `packet_id` is rejected (first record wins) and reported
as a sticky `packet_id_conflict` breach carrying the sequence only (never
the `packet_id` values): the conflict persists for the lifetime of the
ledger — later re-records (even with the original id) do not clear it —
and fires on every evaluation. Missing packets cannot be
dropped from the accounting: each breaching one is returned as a
`missing_sequence` breach, capped at 10,000 enumerated breaches per
evaluation (with one `missing_sequence_truncated` breach past the cap, so
truncation is never silent). An empty ledger evaluated against a
non-negative latest sequence is an `empty_ledger` breach, not a pass: with
no applied packet there is no baseline, and a total stall must not read as
healthy.
(Sources: per-packet rule `docs/adr/0007-mb-mirror.md:24-26`; lag check
`workers/mb/src/replication.rs:186-194` (`>` so exactly 7200 passes);
gap enumeration `replication.rs:205-274`; pending in-budget
`replication.rs:231-242`; conflict rejection and sticky pin
`replication.rs:42-47,76-89`, ordered accessor `replication.rs:133-140`,
conflict breach `replication.rs:218-224`; 10,000 cap `replication.rs:8-21,288-326`;
empty ledger `replication.rs:196-204`; ledger schema
`migrations/0017_mb_replication_packet_ledger.sql:3-14` versus the
single-row snapshot `migrations/0001_mb_mirror.sql:57-66`.)

`ReplicationSloProbe` returns a JSON structured event named
`mb_replication_slo_breach` for every evaluation, including `breach_count`
(equal to the full breach list on the report), `missing_count`,
`pending_count` and a `truncated` flag. The logged `breaches` array is
bounded to stay well under the 256 KB Workers per-request log limit:
contiguous unknown-publication missing sequences compress into one
`missing_sequence_range` entry (`first`/`last`/`count`) and at most 100
entries are logged, so the truncation evidence is never the part cut off.
`packet_id_conflict` breaches are logged individually (`kind` + `sequence`,
no `packet_id` values) ahead of lag breaches and count toward
`breach_count` like every other kind.
The report carries `metric_name` (`mb_replication_slo_breach_total`). No
runner exists yet: a scheduled runner must call `evaluate`, emit
`structured_log`, and increment that counter by `breach_count` when
non-zero. This crate only provides the evaluation. The durable
ledger schema is `migrations/0017_mb_replication_packet_ledger.sql`; packet
application remains the separate replication-applier responsibility.
(Sources: event/log builder `workers/mb/src/replication.rs:335-411`;
report `replication.rs:133-144,276-284`; metric name `replication.rs:20-21`;
log cap `replication.rs:14-19`.)

## Terms

Core MusicBrainz data is CC0; CAA images follow their per-image terms.
Commercial use notes the MetaBrainz support tier (see ADR 0007).
The W6b slice (release groups, URL relationships, music-video pairs,
ISRCs) is core CC0 data mirrored from the twice-weekly CC0 dumps on
the same terms: NC-licensed supplementary data (tags/genre
associations, ratings, annotations) is excluded at import and never
enters the mirror. Serve product reads from the mirror, not the live
API (at most 1 request/second per IP with a descriptive `nntune/<version>
( <contact> )` `User-Agent` for any live calls).

## Dev

```sh
# The real `workers/mb/wrangler.toml` is committed; ids come from `docs/ops.md`.
# Never commit secrets (Worker secrets are operator-set in Cloudflare).
cargo fmt --check --manifest-path workers/mb/Cargo.toml \
  && cargo clippy --manifest-path workers/mb/Cargo.toml --target wasm32-unknown-unknown -- -D warnings \
  && cargo test --manifest-path workers/mb/Cargo.toml
```
