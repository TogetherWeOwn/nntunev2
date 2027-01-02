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
page overhead, indexes, track packs and WAL. The candidate is expected
to exceed the 10 GB tier's growth threshold. That tier allocates
10,737,418,240 bytes and grows at 7,516,192,768 bytes used (70%).
Recording compaction or relocation is required before qualifying a
full-corpus candidate for the 10 GB tier.
[PlanetScale autoscaling and shrink][shrink]

## Lookup columns and indexes

The [MB Worker queries](../../workers/mb/src/lib.rs) and its
[release tracks](../../workers/mb/src/release_recordings.sql) and
[release search](../../workers/mb/src/release_search.sql) statements
cover catalogue reads and ingest matching. Direct API callers include
[collection/library](../../workers/api/src/catalogue.rs),
[requests](../../workers/api/src/track_requests.rs),
[request fulfilment](../../workers/api/src/request_fulfilment/mirror.rs),
[art membership](../../workers/api/src/catalogue_art.rs) and
[popular feed ISRC lookup](../../workers/api/src/popular_feed_history.rs).

| Read relation | Queried columns | Index or access path |
|---|---|---|
| artist | `mbid, name, sort_name, type, country` | MBID key, name trigram for similarity and `ILIKE` |
| release | `mbid, artist_mbid, title, release_type, year, caa_url, release_group_mbid` | MBID key, title trigram, non-null artist and group indexes |
| release_group | `mbid, name, artist_mbid, type` | MBID key |
| recording | `mbid, release_mbid, title, track_no, duration_ms` | MBID key, title trigram for the Worker's supported recording search |
| track | `release_mbid, recording_mbid, medium_no, track_no` | Release key, then track positions. API occurrence reads supply release or release/recording pairs. Performer credits on compilations supply only the recording |
| url | `mbid, url` | MBID key |
| artist_url | `artist_mbid, url_mbid, link_name` | Relationship key beginning with artist |
| recording_url | `recording_mbid, url_mbid, link_name, is_video` | Relationship key beginning with recording, then filter video rows |
| recording_music_video | `recording_a_mbid, recording_b_mbid` | Pair key plus the B-side index for symmetric lookup |
| recording_isrc | `recording_mbid, isrc` | Pair key and reverse ISRC index for fulfilment and history |

The candidate retains the recording title trigram index even though the
point-in-time counter was zero. The query supports recording search.
The track recording index and URL link reverse indexes also serve
writer cascades. Migration
[`0071`](../../migrations/0071_mb_url_link_indexes.sql) documents the
live replay timeout that required indexing URL deletes. The projection
packs the recording lookup and omits the URL link indexes and row audit
columns only in its read schema.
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
recording references, paired positions and edition titles. A second set of
pages lists each recording's tracks. Recording pages store the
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

1. Use isolated test-site stock with room for the original snapshot, the
   candidate, index build scratch and WAL. Load the verified CC0 source in
   `public` of `nntune_mb_prune_rehearsal`. Run
   `psql -X -v ON_ERROR_STOP=1 -f containers/mb-import/prune-mirror.sql`
   as the rehearsal schema owner. The transaction rolls back on error.
2. Compare the projected columns of all ten source relations to the
   candidate, with bidirectional `EXCEPT ALL` for track occurrences.
   Verify release searches, empty releases, track keyset paging and
   member-pair filtering, URL/video and reverse ISRC lookup. In the
   isolated database, grant equivalent API and Worker reader roles
   `USAGE` on `mb_pruned` and `SELECT` on their catalogue tables and
   track view using the live catalogue allowlist. Verify access through
   the view and role permissions on the backing table and checkpoint
   separately. Probe unqualified queries with `mb_pruned` first on the
   rehearsal search path and point statements that qualify `public` at
   the candidate explicitly. Include the recording-only request
   fulfilment plans that resolve the release through the recording row.
   Run `ANALYZE` and check plans and p95 on representative and large
   releases using the usual Worker deadline.
3. Measure candidate table, TOAST, and index space by summing
   `pg_total_relation_size(oid)` for ordinary relations in `mb_pruned`.
   Measure the provider volume with only the candidate loaded on
   isolated 10 GB stock and allow for replay WAL, maintenance and growth.
   Require a billing readback at the included tier and stable usage below
   the growth threshold. Qualify the smaller recording layout or the
   snapshot-backed projection with the same reader probes and measure
   total cost, including any external storage and requests.
4. Roll back the rehearsal by discarding the isolated database. The
   original `public` snapshot remains usable throughout the comparison.

## Live apply and rollback

The scratch migration has no manifest entry and the protected mirror
runner dispatches only approved, manifest-pinned writes. A production
candidate first needs a compatible publish path for its layout and
qualified readers, including explicit-schema API queries. The current
replay writes row-oriented `public.mb_track`, so a compatible publisher
must update packed occurrences by release. The other projection tables
copy data without foreign keys. Preserve cascade and set-null semantics
with explicit updates and deletes in the publish transaction or with
constraints and supporting indexes where applicable. Include the URL
reverse lookups that keep cascade work bounded. Preserve checkpoint
atomicity and demonstrate a real incremental cycle, including delete,
replacement and retry. Use the license admission and writer coordination in
the [mirror migration procedure](../../containers/mb-import/README.md#mirror-slimming-0065).

1. Record the production release evidence: exact checked and reviewed
   code, green CI and the [production deploy](../ops.md#production-deploys)
   it rode in on. Coordinate handback
   with the hourly replay operator after their release watch. Record the enabled
   timer, stop it during the approved write window, wait for the service
   to exit and reconcile local and remote checkpoint digests. Keep the
   refresh applier inactive.
2. Back up the branch and pair the verified, restored copy with the
   matching replay state. Rehearse the protected cutover and undo with
   real reader permissions on the restored copy. Protect the previous
   reader binding and checkpoint until the observation window closes.
3. Before cutover, verify `caching.disabled=true` on every MB mirror
   Hyperdrive config. Readers detect activation and rollback with a plain
   `SELECT` on the layout marker. Cached results can keep readers on the
   previous layout for up to about 75 seconds. See the Hyperdrive cache
   checks in [the operations runbook](../ops.md).

   Run the approved protected cutover. Verify the new readers and their
   query probes, then resume only the intended publisher and confirm a
   packet advances the new checkpoint. If the chosen cutover shrinks the
   existing volume, queue and apply PlanetScale's manual shrink during
   the announced restart window. Its completion and the primary capacity
   and usage metrics are separate from the SQL migration receipt.
4. Watch health and errors for 30 minutes. On regression, pause the
   publisher and restore the previous reader binding and writer
   version together. Pair any database restore with its captured replay
   state and replay forward from the matched checkpoint. Verify readers,
   effective grants, capacity and resumed replay before closing rollback.
5. Record the protected run, merge SHA, provider allocation in bytes and
   the displayed billable quantity in the release evidence. The goal is met
   when the primary is at the included 10 GB tier after the successful
   apply and watch.

[metrics]: https://planetscale.com/docs/api/reference/get_instant_branch_metrics
[shrink]: https://planetscale.com/docs/postgres/cluster-configuration/disk-autoscaling#manually-shrinking
