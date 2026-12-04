# MusicBrainz mirror disk reduction

The disk reduction targets the included PlanetScale storage allowance for
the shared MusicBrainz catalogue. PlanetScale bills the primary's provisioned
disk over time. PostgreSQL table and index sizes explain what occupies that
disk and help plan a shrink.

## Live baseline

On 2026-12-04 at 16:04–16:07 UTC the PlanetScale PS-5 `main` branch had no
replicas. Its primary reported **41,875,931,136 provisioned bytes (39 GiB)**
and **27,296,317,440 used bytes (25.42 GiB)**. The observer measured
**24,295,913,151 database bytes (22.63 GiB)** in a read-only session.
Use the `role=primary` values of `planetscale_volume_capacity_bytes` and
`planetscale_volume_disk_usage_bytes` from the [branch metrics API][metrics].
The response also contains a capacity series without a role.

Reproduce the relation breakdown using the observer and
[`mirror-size.sql`](../../containers/mb-import/mirror-size.sql).
Heap includes TOAST, visibility and free-space maps. Index sizes in
parentheses are main-fork bytes, so their sum can differ from the
all-forks index subtotal.

| Relation (names below omit `mb_`) | Heap bytes | All index bytes | Index main-fork bytes |
|---|---:|---:|---|
| track | 5,018,886,144 | 5,196,267,520 | pkey 3,221,626,880, recording_idx 1,974,640,640 |
| recording | 4,398,030,848 | 3,474,685,952 | title_trgm_idx 1,779,335,168, pkey 1,694,900,224 |
| release | 1,266,270,208 | 899,497,984 | title_trgm_idx 339,419,136, pkey 254,607,360, release_group_idx 213,221,376, artist_idx 92,151,808 |
| recording_isrc | 513,703,936 | 540,344,320 | pkey 331,292,672, isrc_idx 209,051,648 |
| url | 513,671,168 | 186,761,216 | pkey 186,761,216 |
| release_group | 501,268,480 | 187,940,864 | pkey 187,940,864 |
| artist | 301,056,000 | 276,299,776 | name_trgm_idx 146,857,984, pkey 129,384,448 |
| recording_url | 266,313,728 | 278,937,600 | pkey 190,767,104, url_idx 88,170,496 |
| artist_url | 165,814,272 | 293,781,504 | pkey 199,147,520, url_idx 94,633,984 |
| recording_music_video | 3,121,152 | 3,645,440 | pkey 1,998,848, b_idx 1,646,592 |
| cc0_refresh_state | 49,152 | 16,384 | pkey 16,384 |
| import_cursor | 49,152 | 16,384 | pkey 16,384 |
| import_dlq | 8,192 | 24,576 | pkey, table_dump_line_key, table_reason_idx each 8,192 |
| replication_packet | 8,192 | 24,576 | pkey, packet_id_key, applied_at_idx each 8,192 |
| import_state | 8,192 | 16,384 | pkey 16,384 |
| artist_redirect | 0 | 16,384 | pkey and artist_idx each 8,192 |
| recording_artist | 0 | 8,192 | pkey 8,192 |
| recording_redirect | 0 | 8,192 | pkey 8,192 |
| schema_migrations (unprefixed) | 16,384 | 16,384 | pkey 16,384 |

Track and recording total **18,087,870,464 bytes**, about 74% of the
database. The observer found `uuid` on all stored MBID columns already.
A 0.03% block sample found 16,586 track rows averaging 80 physical tuple
bytes and 11,848 recording rows averaging 102.25 bytes, with recording
titles averaging 20.16 payload bytes. Removing the entire existing
track relation would leave 14.08 GB before further compaction. Block
samples of the projected columns, scaled by the estimated row counts,
put eight non-track relations at about 6.17 GB of tuple data before
page overhead, indexes, track packs and WAL. The initial row-oriented
projection exceeded the 10 GB tier's growth threshold. That tier allocates
10,737,418,240 bytes and grows at 7,516,192,768 bytes used (70%).
The live cluster has `min_wal_size = 2048 MB` and
`max_wal_size = 8192 MB`. Twelve hours of two-minute provider WAL
samples on 2026-12-04 ranged from **2,147,483,648** to **2,264,924,160
bytes**. The baseline volume less the database and 2 GiB of WAL
leaves **852,920,641 bytes** of other overhead.

The branch parameter API reports that both WAL settings are adjustable
without a restart. A 256 MiB minimum and 512 MiB checkpoint trigger,
with 1 GiB reserved for WAL, leave **5,589,530,303 bytes** for catalogue
relations at the observed overhead. The checkpoint trigger is a soft
limit. Check disk and WAL usage with normal replay and maintenance at
the selected settings before relying on that projection.
[PlanetScale autoscaling and shrink][shrink]

## Full-corpus sizing

The PostgreSQL 18 build used the verified CC0 export
`20261128-002205` at sequence 190836. It packed 41,158,185 recordings,
20,535,115 distinct recording titles and 59,287,059 track occurrences.

| Packed relations, including indexes and TOAST | Bytes |
|---|---:|
| Recording pages | 1,389,568,000 |
| Title dictionary and bitmap search indexes | 2,002,632,704 |
| Track pages | 362,151,936 |
| Releases, artists, groups, URLs, links, ISRCs, checkpoint and empty replay overlay | 1,654,390,784 |
| **Total** | **5,408,743,424** |

With a 1 GiB WAL reserve and the measured provider overhead, the trial
projects **7,335,405,889 used bytes**, leaving **180,786,879 bytes**
below the 70% growth threshold. With the current WAL minimum it would
use **8,409,147,713 bytes**. Plan for a 256 MiB WAL minimum and a 512 MiB
checkpoint trigger, and measure WAL usage with normal replay before shrinking.

Seven recording searches took 7–117 ms on the trial database. They
covered a common title, a deep offset, a missing title and both high
and fallback similarity floors. Artist and release similarity probes
took 9–36 ms. Substring probes with usable trigrams took 60–65 ms.
Short substring probes without a usable trigram took 538–539 ms
with a 100-hit limit. Verify latency on the serving Workers and
measure the live overlay growth during the watch.

## Lookup columns and indexes

The [MB Worker queries](../../workers/mb/src/lib.rs) and its
[release tracks](../../workers/mb/src/release_recordings.sql) and
[release search](../../workers/mb/src/release_search.sql) statements
cover catalogue reads and ingest matching. Direct API callers include
[collection/library](../../workers/api/src/catalogue.rs),
[requests](../../workers/api/src/track_requests.rs),
[request fulfilment](../../workers/api/src/request_fulfilment/mirror.rs),
[art membership](../../workers/api/src/catalogue_art.rs),
[recording duration for metering](../../workers/api/src/meter_sink.rs) and
[popular feed ISRC lookup](../../workers/api/src/popular_feed_history.rs).

| Read relation | Queried columns | Index or access path |
|---|---|---|
| artist | `mbid, name, sort_name, type, country` | UUID prefix for point reads, trigram bitmaps for similarity and substring search |
| release | `mbid, artist_mbid, title, release_type, year, caa_url, release_group_mbid` | UUID prefix, trigram bitmaps, and packed reverse lists for non-null artists and groups. Point reads reconstruct the default artwork URL and preserve overrides and `NULL` |
| release_group | `mbid, name, artist_mbid, type` | UUID prefix for point reads |
| recording | `mbid, release_mbid, title, track_no, duration_ms` | UUID prefix for bounded lookup. Trigram and trigram-count bitmaps select matching dictionary titles and give their pg_trgm similarity |
| track | `release_mbid, recording_mbid, medium_no, track_no` | Release UUID prefix, then the release's track span. API occurrence reads supply release or release/recording pairs |
| url | `mbid, url` | UUID prefix, retaining artist and video relationship targets |
| artist_url | `artist_mbid, url_mbid, link_name` | Artist UUID prefix |
| recording_url | `recording_mbid, url_mbid, link_name, is_video` | Recording UUID prefix for video-marked rows, the only rows current readers request |
| recording_music_video | `recording_a_mbid, recording_b_mbid` | Pair key plus the B-side index for symmetric lookup |
| recording_isrc | `recording_mbid, isrc` | Compact code arrays keyed by recording UUID prefix, and reverse postings keyed by ISRC prefix |

The candidate retains recording title search through a bitmap trigram
index. Artist and release substring search uses the same trigram postings
as similarity search and checks each candidate with `ILIKE`.
The existing track recording index and URL link reverse indexes also
serve writer cascades. Migration
[`0071`](../../migrations/0071_mb_url_link_indexes.sql) documents the
live replay timeout that required indexing URL deletes. The projection
omits these writer indexes and row audit columns only in its read schema.
The live loader, replay, refresh, import DLQ and checkpoint ledger keep
their write contract. Credits and redirects are outside the traced read
set at this revision. Repeat the inventory on the release revision.

## Dormant migration and verification

[`prune-mirror.sql`](../../containers/mb-import/prune-mirror.sql) builds
`mb_pruned` on a disposable, named PostgreSQL 18 database using one
consistent source snapshot. It retains all occurrence rows through a view
over pages keyed by the first two bytes of a release UUID. Each track page
uses the corresponding release page's UUID directory and stores cumulative
track offsets into arrays of
recording references and paired positions. Recording pages store the
original UUIDs. Each reference encodes a recording page and a slot in it.
The release key bounds the page lookup and the offsets bound the release's
slice. The group order preserves repeated
recordings, pregaps, and multi-medium releases.
Existing queries still define their own order, filters and bounds. Source
material must come from a verified CC0 core dump using the existing
loader and relationship allowlist. Retain the checkpoint and source
digest. ADR [0007](../adr/0007-mb-mirror.md) and
[0016](../adr/0016-private-musicbrainz-live-data-feed.md) govern the mirror
and the private replay source.

Packed recording point reads use `mb_recording_lookup(uuid[])`. The
`mb_recording` view expands every page and is used for snapshot equality
checks. Each recording title page contains up to 256 ordered labels and
stores the ranges of recordings carrying each label. The
[roaringbitmap extension][extensions] stores one bitmap per trigram and
trigram count. Their intersections give each title's exact shared count.
Search computes the same score as pg_trgm and resolves recording UUIDs
only from the postings that overlap the requested page.

Replay maintains a small row overlay with tombstones over the packed
snapshot. A packet compares touched keys with the effective lookup
results, writes their replacements and tombstones, and advances the
checkpoint in one transaction. A lost commit response leaves the
durable outbox safe to retry. Track and title lookups use the same
overlay, preserving ordering and pagination when changed rows mask
base hits. Monitor overlay bytes along with WAL and provider usage.

1. Use isolated test-site stock with room for the original snapshot, the
   candidate, index build scratch and WAL. Load the verified CC0 source in
   `public` of the isolated site database. The SQL also accepts the
   CI database name `nntune_mb_prune_rehearsal`. Run
   `CREATE EXTENSION roaringbitmap WITH SCHEMA public` as a role
   authorized to install the supported extension. Run
   `psql -X -v ON_ERROR_STOP=1 -f containers/mb-import/prune-mirror.sql -f containers/mb-import/compact-delta.sql`
   as the rehearsal schema owner. Each transaction rolls back on error.
2. Use normal PR tests for projected-column and track-occurrence equality,
   including bidirectional `EXCEPT ALL` for tracks. For source parity, select
   only `mb_recording_url` rows with `is_video` and `mb_url` rows referenced by
   those rows or by `mb_artist_url`. On the workers.dev test site, verify
   release searches, empty releases, track keyset paging and
   member-pair filtering, URL/video and reverse ISRC lookup. In the
   isolated database, grant equivalent API and Worker reader roles
   `USAGE` on `mb_pruned` and `SELECT` on their catalogue tables and
   track view using the live catalogue allowlist. Verify access through
   the view and role permissions on the backing table and checkpoint
   separately. Set `MB_BACKEND=compact` on both test-site Workers.
   Include the recording-only request
   fulfilment plans that resolve the release through the recording row.
   Run `ANALYZE` and check plans and p95 on representative and large
   releases using the usual Worker deadline.
3. Measure the full CC0 corpus, including table, TOAST, and index space,
   by summing `pg_total_relation_size(oid)` for ordinary relations in
   `mb_pruned`. Account for provider disk overhead and reserve headroom
   for replay WAL, maintenance and growth below 7,516,192,768 used bytes.
   Include storage and request charges in the cost comparison for any
   data served from another origin.
4. Roll back the rehearsal by discarding the isolated database. The
   original `public` snapshot remains usable throughout the comparison.

## Live apply and rollback

Use the [production release procedure](../../CONTRIBUTING.md#production-releases)
and the [protected mirror workflow](../../.github/workflows/mb-replay-staging.yml).
Use the reviewed SHA for staging and verify every bound reader build can use
both layouts. The marker switches the reader query set in the same transaction
as catalogue grants. Each replay outbox is bound to the schema it writes.

1. Announce the UTC mirror window to the release coordinator and record
   the enabled timer.
   Install the exact reviewed forced command through the existing
   [mirror host procedure](../../containers/mb-import/README.md#protected-staging-dispatch).
   Dispatch `compact-pause`. If an hourly run is still in progress, let
   it exit and dispatch again. Keep the export refresh applier inactive.
   In the agreed window, before compact grants, record the bound reader
   roles and their current grants in the private release receipt. Check
   Hyperdrive binding identities and read the row catalogue's table and
   schema ACLs and role memberships in a read-only session. Record each
   bound role's effective access. Include `nntune_mb_production_reader`
   in the compact grants and rollback proof if provisioning has completed.
   If that role is absent, coordinate with rank 164 to hold the row-only
   provisioner until the compact-layout grant path passes review and rehearsal.
2. Take a fresh PlanetScale backup. Capture the matching replay store
   and checkpoint while both appliers are quiet. On the temporary
   provider restore, confirm the checkpoint and run affected lookups
   through the actual reader roles. Rehearse switching back to the row
   layout and reconciling its checkpoint with the saved replay store.
   Record the written undo and the independent release review before
   continuing. Check that the existing volume can hold the old and compact
   catalogues, build scratch and WAL during the overlap.
3. Use `compact-build` to build the sealed candidate and its replay
   overlay. Check `compact-status` for matching checkpoints and
   projected space. Confirm the reader inventory is current and pass the
   digest to `compact-activate`. If a phase
   loses the response, get a fresh status before retrying. Activation
   keeps the timer paused. Try the reader probes using their serving
   bindings and confirm their effective grants match the recorded scope.
   Use a fresh digest with `compact-resume` and confirm
   an hourly packet advances the compact checkpoint.
4. Pause replay again and reconcile the advanced checkpoint. Record both
   old and compact checkpoints. Use the fresh status digest with
   `compact-retire` to reclaim disk from the former row tables. Resume
   replay with a fresh digest. Verify both WAL settings and provider
   usage before requesting the manual PlanetScale shrink. Perform the
   provider restart in the announced window and verify replay after it.
5. Watch lookup errors, latency, replay and provider disk usage for
   30 minutes. Before retirement, rollback uses `compact-pause`, the
   paired original replay store if the compact writer advanced,
   `compact-undo` and `compact-resume`. After retirement, restore the
   provider backup and the paired replay store together before resuming
   the row layout. Restore the prior reader bindings if they changed,
   verify grants against the pre-apply inventory, rerun the reader lookups
   and confirm the next packet publishes.
6. Record the protected workflow receipts, merge SHA, primary provisioned
   and used bytes, and the displayed billable disk in the release record
   and queue row after the watch.

[metrics]: https://planetscale.com/docs/api/reference/get_instant_branch_metrics
[shrink]: https://planetscale.com/docs/postgres/cluster-configuration/disk-autoscaling#manually-shrinking

[extensions]: https://planetscale.com/docs/postgres/extensions
