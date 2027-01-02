# mb-import — MusicBrainz mirror import and refresh

Container image for the two batch jobs behind `nntunev2-mb`
(ADR 0007). Interactive traffic never runs here.

> **Decision changed (2026-11-03):** [ADR 0012 §5](../../docs/adr/0012-compliant-youtube-video-and-brainz-data.md)
> and the amended [ADR 0007](../../docs/adr/0007-mb-mirror.md) drop the
> hourly Live Data Feed: the mirror is CC0-only on twice-weekly core
> dumps with a ≤4-day freshness target, and no MetaBrainz supporter
> tier, account or token is held. The replication job, its packet
> ledger and the <2 h SLO below describe the superseded hourly design
> that is still in the tree — do not configure schedules or
> monitoring against them for the CC0 mirror. Retiring/replacing
> them is part of the follow-on mirror build change, not done here.

[The Rank 164 licence decision](https://github.com/TogetherWeOwn/nntunev2/pull/2442)
authorizes signed hourly packets for the private non-commercial launch.
The [Live Data Feed job](#live-data-feed-replay) uses a separate entry point.

## Publication during catalogue changes

**Stop before import, replay, replacement or restore unless the coordinator
below is in service.** This tree supplies only the writer. It cannot close
admission in a separate application database on its own. There is no
production coordinator here. Never install the disposable test fixture to
enable a job. Neither stopping a timer nor changing a grant proves that a
publication has finished.

### Required application contract

All publishers, including automatic and manual imports, recovery jobs and
every way of turning publication back on, must share one coordinator. It
owns a permanent, logged single row in `public.nntune_placement_gate_v1`
on the authoritative writable mirror. The only key is `singleton=true`.
The required non-null fields are `installed boolean`, `offline boolean`
and `in_flight bigint` (nonnegative). Only the writer, and the coordinator
for one reference replacement (a `reference:` operation it settles itself),
set or clear `writer uuid` and `operation text`, always together. After a
restart or restore, only the Operator reopens such a hold, and only by
[these steps](../../docs/track-requests.md#reopening-the-gate-after-a-restart-or-restore).
Start offline and uninstalled.
Keep the existing reader read-only. The coordinator needs its own trusted
path to the primary and the logged `public.nntune_placement_claims_v1`
[ledger](tests/placement_fixture.sql). Keep the claim UUID and publisher
immutable. A publisher identifies exactly one application environment.
Only attest `installed` after fencing old binaries, verifying transaction
evidence for each publisher and reconciling all earlier work.

1. Before the final placement read, commit a unique, single-use publication
   claim and increment `in_flight` in the same durable transaction. Update
   the singleton only where `installed AND NOT offline AND writer IS NULL
   AND operation IS NULL`. Require exactly one row and a confirmed commit.
   On refusal, missing state or uncertainty, publish nothing.
2. Inside the application visibility transaction obtain
   `pg_current_xact_id()`, the primary's start as
   `(extract(epoch FROM pg_postmaster_start_time())*1000000)::bigint` and
   `current_setting('cluster_name')`. In one statement, durably set the
   claim's `app_xid`, `app_started_us` and `app_incarnation` to these
   values only if both `app_xid` and `retired_at` are null. The
   [binding](tests/placement_claim_binding.sql) refuses a bind without
   the start and any later change to a bound or retired claim, and lets
   no login set `created_at`.
   Require exactly one row and a confirmed bind commit. Abort on refusal
   or uncertainty. Only then reread the authoritative release, medium,
   position and recording and verify the source for every chosen track.
   Reject a stale selection without visibility, settlement or notice. Keep
   the original request available for a matching retry. Commit a matching
   publication and its notification intent once against the original.
   In that same transaction, after the bind, insert the claim's row in the
   [receipt table](tests/publication_receipts.sql). A transaction number
   survives a restore and is reused after it, so only this row proves that
   the claim's publication committed.
3. Keep a bound claim through the application's actual commit or abort.
   It has ended only when its transaction committed with the claim's exact
   receipt, or aborted with no receipt naming the claim or the transaction.
   An abort leaves no row, so the writer accepts one only for a claim
   bound under the pinned start while that start still reports its pinned
   `lifetime`, or under an earlier start that the pins list in `continues`
   with a transaction below that start's recorded end. A crash inside a
   start can lose an acknowledged asynchronous commit and reuse its
   number, so after one an abort proves nothing. A claim bound before the
   binding existed, or under any other start, stays open whatever its
   age. Any other ending keeps the claim open. An asynchronous commit is
   visible before it is durable, so retire only once the application has
   flushed its WAL past every outcome read, with no crash since. A
   transaction's status is current, but its receipt is read in the
   statement's snapshot, so read a commit that snapshot does not show
   again rather than count its receipt missing. Retire only a still-open
   row with the observed claim, transaction and start.
   Decrement the counter in the same commit, once per row actually
   retired. If the writer retired it first, do nothing. Never rebind or reuse the claim. An unbound claim
   can be cancelled by setting `retired_at` while `app_xid IS NULL`. This
   prevents a delayed bind.
4. An enable operation must verify the current target and maintenance run,
   then conditionally clear only `offline` on the same row with `installed`,
   both writer fields null, `in_flight=0` and no open claims. Serialize this check with
   maintenance changes and reject stale approvals. A deployment, retry or
   grant must never reset ownership, bypass admission or reuse an earlier
   verification.

### Interrupted publication

The writer closes admission durably and reconciles open claims without
waiting for another release. A competing drain must retry. An identical
retry after interruption can take ownership and fence the earlier writer.
Keep admission closed until the switch or rollback has been confirmed.

### Restricted writer rehearsal

For a private rehearsal on two primaries, the [writer](placement.py)
can check the application directly through a separate read-only psql
session. Keep the existing catalogue reader read-only. The writer
requires the same logged gate, ledger and application protocol above.
No extension, remote SQL login on the mirror or control-file access is
required. Do not mix this mode with the SQL fixtures below.

**Before admitting a publisher**, pin both direct routes outside the
two databases. Set `MB_PLACEMENT_AUTHORITY` to an operator-controlled
JSON file that the writer can read but cannot change. Its `mirror` and
`application` objects each have these fields.

| Field | Required value |
| --- | --- |
| `host`, `port` | Direct endpoint or private socket directory and integer server port |
| `database`, `database_oid` | Expected database name and integer OID |
| `login`, `login_oid` | Dedicated login and integer role OID |
| `incarnation` | Independent 32-character lower-case hex value that the launcher sets as `cluster_name` for this launch only, outside the data directory |
| `started_us` | Postmaster start time in integer microseconds since the Unix epoch |
| `lifetime` | Application only, optional: `pg_stat_checkpointer.stats_reset` in integer microseconds since the Unix epoch, read after the start began (PostgreSQL 17 or later). It must be earlier than `started_us`. A crash reinitialization changes it. Without it, or once it changes, no abort under the pinned start counts |

Upgrade the writer before adding `lifetime`, because an earlier writer
refuses pins that carry it. An earlier writer counts an abort under the
pinned start after a crash, so do not roll back to one while such claims
are open.

The top-level `publishers` array lists one to 128 application
environment IDs on that one application primary, each as 32 lower-case
hex characters. The mirror route must match the writer's explicit
`PGHOST`, `PGPORT`, `PGDATABASE` and `PGUSER`. Use direct, uncached
connections. TCP requires verified TLS. The disposable test uses
isolated Unix sockets. The application session receives no mirror
credentials. There is no hosted authentication or deployment wiring here.

The application login needs only the environment ID column on
`public.storage_environments`, the receipt table and ordinary transaction
status reads.
The replay login needs its existing catalogue rights, temporary tables,
read access to the gate and claims, and updates to the owner, operation,
count and retirement timestamp. Keep login and identity configuration
outside the replay role's control. Use one application connection per
drain and one mirror session while waiting. Budget separately for
competing jobs and for the subsequent apply and verification connections.

Every batch checks the pinned application identity and transaction
outcomes together. Retirement compares the claim, publisher, observed
transaction and its start again. A bind that wins the race forces another check.
Timeout, cancellation and uncertain outcomes leave the writer hold in
place once acquired. Retry the identical operation after restoring proof.

**Stop on any loss of continuity.** Fence every old job and publisher
independently before changing a route or pin. A copied database, matching
environment ID or matching transaction number cannot prove that a
publisher used this primary. After a restart, require independent
confirmation of the same original instance and complete transaction
history before renewing the start time. If the route can silently switch,
the primary can be restored in place, or that proof is unavailable,
keep admission closed. Never generate a new pin from the suspect target.

### The API's coordinator login

The API is the coordinator's publisher half. Its `MB_PLACEMENT_DB` login gets its
rights on the mirror primary from
[placement_coordinator_grants.sql](placement_coordinator_grants.sql) and loses them
through [placement_coordinator_revert.sql](placement_coordinator_revert.sql). Keep
it apart from the replay login. It can count claims, bind and retire them, hold the
gate for a reference write and read the columns a publication rereads. It cannot
install or open the gate, delete a row or change the catalogue. The file pins the
primary the way `MB_PLACEMENT_AUTHORITY` pins `mirror`, so a standby, a copy or
another start gets no grant. The pins are checked only when the file runs, and they
do not say where the API's binding leads. After a restart or restore the gate's own
rules decide whether it may open.
`bash containers/mb-import/tests/test_placement_coordinator.sh` checks all of this
on a disposable primary and standby. The [runbook](../../docs/ops.md#placement-coordinator-binding)
has the order of steps and the check of the binding's own route.

### SQL coordinator fixtures

Without the direct authority file the coordinator must supply both
functions before the writer starts. They receive no claim IDs, so they
cannot check receipts and cannot tell a restored history apart. Use them
only for loopback tests.

- `public.nntune_placement_ready_v2(uuid,text[],xid8[])` receives a fresh
  drain ID and aligned arrays of publishers and application transaction
  IDs. Return true only if **every** pair is verified on the application
  primary that bound it and every transaction has committed or aborted.
  A running transaction requires a fresh check. Leave admission closed
  on missing history, uncertain identity, timeout or loss of contact.
  The age of a claim never proves completion.
- `public.nntune_placement_disconnect_v2(uuid)` closes only that drain's
  connections on success, error or cancellation. Use a dedicated writer
  session. After interruption retry with a new drain ID and fresh checks.
  Never carry a result or connection over to another attempt.

The [single-instance fixture](tests/placement_local.sql) works only when
both databases share one PostgreSQL instance. Never use the mirror's
transaction history for a separate application primary. An unrelated
transaction on the mirror can have the same number.

The [two-primary coordinator](placement_primary.sql) is for isolated
loopback tests. Run `bash containers/mb-import/tests/test_placement_primary.sh`
on Linux with PostgreSQL 18, dblink and user namespaces. It starts and
removes both primaries and also exercises the restricted writer.
`bash containers/mb-import/tests/test_placement_claim_binding.sh` checks
the binding on a populated ledger, its restricted logins, reversal with
[placement_claim_binding_revert.sql](tests/placement_claim_binding_revert.sql)
and reapply.
The SQL coordinator holds the registrations fixed
during the drain, reuses one connection per application primary and
checks up to 128 bindings per read-only transaction. Checks back off
from 50 to 250 ms within the writer's 15-second drain timeout. Budget
for the remote statement to finish on cancellation. A blocked lock
wait is limited to 250 ms and a remote statement to two seconds.

Before admitting a publisher, pin its application environment, system
identifier, timeline, database name and OID, server start time and port
from the trusted application connection. Keep that mapping fixed for the
life of the claims. The coordinator checks the identity and reads the
transaction status in one read-only query on the application primary.
After a restart, independently verify continuity of the original primary
and its history before renewing the start time. Never repoint outstanding
claims to a replacement, a clone or an earlier backup. Keep publication
closed when that continuity is uncertain.

Launch every start with its own `cluster_name`, set by the launcher
outside the data directory, so two starts never share an identity and a
restored copy cannot bring one back. Neither launch in this repository
does that. We do not launch the hosted application primary, so nothing
we control makes its `cluster_name` unique per start. The
[self-hosted trial](../../ops/staging-trial-pg/compose.yml) sets none,
and without one no publisher can bind a claim and the writer refuses its
pins. Neither can carry an aborted claim over a restart.

To carry aborted claims over a restart, read the running start's
`cluster_name`, start time, system identifier and
`pg_current_wal_insert_lsn()` from that primary, stop it cleanly and
record its `pg_controldata` outside the data directory. The record names
its start. Add only that start to the application pin's `continues`, as
`[incarnation, started_us, end]` with the record's `NextXID` as `end`
(`epoch * 4294967296 + xid`). Do so only when the record says `shut down`
at or after the WAL position read before the stop, the
`pg_stat_checkpointer.stats_reset` read before the stop is still the
stopped start's pinned `lifetime`, and the new start reports that
checkpoint, redo location, timeline and system identifier under an
incarnation of its own. A byte copy of the stopped primary holds
the same transactions below `end`, so it is equivalent. The writer
accepts an abort under that start only below `end`, so a later start's
work never passes as the earlier start's, even when a stored record
matches a copy. After a crash or any restore there is no such record, so
the claims of the old start stay open and keep the writer held. A
backend crash inside one start keeps the start time but can lose its
acknowledged asynchronous commits. It changes `stats_reset`, so aborts
bound before it stay open and that start is never added to `continues`.

The disposable clusters share a local test login. This test provisions
no hosted connection. Do not install the fixture on a service or give a
mirror reader application access.

Retry the same writer after restoring proof. Stop on any mismatch between
the counter and open ledger. Do not repair by zeroing the count. Retirement
only permits a catalogue change. It never completes a request or sends a
notice. The application must recover that intent from its own durable state.

### Writer recovery and cutover

[The writer](placement.py) commits a unique owner before waiting up to 15
seconds for earlier claims to finish. A drain timeout leaves catalogue rows
and cursors unchanged. Each transaction that can change a placement locks
and rechecks the owner through commit. A retry of the same operation
takes a fresh owner, so late commands from an earlier process cannot write
or reopen. A different operation must wait for recovery.

- For replay and snapshot deltas, keep the exact source and outbox or spool.
  Retry after resolving the cause of a failure. A committed result is
  recoverable only at the matching operation, sequence, schema and digest.
  A rollback leaves the writer closed for an identical retry. Never clear a
  claim because a client timed out. Stop on diverging checkpoints.
- Full imports require an offline target throughout. Use the same immutable
  files, table selection and seed to resume. Each chunk commits separately.
  The last step releases only writer ownership. Keep the target offline
  until the complete catalogue, source checkpoint, links and title evidence
  have been verified. An earlier title checkpoint cannot confirm a new
  dump. Revalidate or clear titles before use. A changed batch cannot
  resume an interrupted one. If recovery is impossible, retain the failed
  target and rebuild separately.
- Before a database restore, binding switch, manual repair or code backout,
  independently close publication across **both** targets and drain all
  claims. Keep this hold outside anything being restored. Fence old jobs,
  verify the settled mirror and source together, reconcile outstanding
  work and verify the active binding before reopening. Never trust a
  restored copy of the gate as proof. Keep publication closed if reverting
  to a writer that lacks this protocol.

## Jobs

| Job | Trigger | Script | SLO |
|---|---|---|---|
| Initial import | manual Container run | `import.sh <curated-dir>` (ten `mbdump-<table>.tsv` files — `artist`, `release_group`, `release`, `recording`, `track`, `url`, `artist_url`, `recording_url`, `recording_music_video`, `recording_isrc`; `MB_IMPORT_CREDITS=1` adds the three [0070](#recording-credits-and-redirects-0070) files; missing input is fatal; optional `DUMP_SEQ=<n>` seeds `mb_import_state.last_packet` forward-only; `MB_IMPORT_CHUNK_LINES=<n>` sizes chunks, default 2000) | kill-safe and idempotent: each file is keyed by its SHA-256 in `mb_import_cursor`, then applied in one-transaction chunks (validate via `mb-validate` -> `COPY` -> typed upsert -> cursor advance). The same dump resumes after its last committed chunk; after completion a changed dump gets a fresh cursor even if it has the same or fewer lines. Poison rows land in `mb_import_dlq` per dump with reason + raw line instead of aborting the run. Duplicate valid keys within one dump — MBIDs on the entity and `url` tables, the `(artist, url, link)` / `(recording, url, link)` triples on the URL-relationship tables, the unordered recording pair on `recording_music_video`, the `(recording, isrc)` pair on `recording_isrc`, the `(release, medium, track)` position on `mbdump-track.tsv` — or a cursor ahead of that dump are fatal; the same key in a later dump is allowed and uses the forward-only upsert (`WHERE updated_at < EXCLUDED.updated_at`). Duplicate checks COPY-decode and canonicalize keys the way the validator normalizes them (lowercase UUIDs, plain integers, literal bools, uppercase ISRCs, the music-video pair sorted like the canonical ETL ordering), so an octal/hex-escaped alias for an already-listed key is refused, not loaded beside it. `DUMP_SEQ` seeds `last_packet` only when it advances the cursor, never touches `last_applied_at`/`lag_seconds`, so an older dump never rolls back newer rows or rewinds replication. A dump whose `artist_url`, `recording_url`, `recording_music_video`, `recording_isrc` or `recording_artist` rows are older than a stored row of that table, or whose loadable rows of one such table carry more than one timestamp, is refused before any write. Seed `last_packet` via `DUMP_SEQ` (or manually) so per-packet lag accounting has a baseline. See [import admission](#import-admission) and [writer recovery](#writer-recovery-and-cutover). |
| Replication | retired (no schedule) | `replicate.sh` refuses every invocation | Hourly Live Data Feed packets carry the NC licence variant and never enter the CC0-only mirror; product reads come from the twice-weekly CC0 core dumps via the initial-import job above. The retired script exits 2 **before** reading secrets, touching the network, or writing any state, preserving the old pending-apply refusal signal for callers that branch on it. The per-packet SLO contract in ADR 0007 (each applied packet within 2 h of publication, evidence in `mb_replication_packet.lag_secs`) stands for whenever packet application returns under a CC0-compatible feed. (Sources: `replicate.sh:1-7` (retirement, exit 2, no state); `docs/adr/0007-mb-mirror.md:24-26` (SLO); `migrations/0017_mb_replication_packet_ledger.sql`; `migrations/0001_mb_mirror.sql:57-65` (state columns).) |

## Initial dump ETL

Run `DUMP_TS=<ISO-8601 timestamp> ./etl.sh <mbdump-dir>` before
`import.sh <mbdump-dir>/curated`. The input directory must contain the official,
headerless MusicBrainz COPY files from the CC0 core dump: the entity files
(`artist` with `artist_alias` and `artist_type`/`area`/`iso_3166_1` lookups,
`release` with `release_alias` and `artist_credit_name`/`release_country`/`release_unknown_country`,
`release_group` with `release_group_alias` and `release_group_primary_type`,
`recording` with `recording_alias`/`medium`/`track`, `work` with
`work_alias`/`work_type`, `label` with `label_alias`/`label_type`) plus the relationship files
(`url`, `link_type`, `link`, `link_attribute_type`, `link_attribute`,
`l_artist_url`, `l_recording_url`, `l_recording_recording`, `l_recording_work`,
`l_artist_recording`, `l_artist_release`, `l_artist_work`, `release_label`, `isrc`,
`recording_gid_redirect`, `artist_gid_redirect`) listed in `etl.py`. The ETL
writes the ten curated import files, the three 0070 files and the sidecars below
into an immutable snapshot and atomically swaps
`<mbdump-dir>/curated` to point to it; previous snapshots
are retained. It uses the image's Python 3 and a temporary, disk-backed SQLite
projection (no external database). `stream_extract.py` admits the same required
tables as `.gz` inputs for the disk-bounded path.

The sidecar `mbdump-release_credit.tsv` contains the release MBID, zero-based
credit position, artist MBID, credited name, join phrase, and dump timestamp.
It keeps every credit position and the upstream COPY text, not just the first
artist in the release row.

The sidecar `mbdump-artist_alias.tsv` contains the artist MBID, alias name,
locale (empty for NULL), sort name, primary-for-locale (`t` or `f`), and dump
timestamp. Keys use the COPY-decoded name and locale. Each key keeps one
source row's COPY text: primary wins, then the greatest raw sort name, then
the lowest alias ID. Missing artists and malformed primary flags refuse ETL.

`mbdump-recording_alias.tsv` uses the same columns and tie-break, with a
lowercase recording MBID instead of an artist MBID. It is sorted by MBID,
decoded alias name, and decoded locale. It includes aliases for recordings
with no track, and refuses malformed projected fields or missing recordings.
An empty `recording_alias` input produces an empty sidecar; disk-bounded
mode writes the same TSV content under `.tsv.gz`.

`mbdump-release_alias.tsv` uses the same columns and tie-break, keyed by
the exact release MBID in `mbdump-release.tsv`. The 16-column CC0
`release_alias` input uses the same COPY positions as `recording_alias`.
Rows sort by release MBID, decoded alias name, and decoded locale. Malformed
projected fields or missing releases refuse publication; an empty input
produces an empty sidecar. Disk-bounded mode emits the same rows as `.tsv.gz`.

`mbdump-release_group_alias.tsv` uses the same columns and tie-break, but
keys aliases by the exact group MBID from `mbdump-release_group.tsv`, not a
release MBID. The required CC0 `release_group_alias` input has 16 COPY fields:
ID, parent, name, locale, sort name, and primary flag are at positions 1, 2,
3, 4, 8, and 15, respectively. Rows sort by group MBID, decoded name, and
decoded locale. Groups without aliases produce no sidecar rows; an empty
input produces an empty sidecar. Dangling group references or malformed
projected fields refuse publication. Disk-bounded mode emits the same TSV
content under `.tsv.gz`.

The sidecar `mbdump-work.tsv` contains the work MBID, title, work-type name
(`\N` for an untyped work), and dump timestamp, ordered by upstream work ID.
It preserves the COPY text of the title and type name. A non-NULL type ID
with no lookup row refuses publication; an empty `work` file produces an
empty sidecar. Disk-bounded mode emits the same TSV content under `.tsv.gz`.

`mbdump-work_alias.tsv` uses the alias columns and whole-row tie-break above,
keyed by the work MBID in `mbdump-work.tsv`, not a recording MBID. The required
CC0 `work_alias` input has 16 COPY fields and uses the same field positions as
`release_group_alias`. Rows sort by work MBID, decoded alias name, and decoded
locale. Works without aliases produce no rows; an empty input produces an
empty sidecar. Malformed projected fields or missing works refuse publication.
Disk-bounded mode emits the same TSV content under `.tsv.gz`.

The `mbdump-artist_recording.tsv`, `mbdump-artist_release.tsv`, and
`mbdump-artist_work.tsv` sidecars contain the artist MBID, the corresponding
recording, release (not release-group), or work MBID, link-type name (raw COPY
text), and dump timestamp. `mbdump-recording_work.tsv` has the same shape.
Nine-field COPY rows supply link, source, and target IDs at positions 2–4.
The ETL resolves `link → link_type` and verifies the declared direction.

Rows sort and deduplicate by source MBID, target MBID, and decoded type name,
keeping the smallest raw COPY spelling for ties. Empty sources emit empty
sidecars; malformed fields, missing endpoints, links or types, and wrong
direction refuse publication. Disk-bounded mode writes `.tsv.gz`. URL/video
allowlists and the SQL importer's ten inputs are unchanged.
See upstream [core table membership](https://github.com/metabrainz/musicbrainz-server/blob/master/lib/MusicBrainz/Server/Constants.pm)
and the [core export definition](https://github.com/metabrainz/musicbrainz-server/blob/master/admin/ExportAllTables).

`mbdump-recording_recording.tsv` contains `entity0` recording MBID, `entity1`
recording MBID, link-type name (raw COPY text), and dump timestamp. It keeps
both directions if present and deduplicates by directed MBID pair and decoded
type name, retaining the smallest raw COPY spelling. It excludes the pinned
music-video type, not the pair: a separate song relation on the same endpoints
still appears. The existing undirected video projection is unchanged. Empty or
video-only input yields an empty sidecar; malformed or dangling references
refuse publication. Disk-bounded mode writes the same content as `.tsv.gz`.

`mbdump-label.tsv` contains label MBID, name, label code, label-type name,
and dump timestamp, ordered by upstream label ID. An absent code or type is
`\N`. `mbdump-release_label.tsv` contains release MBID, label MBID, catalogue
number, and dump timestamp. Rows without a label do not produce edges. For
real labels, a missing catalogue number becomes empty text. Edges are sorted
and deduplicated by release MBID, label MBID, and COPY-decoded number, then
re-escaped without changing case or whitespace. Both sidecars use `.tsv.gz`
in disk-bounded mode. Malformed fields and dangling references used by these
projections refuse publication, even if other edges are valid.

`mbdump-label_alias.tsv` uses the alias columns and whole-row tie-break above,
keyed by the exact label MBID in `mbdump-label.tsv`. The CC0 archive member
`mbdump/label_alias` has 16 COPY fields: alias ID, label ID, name, locale, sort
name, and primary flag are at positions 1, 2, 3, 4, 8, and 15. Rows sort by
label MBID, COPY-decoded name, and COPY-decoded locale. An empty input emits
an empty sidecar; malformed projected fields or dangling label IDs refuse
publication. Disk-bounded mode emits the same TSV content under `.tsv.gz`.

### Parity sidecars (`MB_ETL_KEEP_DIR`)

`MB_ETL_KEEP_DIR=<dir>` (a directory of `artists.txt`, `release_groups.txt` and
`recordings.txt`: lowercase MBIDs, one per line, taken from the live mirror's
search views) switches the ETL to a different job: it writes only the sidecars
below for the `mb_*` parity tables, and none of the ten import files, the 0070
files or the other sidecars above. Without it the ETL writes exactly the sidecars
described above, in their old shapes, so a new sidecar is never silently written
at full dump scale. It cannot be combined with `MB_ETL_IMPORT_ONLY`. An empty or
missing keep file, a malformed MBID, or a list that matches nothing in the dump
refuses publication. Every row ends with the dump timestamp.

Keep mode reads only the 28 tables in `stream_extract.EXTRAS_TABLES`; it never
needs `track` (about 100M rows in the full dump), `medium`, `isrc`,
`artist_credit_name`, `artist_type`, `release_group_primary_type`, the redirect
tables, the release, release group, recording, work and label alias tables, or
`l_recording_url`, `l_recording_recording` and `l_artist_release`. Extract and
run it on the host with:

```sh
lbzip2 -n 1 -dc mbdump.tar.bz2 | python3 stream_extract.py --extras "$DUMP_DIR"
DUMP_TS=<ISO-8601 timestamp> MB_ETL_KEEP_DIR=<keep-dir> \
  MB_ETL_CONSUME_INPUTS=1 MB_ETL_GZIP_OUTPUT=1 ./etl.sh "$DUMP_DIR"
```

`-n 1` unpacks with one worker, so the extract step needs little memory. Without it,
`lbzip2` starts one worker per core at about 25 MB each. The extracted tables are the
same either way, but one worker is slower. In
[experiment 4](../../tests/experiment-4/README.md#decompression-depends-on-the-number-of-cores),
on a made-up 968 MB dump, the step peaked at 23 to 28 MB in 12 to 19 seconds with one
worker, and at 115 MB in 9 seconds with four. The 90% lower peak reported there is for
a whole default import of that dump with `-n 1`. A real full dump and keep mode were
not measured. If memory is not short, raise `-n` or leave it out.

New sidecars (columns before the timestamp; dates are `YYYY-MM-DD` padded to a
full day followed by a precision of `4`, `7` or `10`; a year before 1 AD is no
date, since the mirror's `date` column cannot hold it):

| Sidecar | Columns | Scope |
| --- | --- | --- |
| `area` | MBID, name, ISO 3166-1 code or `\N` | all areas |
| `artist_info` | artist, area, begin area, begin date, precision, end date, precision, ended (`t`/`f`) | keep artists with any of those values |
| `genre` | MBID, name | all genres |
| `link_type` | upstream id, `<entity0>-<entity1>`, name | all link types |
| `release_group_info` | group, first release date, precision, secondary-type bitmask | keep groups with a date or a type |
| `release_info` | release, earliest release-event date, precision, country code or `\N` | releases of keep groups with a dated event |
| `artist_relation` | source artist, target artist, link type id | `l_artist_artist` rows with either end in the keep artists |
| `artist_link` | artist, kind, URL (COPY text) | keep artists, see below |
| `artist_wikidata` | artist, Wikidata Q-id | keep artists |
| `genre_wikidata` | genre, Wikidata Q-id | all genres |

- `first release date` is the earliest padded date across the group's releases in
  `release_country` and `release_unknown_country`; the finer precision wins a tie.
  `release_info` takes its earliest event the same way, preferring an event with
  a country on a tie. Country codes are the dump's own `iso_3166_1` codes, so
  `XW` and `XE` stay. A country area with no code refuses publication.
- The bitmask is `1 << (release_group_secondary_type.id - 1)`. `etl.py`
  `SECONDARY_TYPE_NAMES` pins the twelve id and name pairs of dump 20261205 and
  refuses a dump that differs, so the table, the Rust side and the docs change together.
- `artist_link` keeps one kind, `official_site` (upstream `official homepage`),
  from `ARTIST_LINK_KINDS`; every other artist-URL type and every deprecated type is
  dropped. URLs are deduplicated per artist and capped at 40.
  `artist_wikidata` and `genre_wikidata` read the `wikidata` links; a URL that is
  not an entity page refuses publication.
- `artist_genre` is not written here. The Wikidata step joins these two files.

Shape changes for sidecars the ETL already wrote (extras mode only):

- `artist_recording`: artist, recording, upstream `link_type.id`, `detail`
  (attribute names joined by `, `, sorted, `\N` when none), timestamp. Only
  recordings in `recordings.txt`. `recording_work`: recording, work, link type id;
  only recordings in `recordings.txt`. `artist_work`: artist, work, link type id;
  only works linked to a keep recording. Rows are deduplicated by endpoints and
  type id.
- `work` is limited to those works. `artist_alias` is limited to keep artists
  (the other alias sidecars are not written in keep mode).
  `release_label` is limited to releases of keep groups and `label` to the labels
  those rows use.

`mb-import-validate` accepts the old shapes only.

`import.sh` still loads only its existing ten files; no database table or read
route consumes the sidecars yet. To regenerate an older snapshot with the
sidecars, use a fresh dump directory and keep the original dump timestamp. An
existing snapshot is never modified in place.

Run the fixture checks with `bash containers/mb-import/tests/test_etl.sh` and
`bash containers/mb-import/tests/test_etl_reference_graphs.sh` (from the
repository root — the latter pins four broken-reference refusal diagnostics:
missing artist_type, release credit-name rows, track recording, medium
release);
the Dockerfile's test stage runs them during the normal image build without
shipping fixtures in the runtime image. (Sources: `etl.sh:1-14`;
`etl.py` `validate_timestamp` (`DUMP_TS` validation), `main` (temp SQLite projection; immutable
snapshot + atomic `curated` symlink swap, previous snapshots retained);
`tests/test_etl.sh`; `Dockerfile:7-15,34-36`;
`.github/workflows/ci.yml:502-513`.)

### Import admission

The importer resolves the supplied directory to its physical published target
once (`import.sh:24`). All required-file checks, counts, hashes and chunk
reads use that target; an atomic replacement of `curated` affects only the
next run. Ordinary directories (including paths with spaces) also work.
Keep the selected directory and its files immutable and retained until the
run finishes; this does not protect against in-place edits or deletion.

Before any database mutation (including cursor creation), all ten TSVs must
be regular, readable and nonempty (`import.sh:47-65`). A missing, unreadable
or empty later file therefore leaves entities, cursors, DLQ and replication
state untouched. This is admission, **not whole-import atomicity**: subsequent
row validation, duplicate detection or runtime failures can still leave earlier
chunks committed, with existing resume/DLQ and final-track-prune semantics.

Optional `DUMP_SEQ` must contain only ASCII decimal digits and fit PostgreSQL
`INTEGER`, **0..2147483647** (`import.sh:67-80`). Leading zeros are normalized
before a bounded range check, so arbitrarily long digit strings cannot wrap
Bash arithmetic. Invalid input is refused before writes. Unset or empty leaves
replication state alone; zero, equal and older sequences never seed backwards.
A valid forward sequence seeds only after every table finishes (`import.sh:616-630`).

The ETL's positional mapping follows the official
[MusicBrainz `CreateTables.sql`](https://github.com/metabrainz/musicbrainz-server/blob/master/admin/sql/CreateTables.sql)
field order; use an extract from the matching schema revision. Derivations:

- Artist `type` resolves the nullable `artist.type` through `artist_type.name`;
  `country` resolves `artist.area` to its `iso_3166_1.code` (otherwise NULL).
- Release groups carry the group name, the first `artist_credit_name` artist
  by ascending position (otherwise NULL), and the primary type name.
  Release `artist_mbid` uses the first `artist_credit_name` by ascending position
  for the release's artist credit, plus the group's MBID as
  `release_group_mbid`. `release_type` resolves
  `release_group.type` through `release_group_primary_type.name` (otherwise
  NULL). `year` is the minimum non-NULL raw `date_year` across release events
  in `release_country` and `release_unknown_country` (otherwise NULL).
  (Sources: `etl.py` column-position constants and `FIELD_COUNTS`, `main`
  (artist/release-group/release queries).)
- `caa_url` is emitted as
  `https://coverartarchive.org/release/<release-mbid>/front-250`; it is a
  deterministic Cover Art Archive endpoint, not proof artwork exists.
  (Sources: `etl.py` `main` (release row transform).)
- A recording's release is obtained through `track.medium -> medium.release`.
  If a recording appears more than once, select by lowest release table id,
  then medium position, track position, and track id. `track_no` is the selected
  track's position in its medium; duration comes from nullable
  `recording.length` milliseconds. That single canonical release is only
  the recording row's own pointer: `mbdump-track.tsv` additionally emits
  every track appearance as `(release_mbid, recording_mbid, medium_no,
  track_no, title)` — medium position, then track position within the medium —
  so a release listing keeps shared recordings and true album order
  (`mb_track`, migration 0016). FK orphans in that file land in the DLQ as
  `fk_missing_release` / `fk_missing_recording`; negative positions are
  validator poison (`negative_position`). Parent lookups use the
  validator's normalized IDs while the DLQ keeps the exact original dump
  bytes. (Sources: `etl.py` `main`
  (canonical recording, membership rows); `migrations/0016_mb_track.sql`;
  `import.sh:488-500` (FK specs);
  `crates/mb-import-validate/src/lib.rs` (`Position` check).)
- Legacy URL and music-video slices keep only allowlisted link types, resolved from their
  pinned GIDs (`ALLOWLISTED_LINKS` in `etl.py`: artist `youtube` / `youtube music` / `free streaming` /
  `streaming` / `wikidata` / `image`, recording `free streaming`, recording-recording
  `music video`); a dump missing any pinned GID fails closed, as does a
  link input that projects zero allowlisted links. `mbdump-url.tsv` holds
  only URLs targeted by kept links — the upstream `url` table is far larger
  than the slice. `recording_url` rows carry `is_video` (`true` only when
  the link carries the pinned `video` attribute; ANY video flag wins for a
  repeated triple, so the curated `(recording, url, link)` key can never
  duplicate). `recording_music_video` rows are undirected pairs in
  canonical `(lowercased GID)` order, so one link is one row whichever side
  the dump lists first. ISRCs are deduplicated and uppercased to the mirror
  CHECK's canonical 12-character form. (Sources: `etl.py` pinned `*_GID`
  constants, `main` (allowlist resolution, kept-link set, empty-slice
  refusal; url, artist/recording-url, music-video and ISRC
  projections); `migrations/0030_mb_mirror_w6b.sql`.)
- Orphan references fail the ETL before any curated file is written:
  artist type/area/country, artist-credit artists, group primary types,
  release groups/credits/years, track mediums/recordings, medium releases,
  link attribute types, and every relationship endpoint (artist/recording
  URLs, music-video sides, ISRC recordings). (Sources: `etl.py` `main`
  (`bad_*` reference checks); `tests/test_etl_reference_graphs.sh`.)
- Every row gets the single supplied `DUMP_TS`; no row-specific time is created.
  Missing inputs, wrong field counts, and non-empty input that projects
  to zero rows (or a row-count mismatch on the exact projections) fail closed.
  (Sources: `etl.py` `load`/`load_filtered`/`rows` (loads), `validate_timestamp`
  and `insert_select` (`DUMP_TS`, fail-closed projections).)
- Snapshots curated before `mb_track` have no `mbdump-track.tsv`, and
  snapshots curated before the W6b slice lack the six newer files: re-run
  the ETL for such a dump instead of pointing the new `import.sh` at it
  (the import refuses the incomplete curated set before any database write).
  (Sources: `import.sh:47-65` (all ten files preflighted).)

## Operator queries

```sql
-- What still needs loading (per table).
SELECT table_name, dump_id, lines_done FROM mb_import_cursor ORDER BY 1, 2;
-- Poison rows, newest first; raw_line keeps the exact dump bytes.
SELECT table_name, dump_id, line_no, reason, raw_line FROM mb_import_dlq
  ORDER BY created_at DESC LIMIT 20;
```

Reasons are machine-readable: the validator files shape problems as
`column_count`, `empty_line`, `bad_uuid`, `bad_int`, `bad_timestamp`,
`bad_escape` (anything `COPY (FORMAT text)` would load mangled, e.g. `\\o`,
`\\u`, a bare `\\x`), `null_in_not_null`, `bad_country`,
`negative_duration`, `negative_position`, `bad_isrc` (non-canonical ISRC),
`bad_bool` (anything but literal `true`/`false`), `invalid_encoding`; the
loader files FK orphans — a row whose parent was poisoned or never loaded
(release checks artist and group, track and the relationship/ISRC tables
check every parent) — as `fk_missing_artist` / `fk_missing_release_group` /
`fk_missing_release` / `fk_missing_recording` / `fk_missing_url` instead of
aborting the chunk. (Sources: `crates/mb-import-validate/src/lib.rs:60-76`
(reason codes), `:229-239` (`bad_escape` rule);
`crates/mb-import-validate/src/main.rs:116` (`invalid_encoding` on
non-UTF-8 bytes); `import.sh:487-562`
(FK orphan split); `migrations/0014_mb_import_resume_dlq.sql`;
`migrations/0001_mb_mirror.sql:57-65`.)

### Initial mirror readiness

After the initial load described in the [ADR 0007 amendment](../../docs/adr/0007-mb-mirror.md#2026-11-07-amendment-retirement-and-conditional-bounded-replacement),
run this evidence check from the trusted checkout with Python 3.10+ and `psql`.
Set libpq connection settings for the intended mirror and a least-privilege
observer with `SELECT` on the ten mirror tables, `mb_import_cursor` and
`mb_import_dlq`. Use verified TLS (`PGSSLMODE=verify-full` and the operator's
trusted root configuration) and supply credentials through the secret store.

```sh
python3 -I containers/mb-import/check-readiness.py /path/to/import-evidence.json
```

Build the JSON from the approved curated snapshot and import handoff before
querying the freshly loaded mirror. Counts cover the whole table. The JSON
has two keys:

- `tables` maps each of `artist`, `release_group`, `release`, `recording`,
  `track`, `url`, `artist_url`, `recording_url`, `recording_music_video` and
  `recording_isrc` to an object with `sha256` (lowercase hex of the exact
  curated TSV bytes), `lines` (total input lines) and `rows` (expected loaded
  rows from the import evidence). The difference must equal the number of
  dead-letter rows for that table and hash. Keep any dead-letter disposition
  in the import handoff.
- `probes` is an array of one to five representative releases; include a
  multi-medium release. Each object has `query` (a trimmed search term
  without control characters),
  `release_mbid` and `artist_mbid` (lowercase UUID strings), and `tracks`
  (ordered `[medium_no, track_no, recording_mbid]` triples, up to the Worker
  limit of 1,000). Choose the expected hits and track lists from the approved
  source evidence. Search lowercases the term and collapses whitespace, then
  checks for the release and its joined artist in the first 25 results. The
  recording list must match in order, including shared recordings and their
  distinct positions.

The check reads one repeatable, read-only PostgreSQL snapshot. Exact counts
scan the tables and each statement has a five-minute timeout. Output lists
counts and probe outcomes. Exit `0` means the initial load matches the
supplied evidence, `1` means a mismatch, and `2` means invalid input or an
execution error. Attach the output and input to the import handoff, where
target identity, validator provenance and activation are evaluated.

## Build and test

The image build context is the repository root (the validator stage needs the
workspace — it copies the full workspace and builds the single validator
package). Image build and smoke test run on GitHub Actions in the `mb-import`
job of [`.github/workflows/ci.yml`](../../.github/workflows/ci.yml): clean-checkout
image build, default-CMD smoke test, migrations and the integration suite in
the shipped image.

Small Rust work goes through the bounded pool
(`python3 scripts/cargo_cache.py run -- test ...`), and heavy focused work goes
through the guarded `boat` PATH wrapper with `--no-env` and a source-only
export, with cleanup verified.

(Sources: `Dockerfile:17-20` (validator stage), `:22-40` (runtime stage);
`.github/workflows/ci.yml` job `mb-import`.)

The runtime stage runs the jobs as the non-root `postgres` user (`Dockerfile:38-40`).

The `mb-import-etl` Actions job runs the mock-only admission suite
(`tests/test_input_admission.sh`) using Bash, Python 3 and standard shell
tools, not Cargo, psql, credentials or a database. Its 44 cases capture
SQL attempts and payloads with command doubles: deterministic publication
switches (A during the first run, B on the next), all-file admission,
sequence boundaries, ordinary directories, directory-shaped TSV refusal,
rerun/resume and poison/FK routing. The suite runs unprivileged so
unreadable-file controls execute rather than skip. It does not execute
PostgreSQL; the `mb-import` integration suite remains the DB-semantics
control. Both suites run in Actions, not as a local checklist.

`test-import.sh` runs the integration suite (chunked import, kill-resume,
same-dump rerun, newer-dump upsert, DLQ, FK orphans, all-poison and
dupe/cursor-ahead refusals, track repoint/prune, interrupted multi-chunk
resume — suites 1-12 cover all ten tables, including the relationship/ISRC
generators and the newer/older-changed-dump and split-fixture suites) against
a scratch database: (Sources: `test-import.sh:2-6` (contract/refusal
guard), `:106-609` (suites 1-12);
`.github/workflows/ci.yml:966-1014`.)

The shipped CI image carries `mb-validate`.
The Docker build and import test suite run in the GitHub Actions
[`mb-import` job](../../.github/workflows/ci.yml). The validator's unit tests run in the workflow's
`rust-test` workspace job.

The suite truncates 16 mirror tables and `mb_import_dlq`, so `ALLOW_TEST_TRUNCATE=1` is
mandatory and the target must be the loopback `nntune_mb_import_scratch`
database — never staging or production. (Sources: `test-import.sh:2-6`
(refusal guard), `:22-28` (scratch target), `:61-66` (truncate + state reset).) Heavy work uses guarded Boat, never a raw-host fallback. This does not
authorize database access or bypass scratch-target guards.

## Secrets

`DATABASE_URL` comes from the secret store — never committed, never
logged by the scripts under normal (non-xtrace) operation. The import job
(`import.sh`) reads it from env only: `pg-env.sh` translates it into `PG*`
variables and unsets it, so `psql` is invoked with no connection string in
its argv (argv hygiene is pinned by `tests/test_argv_hygiene.sh`, which
also pins that the retired `replicate.sh` spawns no child at all). Do not
run the scripts under `bash -x` / `SHELLOPTS=xtrace`: tracing expands the
`: "${DATABASE_URL:?...}"` presence check and `pg-env.sh`'s `eval`,
printing the secret to stderr. (Sources: `import.sh:2,24-25,82-85`;
`replicate.sh:1-7` (retired, reads nothing); `pg-env.sh:1-6,258-266`;
`tests/test_argv_hygiene.sh`.)

## Rollback

Stop the job and keep the replacement offline under the
[publication hold](#writer-recovery-and-cutover). Stopping cannot undo
committed chunks. Even with an unchanged `mb_import_state.last_packet`,
a partial import can mix old and new positions. The final track chunk
prunes removed positions in the transaction that advances its cursor.
Once the last `mb_track` chunk commits, an older dump cannot restore it (the
forward-only guard skips its updates and the prune deletes any
older-timestamp rows it inserts), so recovery is a corrected dump stamped
with a newer `DUMP_TS`, or a database restore. A position whose
replacement row landed in the DLQ (poison or FK orphan) also loses its
old row, leaving a visible gap rather than a stale recording.
`mb_artist_url`, `mb_recording_url`, `mb_recording_music_video`,
`mb_recording_isrc` and `mb_recording_artist` prune in the same final
transaction, but only rows older than the dump's own timestamp, and only for
artists or recordings the dump file lists on a row that did not land in the
DLQ. Any other stored link or credit stays.
For each file, loadable rows must share one UTC timestamp in the ETL's
`YYYY-MM-DDTHH:MM:SS[.ffffff]Z` format after COPY decoding. A malformed
row goes to the DLQ and does not set the timestamp.
Each chunk locks its table in `SHARE ROW EXCLUSIVE` mode before checking for
newer rows. If replay or refresh commits a newer row while the import waits,
the chunk stops without advancing its cursor. Use a newer dump to resume.
See `import.sh:90-125,157-166`. No data-destroying
migrations in this path; 0014/0016 swap constraints in place (cursor PK, DLQ
unique, `table_name` checks), and 0030 adds its six tables the same way
(extending the cursor/DLQ `table_name` checks in
place). (Sources: `import.sh:230-235`
(prune, DLQ gap), `:585-605` (single transaction, forward-only
guard, final-chunk prune); `test-import.sh:552-555` (older dump leaves rows alone);
`migrations/0016_mb_track.sql:38-43` (check swaps);
`migrations/0014_mb_import_resume_dlq.sql:28-29,46-49` (PK/unique swaps);
`migrations/0030_mb_mirror_w6b.sql:103-114` (`table_name` check extension).)

## Mirror slimming (0065)

`migrations/0065_mb_mirror_slim.sql` drops storage that no query uses:
the `mb_artist.sort_name` trigram index, and the
`mb_recording.release_mbid` foreign key together with the index that
served it. The column and every writer stay unchanged. The importer
still files recordings whose release is missing as `fk_missing_release`
(`import.sh` FK orphan split), and refresh and replay rewrite a
recording whenever its canonical release changes. Serving, ingest
matching, catalogue and art reads use primary keys, `mb_track`, the
release title trigram and the release artist and group indexes, all of
which remain.

**Apply path: the protected [`mb-mirror-release.yml`](../../.github/workflows/mb-mirror-release.yml)
mirror modes** ([mirror releases](../../docs/ops.md#musicbrainz-mirror-releases)).
Never run `apply_migration.py` against the mirror by hand. The forced
command checks the manifest's `mirror` entries at the dispatched `main`
SHA, holds the replay and refresh jobs' host locks for its whole run,
and compares the live `public.mb_*` schema digest with the reviewed pins
in `MIRROR_SCHEMA` (exact files applied in order to empty PostgreSQL 18).

- `mirror-plan` is read only. It prints a single-use plan digest, the
  receipts to `record`, the migrations to `apply` and the sizes. It
  refuses near the 50 GiB cap or without the `0001` import singleton,
  except on a new database, where it plans every entry and the checkpoint
  `seed` ([re-import](#track-titles-0105)).
- `mirror-record` writes only missing receipts (`--record-only`), and
  only when the live schema equals the pin of the last one. The Rank 157
  mirror has no `public.schema_migrations`, so it records `0001`–`0064`.
- `mirror-apply` applies pending entries in order, reading back each
  receipt and schema pin, then makes any planned seed.

On an imported mirror without the `0064` checkpoint table every mirror step
refuses (`mirror_checkpoint_absent`): only `apply` creates that table, seeded
at 190836, and only for a mirror nothing moved past the seed. Before either
writes, `plan` and `apply` read every catalogue row and refuse
(`checkpoint_table_dropped`) when a receipt reaches `0064` or a row is stamped
after the seed's publication, which only replay and the export refresh do.
Restore a matching pair or re-import into a new database instead. A mirror
moved only by deletions shows neither; its replay stops at the first packet
that needs a deleted row.

Each write needs the latest plan's digest and a merged
[`mirror-approvals.json`](mirror-approvals.json) entry: exactly `mode`,
`plan`, the plan's `ref`, `verdict: "approve"`, the release reviewer's
`model` and a `reference` to the review in the task thread. A plan binds
a nonce, the mirror login, the command and runner bytes, receipts,
schema and checkpoint; the first write dispatch consumes it. After any
refusal or a restored backup, plan again and continue from its report.

Run these steps only after the Rank 168 production release has finished.
Production reuses this mirror through a read-only Hyperdrive; coordinate
with the next [production deploy](../../docs/ops.md#production-deploys)
with an announced catalogue read window.

0. After any change to it, install `staging_replay_deploy.py` from `main`
   as root-owned 0755 `/usr/local/libexec/nntunev2-mb-staging` under the
   dispatch lock, as [mirror releases](../../docs/ops.md#musicbrainz-mirror-releases)
   step 1 shows; every mode but `rollback` refuses unless it matches the
   dispatched SHA's blob.
1. Record which applier is enabled (normally `nntunev2-mb-replay.timer`;
   the export refresh timer must stay inactive while replay owns the
   checkpoint). Disable and stop it and wait until its service is inactive.
2. Take a fresh PlanetScale backup of the mirror branch, record its ID
   and wait until the provider reports it complete. In the same quiet period, copy the replay state directory's
   `source.sqlite` and checkpoint so both can be restored together.
3. As the observer, run `mirror-size.sql` and keep the output as the
   before measurement. Also record exact `count(*)` for the ten catalogue
   tables; with writers stopped they must not change during the window.
   Check provider free disk: it must exceed the largest table's total
   size plus its indexes and WAL for the rewrite.
4. Dispatch `mirror-plan`. If it lists receipts to record, get the
   release approval for that digest, merge it, and dispatch
   `mirror-record`; then plan again. Stop on any refusal.
5. Get the release approval for the new plan, merge it, and dispatch
   `mirror-apply` only inside the announced read window: while its exclusive
   lock request waits (the runner allows up to 10 s), later catalogue reads
   queue behind it, past the Worker's 1500 ms database deadline. If it
   refuses or the client loses its connection, plan again: a commit can
   land after the client gave up, and the plan shows whether `0065` and
   its receipt are in place.
6. Reclaim space table by table, smallest first, as the table owner:
   `SET lock_timeout = '500ms'; VACUUM (FULL, ANALYZE) public.mb_<table>;`
   (retry a refused table when reads are quiet). Each run needs free
   disk at least the table's total size from step 3 and blocks reads of
   that table while it runs, so do this only while the mirror read
   binding is unset or in an announced read window.
7. Run `mirror-size.sql` again. Compare the ten exact counts with step 3
   (they must match; `check-readiness.py` compares against the original
   import evidence, so it can reject a mirror replay has since moved).
   Run its release search and ordered recording probes. Post both
   measurements.
8. Ask for allocated disk to be reduced to about 1.3 times the measured
   database size. Re-enable only the applier recorded in step 1 and
   confirm its next packet applies.

**Rollback.** Migrations are forward-only, so a rollback is a new,
reviewed mirror migration applied the same way with the step 1 applier
stopped. It runs inside the tracked runner's transaction, so it uses
plain `CREATE INDEX`, which blocks writes but not reads:

```sql
CREATE INDEX IF NOT EXISTS mb_recording_release_idx
    ON public.mb_recording (release_mbid);
CREATE INDEX IF NOT EXISTS mb_artist_sort_name_trgm_idx
    ON public.mb_artist USING gin (sort_name public.gin_trgm_ops);
UPDATE public.mb_recording r SET release_mbid = NULL
    WHERE release_mbid IS NOT NULL
      AND NOT EXISTS (SELECT 1 FROM public.mb_release p WHERE p.mbid = r.release_mbid);
ALTER TABLE public.mb_recording ADD CONSTRAINT mb_recording_release_mbid_fkey
    FOREIGN KEY (release_mbid) REFERENCES public.mb_release (mbid)
    ON DELETE SET NULL NOT VALID;
ALTER TABLE public.mb_recording VALIDATE CONSTRAINT mb_recording_release_mbid_fkey;
```

If the catalogue itself must be restored, restore the step 2 backup and
the matching step 2 replay state together. The backup predates `0065`
and its receipt, and the runner refuses any later mirror migration until
that receipt exists. Keep the applier paused, re-apply exactly `0065`
through the protected path first (any corrective migration only after
it), then verify the `0065` receipt, its three schema effects and that
the readers and the applier target the restored mirror, and judge the pair as
[replay](#live-data-feed-replay) describes, before re-enabling the applier.
The replay outbox can recover only one packet, so restoring the
database alone, or pairing it with a later replay state, makes replay
stop on a diverged checkpoint. Without a matching pair, re-import into a new
database ([track titles](#track-titles-0105)).

## Recording credits and redirects (0070)

0070 adds CC0 `mb_recording_artist` (credit by position, cascading from
`mb_recording`), `mb_recording_redirect` and `mb_artist_redirect` (merged-away
MBID to current), and an index on `mb_recording_isrc.isrc`. With
`MB_IMPORT_CREDITS=1`, `import.sh` loads them; each credit chunk, under one
lock, refuses credits older than any stored, and the last prunes older rows of
recordings the dump lists. Redirects are never pruned, and live replay never admits
them. Activation waits for their replay and the cursor-pin transition (a failed
flagged import still changes `CURSOR_SHA`). Rollback is a forward migration.

## URL link indexes (0071)

0071 indexes `mb_artist_url.url_mbid` and `mb_recording_url.url_mbid`. Both
reference `mb_url` with `ON DELETE CASCADE`, so without them every deleted url
scans both link tables, and a replay packet deleting tens of urls exceeds the
300 s statement timeout. Apply it through the protected mirror modes like
`0065`, with the replay applier stopped; each `CREATE INDEX` blocks writes, not
reads, and took under 10 s on a restored copy. Rollback is a forward migration
dropping both indexes.

## Search views (0077)

0077 creates `mb_search_artist`, `mb_search_album` and `mb_search_track`: the
artists, release groups and recordings the search ranks, each with its release
count as popularity (see the migration for the cut-offs), plus the
`mb_refresh_search()` function. On the Rank 157 mirror they hold 371k, 701k and
1.36M rows (about 770 MB with indexes). The views are created `WITH NO DATA`
because the tracked runner's 90 s statement limit is shorter than the build.
The first `mb_refresh_search()` populates them (the three SELECTs took 80 s,
47 s and 117 s read-only, plus index builds); later calls refresh `CONCURRENTLY`. Do not deploy an API
that reads them before that first refresh.

The replay and refresh jobs call `mb_refresh_search()` through
`refresh.refresh_search_views`, at most once a day (stamp file
`search-views.refreshed` in each job's own work directory), so the first
scheduled run after the migration also populates the views. Order: apply 0077
and its grants, then reinstall the host job code; job code that calls the
function before then fails every run at the refresh step after publishing. The function is `SECURITY
DEFINER` because the replay role must not own `mb_*` objects (`runtime_role`
refuses it). Its `search_path` is `pg_catalog, pg_temp` so a caller's temporary
objects cannot shadow what it reads. In the same session that applies 0077, as
the migrator, grant `EXECUTE ON FUNCTION public.mb_refresh_search()` to every
role the replay and refresh jobs connect as (otherwise their next run fails at
the refresh step with `42501`), and
`GRANT SELECT ON public.mb_search_artist, public.mb_search_album, public.mb_search_track TO <reader role>;`
because no mirror default privileges cover new relations. Apply it through the
protected mirror modes like `0065`; creating empty views blocks nothing.
Rollback is a forward migration dropping the function and the views.

## Suggest indexes (0078, 0079)

0078 adds a covering prefix index to each search view, so search typeahead
reads only the index, and has autovacuum visit the views after 1% change
(an unvacuumed page sends the scan back to the heap). Apply it through the
protected mirror modes like `0065`; `CREATE INDEX` blocks a view refresh but
not reads. It needs no grant, job change or refresh: the indexes are built from
the populated views. The columns share one btree entry (about 2.7 kB at most,
1.4 kB used by the longest title today), so a refresh failing with `index row
size ... exceeds` means recreating that view's 0077 prefix index and dropping
the covering one.

0079 drops the three 0077 prefix indexes, which share a key with the covering
ones: while both existed, the track typeahead picked the narrow index and read
the heap. `/v1/search` uses the covering indexes too. Apply it the same way;
`DROP INDEX` briefly blocks reads of each view, and the runner's lock timeout
fails the apply if a refresh holds one, so rerun it then. Rollback is a forward
migration recreating the three 0077 indexes.

## Artist page index (0080)

0080 adds one covering index on `mb_release (artist_mbid)`, so the artist
page's two release reads (album list and candidate tracks) are index-only
scans instead of reading an artist's releases from scattered heap blocks. It
also has autovacuum visit `mb_release` after 1% change, which keeps those scans
off the heap. Apply it through the protected mirror modes like `0065`; the plain
`CREATE INDEX` takes a lock that blocks replay writes, not reads, and the
replay timer is already stopped for the apply. About 460 MB. The narrow
`mb_release_artist_idx` stays, which avoids regressions elsewhere; dropping it saves 90 MB later. If the artist page plan still reads the table after the apply, `VACUUM` `mb_release` outside the runner.
Rollback is a forward migration dropping the index.

## Track search over every popular release (0081)

0081 creates `mb_search_track_next`, the replacement for `mb_search_track`
that also holds recordings whose canonical release is outside a popular
release group: 1.51M rows against 1.36M, and its SELECT took 4 min 18 s
read-only on the Rank 157 mirror (0077's track view took 117 s). A failed
build rolls back the whole `mb_refresh_search()` call. It copies the old view's `SELECT`
grants and adds itself to `mb_refresh_search()`, so no grant step follows the
apply. Apply it through the protected mirror modes like `0065`; creating an
empty view blocks nothing. The next job refresh populates it; to do that
sooner, age the replay job's `search-views.refreshed` stamp past a day. Only
once it is populated, apply the swap migration that renames it to
`mb_search_track` and drops `_next` from `mb_refresh_search()` in the same file. Rollback is a forward migration dropping the view and
restoring the 0077 function.

0083 is that swap: it drops `mb_search_track`, renames `mb_search_track_next`
and its indexes to the old names, and puts `mb_refresh_search()` back to three
views. It refuses while the old view is populated and the new one is not.
Before planning it, check that `_next` is populated with about the expected row
count, that autovacuum has visited it since (`last_autovacuum`; a plain refresh
counts its rows as inserts, so the 1% insert threshold triggers one), and that
both views have the same `relacl`, because 0081 copied the grants only once.
The renamed view keeps its grants and the schema digest returns to 0080's.
`DROP` briefly blocks search reads. Rollback is a forward migration recreating
the 0077 view, which then needs a refresh before readers use it.

## Credited artists (0086)

0086 adds `mb_recording_credit`: every credited artist of a recording with the
name and join phrase MusicBrainz shows ("Artist" + " feat. " + "Guest"), by
position, cascading from `mb_recording`. `mb_recording_artist` (0070) has the
artist MBID only and is empty. Only the recordings in `mb_search_track` get
rows (about 1.5M recordings, 2M rows at roughly 150 bytes each, so a few
hundred MB with its primary key), loaded by `recording_credit_load.py` and
not by import or replay. It copies `mb_search_track`'s `SELECT` grants.
Apply it through the protected mirror modes like `0065`. A recording with no
row, such as one added after the last load, falls back to its single release
artist in the API.

```
psql -Atc 'SELECT mbid FROM mb_search_track ORDER BY mbid' > keep.txt
python3 recording_credit_load.py extract mbdump.tar.bz2 keep.txt credits.tsv --scratch "$SCRATCH"
python3 recording_credit_load.py load credits.tsv
```

`extract` streams the CC0 core archive (or an extracted directory, or `-` for a
tar on stdin; `lbzip2 -dc` is faster than Python's bzip2), joins the three
tables it needs in SQLite under `--scratch` (a few GB) and writes the TSV.
`load` upserts it through `psql` in 5000-row chunks of whole recordings, one
transaction each, pausing between chunks. It skips recordings absent from
`mb_recording` and deletes the stale positions of recordings it writes, so
rerunning is safe. Credentials come from the `PG*` environment. For a URL
file: `( export DATABASE_URL="$(cat url-file)"; . ./pg-env.sh; configure_pg_env_from_database_url; unset DATABASE_URL; python3 recording_credit_load.py load credits.tsv )`.
Run `load` as the table owner (the migrator role, not the replay role) with `nntunev2-mb-replay.timer` stopped, so replay deletes cannot contend with its row locks.
To refresh, rerun both steps with a newer dump. Rollback is to stop running the
loader and ship a forward migration dropping the table.

The dormant compact layout reads this table and the next through the views
`mb_pruned.mb_recording_credit` and `mb_pruned.mb_recording_display_title`. Each
shows the row table under an overlay that `load` writes, so a recording that only
the compact layout holds gets its rows too. While that layout is live, `load`
writes the row tables too until replay applies the first packet there, so an undo
before that loses nothing. From then on it leaves them alone. After an undo they
take the overlay when replay brings them to its checkpoint, so keep `mb_pruned`
until then. An undo does not wait for a running `load`. Replay does, so what the
load was writing reaches the row tables too. Compact API reads use the overlays.
`compact-retire` refuses with `compact_retire_requires_dependent_migrations`
while the row layout remains. Keep it for undo until the search views, remaining
row readers and foreign keys have been migrated.
`mb_search_track` stops changing at the switch, so while the compact layout is
live add what was replayed since to the keep list:

```
psql -Atc 'SELECT mbid FROM mb_search_track UNION SELECT mbid FROM mb_pruned.delta_recording WHERE NOT deleted ORDER BY mbid' > keep.txt
```

These writes lock the checkpoint rows, and the views and the hand-back run as the
login that built them, so `compact-build` refuses with `compact_recording_rights_missing`,
before it changes anything, unless `migrator` has `TRIGGER` and `UPDATE` on
`mb_cc0_refresh_state` and `SELECT`, `INSERT`, `UPDATE` and `DELETE` on both tables.

## Display titles (0088)

0088 adds `mb_recording_display_title`: the alias that replaces a recording
whose MusicBrainz title is symbol-only (no letter or number in it, such as the
red circle emoji titling Pearl Jam's "Red Bar"). Only those recordings that
have a live alias with a letter or number get a row (about 140 rows), so the table
is tiny. The alias is the primary one, else the lowest-id one that is not a
search hint. Rows are
loaded by `recording_display_title_load.py`, not by import or replay, and the
table copies `mb_search_track`'s `SELECT` grants. Apply it through the
protected mirror modes like `0065`. A recording with no row keeps its own
title in the API.

```
python3 recording_display_title_load.py extract mbdump.tar.bz2 titles.tsv --scratch "$SCRATCH"
python3 recording_display_title_load.py load titles.tsv
```

`extract` streams the CC0 core archive (or an extracted directory, or `-` for a
tar on stdin; `lbzip2 -dc` is faster than Python's bzip2) and reads only the
`recording` and `recording_alias` tables, keeping candidate aliases in SQLite
under `--scratch`. `load` upserts the TSV through `psql` in 5000-row chunks,
one transaction each, skipping recordings absent from `mb_recording`, so
rerunning is safe. `--prune` also deletes rows whose recording is not in the
TSV; it refuses an empty TSV. Credentials come from the `PG*` environment, as
for 0086. To refresh, rerun both steps with a newer dump and `load --prune`, so a
recording MusicBrainz has since retitled does not keep its old alias. Rollback
is to stop running the loader and ship a forward migration dropping the table.
The compact layout shows it as in [0086](#credited-artists-0086).

## Release barcodes (0091)

0091 adds `mb_release_barcode`: the barcode of each release, as a 14-digit
GTIN (a UPC-A, EAN-13 or EAN-8 of one product pads to the same value), so the
fulfilment matcher can tell which MusicBrainz release a source album is. Only
releases with a barcode get a row. Rows cascade from `mb_release`, and the table
copies `mb_search_track`'s `SELECT` grants. The mirror's import and replay carry
no barcodes; `release_barcode_load.py` fills the table from the CC0 core dump
and nothing else writes it.

```
python3 release_barcode_load.py extract mbdump.tar.bz2 barcodes.tsv
python3 release_barcode_load.py load barcodes.tsv
```

`extract` streams the `release` table out of the archive (or an extracted
directory, or `-` for a tar on stdin) and writes `release_mbid, barcode`. `load`
upserts it through `psql` in 500-row chunks, one transaction each, skipping
releases the mirror lacks, so rerunning is safe. Credentials come from
the `PG*` environment, as for the other loaders. Run it with write access to the
barcode table. A barcode MusicBrainz later removes from a surviving release
requires the reload from empty described below. For routine refreshes, rerun
both steps with a newer dump. Rollback is to stop running the loader and ship a
forward migration dropping the table.

The dormant compact layout shows the same barcodes in `mb_pruned.mb_release_barcode`.
It keeps no copy, because one would not fit the size cap. The row table stays the
base, and `mb_pruned.delta_release_barcode` holds only what that table cannot: the
barcodes of releases that replay added while the layout was live, and a mark for
each release it removed. `load` always writes the rows, and the overlay as well where
there is one, so the overlay grows with replay and not with the size of a load. A
packed release cannot be the target of a foreign key, so triggers refuse a barcode
without its release and remove it with its release. Releases that replay adds or
brings back have no barcode until the next `load`. After an undo, the rows take back
the barcodes they lack when replay brings them to the compact layout's checkpoint,
so keep `mb_pruned` and the builder login's barcode privileges until row replay
reaches that checkpoint. The hand-back trigger runs as the builder and needs
`SELECT` and `INSERT` on `public.mb_release_barcode`. A `load` run before the
rows catch up misses newer releases, so run it again afterwards.

Before cutover or after undo, a login without packed write access can reload the
public table alone. While compact is live, a failure to write the overlay rolls
back the whole chunk. A loader that can write both layouts needs `UPDATE` on the
checkpoints it locks.

To clear a barcode that disappeared from a surviving release, extract a fresh
TSV from the newer dump. After an undo, wait for row replay to finish catching up
before clearing anything. Pause replay and other barcode loads. In one transaction,
run `DELETE FROM public.mb_release_barcode;` and, if the compact overlay exists,
`DELETE FROM mb_pruned.delta_release_barcode WHERE barcode IS NOT NULL;`.
Keep the overlay's NULL entries, which mask removed releases. Commit, then run
`python3 release_barcode_load.py load barcodes.tsv` with write access to both
layouts if the overlay exists. Verify the removed barcode is absent in each
available layout before resuming replay and routine loads.

The login that builds the compact layout owns that view and hands the barcodes
back. Beside the rights in [0086](#credited-artists-0086), it needs `SELECT`,
`INSERT` and `UPDATE` on `mb_release_barcode`. The build takes a
`SHARE` lock on that table. Without them `compact-build` refuses
with `compact_barcode_rights_missing`, before it changes anything.
The row barcodes must outlive the other row tables, so `compact-retire` does not
drop them. Their foreign key to `mb_release` refuses it until that key is dropped.
The `compact_bytes` reported by `compact-status` includes the retained
`public.mb_release_barcode` table and its indexes in the activation and retirement
storage cap.

## Release disambiguations (0114)

0114 adds the nullable `mb_release.disambiguation`: what MusicBrainz calls a
release to tell it from the album's other editions, such as "clean". The album
page and the request search show it beside the title, so a listener can tell
two editions with the same title, year and songs apart. The mirror's import and
replay upsert only the columns they list, so they keep it; a release they add
has none until the next load. `release_disambiguation_load.py` fills it from the
CC0 core dump's `release.comment`, and nothing else writes it.

```
python3 release_disambiguation_load.py extract mbdump.tar.bz2 disambiguations.tsv
python3 release_disambiguation_load.py load disambiguations.tsv
```

`extract` reads the dump as the barcode loader does and keeps every release with
a disambiguation, still COPY-escaped. `load` applies the whole file in one
transaction: it sets those values and clears any the file no longer has, so a
rerun with a newer dump also removes stale names. It refuses an empty file.
Album pages are cached under the mirror checkpoint, so a loaded name shows there
after the next replay moves it, or within the hour a cached page lives.
Credentials come from the `PG*` environment; run it as the table owner.
Readers use `to_jsonb(r) ->> 'disambiguation'`, so they work before 0114 and
after a rollback. Rollback is `UPDATE public.mb_release SET disambiguation =
NULL`, or a forward migration dropping the column.

## Release group title prefix (0115)

0115 adds `mb_release_group_title_prefix_idx` on the first 200 characters of
each release group's title, lowercased. `mb_search_album` (0077) keeps only
groups with two or more releases, so an album of one release had no search
result. Album search and typeahead now also read the first 300 groups whose
title starts with the text from this index, check each one's releases, and
leave the groups the view holds to the view. Apply it through the protected
mirror modes like `0080`; the plain `CREATE INDEX` blocks replay writes, not
reads. It needs no grant, job change or refresh. Rollback: deploy the API from
before this change first, then a forward migration drops the index. An API
that expects the index without it scans every release group on each search.

## Artist and title indexes (0116)

0116 adds `mb_artist_name_prefix_idx` on the first 200 characters of each
artist's name, lowercased, with the artist's id, and
`mb_release_group_artist_title_idx` on each release group's artist and the
first 200 characters of its title, lowercased. Album search reads them to find
an album of one release by an artist the search names with its title: the
first 20 artists with that name, or a name starting with the text's last
words, then each one's first 20 groups whose title starts with the rest. Apply
it through the protected mirror modes like `0080`; each plain `CREATE INDEX`
blocks replay writes, not reads. It needs no grant, job change or refresh.
Rollback: deploy the API from before this change first, then a forward
migration drops the indexes. An API that expects them without them scans
mb_artist and mb_release_group on each search of several words.

## Album pair view (0117)

0117 creates `mb_search_album_pair`: each album of one release whose exact
title more than 20 release groups share and whose artist's exact name more than
20 artists share, keyed by both, lowercased to 200 characters. Those are the
albums 0116's two bounded reads can both miss, so album search reads this view
for them with one index range. Unlike 0077's views it is created `WITH DATA`,
because search reads it from the first deploy; on a synthetic mirror of 3.6M
release groups and 2M artists it held 287k rows (32 MB) and built in 4 to 8 s,
well inside the tracked runner's 90 s limit. It copies `mb_search_album`'s
`SELECT` grants and adds itself, last, to `mb_refresh_search()`, so the daily
refresh keeps it current and no grant or job change follows. Apply it through
the protected mirror modes like `0081`. Rollback: deploy the API from before
this change first, then a forward migration drops the view and restores
0083's `mb_refresh_search()`.

## Dormant CC0 export refresh

Rank 164 uses the full-export diff fallback. The Rank 157 import consumes raw
inputs in scratch and keeps ten curated projections. Upstream numeric source
keys and join inputs are absent from those projections. The hourly Live Data
Feed remains excluded under [ADR 0007](../../docs/adr/0007-mb-mirror.md) and
[ADR 0012](../../docs/adr/0012-compliant-youtube-video-and-brainz-data.md#5-metabrainz-licence-correction--free-cc0-only-owner-decision-2026-11-03).

Place each verified CC0 core export under its upstream sequence in the
refresh spool. Include `dump-meta.json`, the ten plain TSVs from the Rank 157
`MB_ETL_IMPORT_ONLY=1` path, and `curated.sha256` with exactly their ten
SHA-256 sums. Verify source identity and archive integrity before ETL.
Publish each directory by atomic rename and keep it immutable.
Retain the current snapshot as the baseline for the next diff.

The refresh uses one external sort per source and table. Size host scratch
for both sorted copies of the largest table, sort spill and the aggregate
delta. It copies only the deltas into temporary PostgreSQL tables, checks
prior values on affected keys, then upserts and deletes in dependency order.
The state update and catalogue changes commit together. A replay of the
current snapshot leaves the catalogue and checkpoint untouched. Schema
changes halt the catch-up. Core export sequences can advance by more than
one because each export contains the complete source snapshot.

The committed timer preset disables the hourly :15 spool check. Phase 2
starts after Rank 157 merges and its import is verified, under the existing
mirror release and access procedure. Apply the mirror migration, verify
the exact Rank 157 curated baseline against its signed-off hashes, and
seed the singleton checkpoint with the sequence, schema sequence, UTC
publication time and digest computed by `Snapshot.read`. Confirm the
mirror refresh role has `TEMP`, catalogue DML and checkpoint SELECT/UPDATE
on that mirror. The refresh role is the sole catalogue writer after
handoff. Provide the direct mirror libpq settings in the service
environment via Operator custody, including `PGHOST`, `PGDATABASE` and
`PGSSLMODE=verify-full`.

Schedule verified core exports twice weekly. The hourly spool check
emits a JSON summary with elapsed time and age in seconds. Route the
alert command's JSON stdin to the existing n8n path during activation.
Supply the adapter's own configuration through its credential file.
Alerts cover failed runs, checksum mismatch, schema changes and age
over four days. Forward cycle summaries to the progress log from the
host during activation.

The dormant `nntunev2-mb-feed-check.service` reads `METABRAINZ_TOKEN` from
`/home/ubuntu/secure-drop/metabrainz.env` (mode `0600`). It checks
`replication-info` via HTTPS with the `?token=` query parameter. The check
allows one request per hour and logs only fixed status messages. It has
no timer and runs under a dedicated systemd identity.
## Live Data Feed replay

The replay timer's preset is disabled. Install it only through the mirror
release procedure after the signed packet reader and its licence ADR are
merged and the candidate passes exact-head CI and independent review. The
Worker read binding is part of the separate Window 2 activation.

1. Retrieve the [Rank 157 core export](https://data.metabrainz.org/pub/musicbrainz/data/fullexport/20261128-002205/).
   Keep scratch on a filesystem with room for the archive, its extracted
   source files and the new source store while preserving the host's 70 GB
   preparation reserve. Run
   `python3 -B live_job.py --work <private-directory> prepare <mbdump.tar.bz2>`.
   The command verifies the archive SHA-256, extracts the 37 source files
   and atomically creates `source.sqlite`. It has no database connection.
2. Verify the isolated PS-5 mirror against the ten Rank 157 import cursor
   digests. Apply mirror migration `0064_mb_cc0_refresh_state.sql` and seed
   its singleton with sequence `190836`, schema `31`, publication UTC
   timestamp `2026-11-28T00:22:06.607977Z`, and the verified source archive
   SHA-256. After handoff the replay service is the catalogue writer.
   It needs direct libpq `verify-full` configuration, schema access, TEMP,
   catalogue DML and checkpoint SELECT/UPDATE. The extract-diff scheduler
   must be inactive because it uses the same checkpoint for a different source.
3. Install the root-owned scripts and MusicBrainz public keyring from the
   publisher's [signing-key guidance](https://musicbrainz.org/doc/MusicBrainz_Database/Download).
   Verify the full primary fingerprint in the service before activation.
   Stage the source store in the private systemd state directory on the
   provisioned filesystem and configure direct mirror libpq settings and
   systemd credentials. Use the existing NNTune ops Discord destination
   for `ops-webhook` pending an n8n mirror route. Forward JSON reports
   from the service journal to `progress/nntunev2.log`.
4. Start a catch-up run. The service records one checkpoint per packet
   with the curated writes in the same PostgreSQL transaction. The local
   indexed source store can be one packet ahead with a durable SQL outbox.
   The next run recovers that packet before fetching another. Check
   active sequence, lag, a replay no-op, and controlled lag alert delivery.
   Then enable the deterministic timer at :15 UTC and record three
   scheduled runs. A gap, signature failure or schema change stops replay.
   If a real lookup edit exceeds the projection bound, keep the checkpoint
   at the last committed packet and qualify a larger bounded replay or a
   freshly verified source and mirror baseline before resuming.

**Link-type backfill.** A packet delta assumes the mirror already holds
every row it removes or replaces, so a newly allowlisted link type cannot
simply join the replay projection. Each run first publishes any pending
outbox, then compares `LINKS` with the source store's `projection_link`
table. A store without that table has published `LEGACY_LINKS`. For added
types it copies every projected `url`, `artist_url` and `recording_url` row
in one transaction guarded by the published checkpoint. Rows the mirror
already holds must match or the run stops. Only then does it record the
widened set and fetch packets. The run report carries `backfilled` rows. A
lost commit retries as a no-op; removing a link type fails closed with
`link_allowlist_narrowed`. Ship a widened allowlist through the normal
rollback, plan and apply sequence, in an `apply` that releases no titles, so
the first cycle performs the backfill before the timer is enabled. A title
release's cycle skips it. Before its first mirror write the backfill
moves the source store to format 2, which replay builds without
`projection_link` refuse (`source_format_change`). They could otherwise drop
a backfilled link from the store while its mirror row stays. To undo a
backfill, restore the pre-backfill provider backup and the matching source
store together.

To pause replay, disable and stop its timer. Before restoring, enforce the
[independent publication hold](#writer-recovery-and-cutover). Restore
a provider backup together with a copy of the source store at the same
checkpoint, and restart replay only through the protected `plan` and `apply`.
Dispatch `rollback` first. Move the current store aside rather than deleting
it, and keep the current mirror, or a backup of it taken now, until the
restored pair has replayed: putting both back undoes the restore. A backup from
before a mirror migration on `main` makes `plan` refuse
`mirror_migration_pending`; apply that migration through the mirror steps
first, with its own notes, as for [`0065`](#mirror-slimming-0065).

A title release, `titles-clear` and the link backfill never move the
checkpoint, so matching checkpoints do not show which side of them a backup or
store copy comes from, and replay does not reliably catch a pair from opposite
sides. An `unchecked` store with unnamed tracks over a mirror with titles stops
at its first cycle (`track_titles_unnamed`), and a store reading `none` becomes
one when replay upgrades it. For a `published` store missing expected titles
on the mirror, a granted recheck refuses the mismatch. Ordinary replay can
continue until a packet changes a track the store titles. A `backfilled`
store over a mirror whose links differ from its own stops only when a packet
changes a link they differ on (`mirror_replay_failed`, SQLSTATE `P0001`). An `untitled`
store with unnamed tracks over a mirror with titles stops the same way only when
a packet changes more than the title of a track the mirror titles, such as its
recording. A packet that only renames such a track replays without error and
moves the checkpoint, and the mirror keeps the old title. A stop can come after
`apply` has succeeded, or never. Other pairs lose titles or links, or keep or
bring back titles `titles-clear` backed out, without error. Read which side
each comes from before `plan`, from the current store, the restored store and
the restored mirror. For each store, with `STORE` set to its file:

```sh
python3 -I - "$STORE" <<'EOF'
import json, sqlite3, sys
db = sqlite3.connect(f"file:{sys.argv[1]}?mode=ro", uri=True)
def has(name): return db.execute("SELECT 1 FROM sqlite_master WHERE name=?", (name,)).fetchone() is not None
state, since = db.execute("SELECT state, since FROM track_title").fetchone() if has("track_title") else ("none", None)
print(json.dumps({"checkpoint": db.execute("SELECT seq FROM state").fetchone()[0], "titles": state, "since": since,
    "unnamed": state == "none" or db.execute("SELECT EXISTS (SELECT 1 FROM track WHERE name IS NULL)").fetchone()[0] == 1,
    "links": "backfilled" if has("projection_link") else "legacy"}))
EOF
```

On the restored mirror, after any pending migration:

```sql
BEGIN READ ONLY;
SELECT sequence, titles_sequence FROM public.mb_cc0_refresh_state;
SELECT EXISTS (SELECT FROM public.mb_track WHERE title IS NOT NULL);
ROLLBACK;
```

Then compare the links the restored store projects with the restored mirror's,
with `STORE` set to the restored store and the `PG*` variables set so that
`psql` reaches the restored mirror. It runs the replay's own projection and only
reads both. It prints `links`, then each table's row count in the store and in
the mirror:

```sh
python3 -I -B - /opt/nntunev2/mb-import "$STORE" <<'EOF'
import hashlib, json, sqlite3, subprocess, sys
sys.path.insert(0, sys.argv[1])
from live_projection import BACKFILL_TABLES, LINKS, link_rows
from live_replay import local_state, published_links
db = sqlite3.connect(f"file:{sys.argv[2]}?mode=ro", uri=True)
seen = {(side, table): [0, 0] for side in ("store", "mirror") for table in BACKFILL_TABLES}
def add(side, table, line):
    seen[side, table][0] += 1
    seen[side, table][1] += int.from_bytes(hashlib.sha256(line).digest(), "big")
def compare():
    if not db.execute("SELECT 1 FROM sqlite_master WHERE name='projection_link'").fetchone():
        return "legacy"
    if set(published_links(db)) != set(LINKS):
        return "unverifiable"
    for table, lines in link_rows(db, LINKS, local_state(db)[1]):
        for line in lines:
            add("store", table, line)
    mirror = subprocess.Popen(["psql", "-XqAt", "-v", "ON_ERROR_STOP=1"], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    mirror.stdin.write(b"""BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;
COPY (SELECT 'url', mbid, url FROM public.mb_url) TO STDOUT;
COPY (SELECT 'artist_url', artist_mbid, url_mbid, link_name FROM public.mb_artist_url) TO STDOUT;
COPY (SELECT 'recording_url', recording_mbid, url_mbid, link_name, is_video::text FROM public.mb_recording_url) TO STDOUT;
ROLLBACK;""")
    mirror.stdin.close()
    for row in mirror.stdout:
        table, line = row.split(b"\t", 1)
        add("mirror", table.decode(), line)
    if mirror.wait():
        return "unverifiable"
    return "match" if all(seen["store", t] == seen["mirror", t] for t in BACKFILL_TABLES) else "differ"
print(json.dumps({"links": compare(), **{t: [seen["store", t][0], seen["mirror", t][0]] for t in BACKFILL_TABLES}}))
EOF
```

- Stop unless the restored store's `checkpoint` equals the mirror's `sequence`.
  `plan` accepts a mirror one packet behind while the store still holds that
  packet, but the gap can hide the same mismatches as a matching checkpoint.
- Stop if the restored store is `published` and the mirror holds no titles.
  If `titles_sequence` is missing or differs from `sequence`, readers use
  recording titles and `plan` requests a recheck of the publication. Even
  equal sequences cannot prove two backups belong together. Without a
  recheck, a missing title may cause a failure long after `apply` or none at all.
- Stop unless the link comparison prints `"links": "match"`, or `"legacy"` for
  a `legacy` store. `differ` means the mirror lacks, adds or changes a link row
  the store projects, even where both hold `wikidata` and `image` links.
  `unverifiable` means the mirror could not be read, or the store recorded a
  link set other than this replay's allowlist. Replay never copies a backfilled
  store's links again, so missing ones stay missing, and the first packet that
  changes one fails as above, if one ever does. A `legacy` store is safe over a
  mirror with or without the backfilled links: its first cycle runs the
  backfill and checks the links the mirror already holds.
- A current `published` store records that titles were released. If
  the restored store is `unnamed`, run `titles` on it before `plan`, as
  [track titles](#track-titles-0105) describes, with an export whose sequence
  lies between the store's `since` and `checkpoint` (a store with `none` takes
  only its own checkpoint). A store restored at the last release's checkpoint
  takes that release's export, and `plan` then lists the same `title_digest` as
  its approval. For a store restored before it, `titles` refuses that export
  (`track_name_dump_out_of_range`); use an older one, and `plan` then lists a
  new digest to approve. If `titles` refuses, stop.
- A current store that is `untitled` or `none` means the titles were off. If
  the restored mirror holds titles, or the restored store has names (`unnamed`
  is false), back them out with `titles-clear` before `plan`
  ([backing titles out](../../docs/ops.md#musicbrainz-mirror-releases)).
- If the current store is `unchecked` or lost, decide from the release history
  instead: the titles were on if a release's first cycle reported `titled` and
  no `titles-clear` ran after it. Stop if that history is unclear, or if any
  read fails.

Then dispatch `plan` and `apply`, releasing any titles `plan` lists as
[mirror releases](../../docs/ops.md#musicbrainz-mirror-releases) describes. A
pair that passes these checks catches up to the same rows, titles and links as
a mirror that never stopped. Its `updated_at` can still be older on two kinds
of row until a packet changes them. Tracks the last title release named keep
an older one when the restored store took an export older than that release's,
or when `titles-clear` later backed that release out and the pair is from
before it. Links a `legacy` pair backfills carry its checkpoint's time, older
than on a mirror whose backfill ran at a later checkpoint. To stop, leave the
timer off and both pairs as they are, and restore a pair from another backup.

### Protected mirror dispatch

Bootstrap a root-owned bare Git cache at `/var/lib/nntunev2-mb-staging` (0700).
Install the reviewed host script as root-owned `/usr/local/libexec/nntunev2-mb-staging` (0755).
Stage the verified source store, keyring and credentials at the service paths.
Root-only `/etc/nntunev2/mb-replay-deploy.json` (0600) holds the pinned
`host` and separate `migrator` and `replay` objects with `user` and `password`.
A title release also needs its `volume_identity`, a digest that names the PlanetScale volume
([mirror releases](../../docs/ops.md#musicbrainz-mirror-releases)); without it only title releases refuse.
`compact-activate` also needs `api_reader`, the role that `SELECT current_user` returns on the API's own mirror
connection, which can differ from its connection username. Take it from that connection: activation cannot tell
another working reader from the API's. Before changing anything, it refuses when no name is set
(`compact_api_reader_missing`), when that role is not a login that reads all ten source tables and can change nothing
(`compact_api_reader_not_scoped`), or when the `migrator` login may not `SET ROLE` to it
(`compact_api_reader_needs_set_role`). The transaction that grants packed access and sets the cutover marker first runs
the API's packed reads as that role, including title confirmation. Readers can select the packed checkpoint
while the build artifact stays private. The proof also compares a credited artist and a display title with the row tables. If one
fails, activation reports `psql_failed` and commits neither.

Before writing a new packed copy, `compact-build` checks the current database size against the 50 GiB limit,
allowing the packed relation budget once for the copy and once for temporary files (`insufficient_disk_headroom`).
Finish the ordinary link backfill before building. Activation requires the replay job’s full link set
(`compact_link_backfill_required`). Backfilling links or publishing or clearing edition titles after a build can
change the copied rows at the same sequence. A title recheck can also change confirmation without advancing replay.
Both layouts must match the build’s sequence, schema sequence, snapshot digest, title confirmation and revision.
On `compact_build_artifact_mismatch`, confirm the copy is inactive,
drop the inactive `mb_pruned` schema and build again. After `titles-clear`, a fresh build verifies the row mirror
has no titles before upgrading the format 2 store for untitled replay. If that check fails, finish the clear first.

When both layouts still match the source checkpoint, `titles-clear` withdraws titles from the row table, packed
pages and replay overlay in one transaction. This invalidates the active build. Keep replay paused, use
`compact-undo` to return to the row layout, then rebuild before activating again.

`compact-activate` compares every row of `mb_pruned.delta_release_barcode` with the row table. A barcode that is hidden,
different or without a row refuses the switch with `compact_barcode_entry_missing` before the host changes, and the
transaction that sets the marker asks again. The overlay is empty after a first `compact-build`, and after an earlier
switch it may be large. A comparison that does not finish in 20 seconds refuses with `psql_failed`. A barcode load mends a
hidden or different barcode. For one without a row, or an overlay too large to compare, drop `mb_pruned` and run
`compact-build` again. After an undo, wait until the rows have caught up, or what only the packed copy holds is lost.

For `nntunev2-mb-deploy`, use a root-owned authorized key with
`restrict,command="sudo -n /usr/local/libexec/nntunev2-mb-staging"` and allow only
that executable with no arguments in sudoers, retaining `SSH_ORIGINAL_COMMAND`.
Set var `MB_MIRROR_SSH_HOST`, secret `MB_MIRROR_SSH_KEY` and the verified
`MB_MIRROR_SSH_KNOWN_HOSTS` pin in the `production` Environment.

Dispatch `mb-mirror-release.yml` in `plan` mode on current main. It refuses
while a mirror migration on main is unapplied, and lists any track titles the
store needs to publish or recheck. `apply` then needs a `titles` approval and a capacity
report for exactly those rows, and only its first cycle may publish them
([mirror releases](../../docs/ops.md#musicbrainz-mirror-releases)). Apply with
that SHA and digest after qualification. Enablement requires
a first cycle that reported in the service's journal and left both checkpoints
equal past the 190836 seed; a start that runs no cycle, as when a mount it
needs fails, refuses with `first_cycle_did_not_run`. If that cycle outlasts the
1900 s wait, `apply` refuses with `first_cycle_still_running` and leaves the service running with the timer
disabled: stopping it mid-packet could leave a hot SQLite journal that the
read-only `plan` cannot open. Once the service is inactive with no queued start
job, `plan` and `apply` again; both refuse until then. `rollback` stops both units and retains both checkpoints.

## Wikidata genres

`python3 -I wikidata_genres.py <curated-dir> --cache-dir <dir> --out-dir <dir> [--limit N]` reads the ETL sidecars `mbdump-artist_wikidata.tsv`, `mbdump-genre_wikidata.tsv` and `mbdump-genre.tsv` and writes `mbdump-artist_genre.tsv` (artist MBID, genre MBID; sorted, deduplicated) plus `artist_genre.report.json` (counts, unmapped top 50 labels, requests, elapsed) to `--out-dir`.
It batches 50 artists per `wbgetentities` call, reads P136 (genre), maps each Q-id through the genre table, and maps leftovers by exact case-folded English label to the MB genre name. Anything else is dropped and counted.
It is a polite client (`nntune-genre-sidecar/1.0`, one request at a time, at most 2 per second, `maxlag=5`, backoff on 429/503 and `Retry-After`), and `--cache-dir` keeps every answer, so a rerun costs no requests; delete the cache to refresh.
Licence basis: MusicBrainz's own artist-genre votes are CC BY-NC-SA and are never loaded; only the CC0 genre list and Wikidata's CC0 P136 claims feed the table ([ADR 0012](../../docs/adr/0012-compliant-youtube-video-and-brainz-data.md)).

## Extra tables loader (0087)

`migrations/0087_mb_mirror_extras.sql` adds the artist, release, genre and credit
tables (`mb_area` through `mb_artist_link`) and the ledger
`mb_extras_load`. They have no foreign keys and no audit columns, and the
replay and refresh jobs never touch them. The new tables copy
`mb_search_track`'s `SELECT` grants in the migration; the ledger is not
granted. Apply it through the protected mirror modes like `0065`; creating
empty tables blocks nothing. Rollback is a forward migration dropping them.

`python3 -I load_extras.py <curated-dir> [<genre-dir>]` (in the image as `/job/load_extras.py`)
fills them from the ETL sidecars, which may be `.tsv` or `.tsv.gz`. The
connection comes from the libpq `PG*` environment, never argv. For each table,
one transaction refuses a table that already holds rows, `COPY`s the sidecar
and records the ledger row (sha256 of the decoded sidecar bytes, row count).
A table already recorded with the same sha256 is skipped. One recorded with a
different sha256 is refused before anything loads; truncate the table and
delete its `mb_extras_load` row first. `--only mb_<table>` loads one table and
`--dry-run` checks files and column counts without a database. The
`SIDECARS` table at the top of the script is the one place that maps a table to
its sidecar and column order: a `-` column is dropped, and every sidecar ends
with the dump timestamp.

## Cold artist reads and view vacuum (0100)

0100 adds `mb_recording_credit (artist_mbid, recording_mbid)` and
`mb_release (year, release_group_mbid)`. The credit table's primary key leads
with the recording, so "appears on" and "fans also like" scanned the whole
table on a cold cache (1.4 to 9 s); new releases walked all of
`mb_release_release_group_idx` to find one year. Neither index is UNIQUE or
holds free text. They add about 325 MB (85 MB and 240 MB, from a 5% sample)
to a 27.6 GB mirror. Apply it through the protected mirror modes like `0065`;
both plain `CREATE INDEX` statements block replay writes, not reads, and take
seconds. Rollback is a forward migration dropping the indexes.

0100 also grants `MAINTAIN` on the three search views to every non-owner that
may call `mb_refresh_search()`. `refresh_search_views` then runs `VACUUM` on
the views after each rebuild: a rebuilt view has no visibility map, and until
it has one the index-only prefix scans read the heap (about 3,000 fetches per
artist query). Apply 0100 before reinstalling the host job code; the new job
code fails its daily run with `search_views_vacuum_not_granted` without the grant (a bare
`VACUUM` without `MAINTAIN` only warns and exits 0, so the job checks first).

## Track titles (0105)

An edition can name a track differently from its recording: "Shaved Women
(John Peel session 28/3/79)" is the recording "Shaved Women" on one release of
*Stations of the Crass*. `mb_track.title` holds the track's name only where it
differs from its recording's title. NULL means the track shows the recording
title, so readers use `coalesce(t.title, <recording title>)`, and only while the
checkpoint row confirms the titles
([readers of the checkpoint](../../docs/ops.md#musicbrainz-mirror-releases)). The ETL writes it
from `track.name`, the import and validator carry it as optional text, and
replay re-projects every track of a renamed recording. The column is nullable
with no default, so applying 0105 neither rewrites nor scans `mb_track`, and
applying it again changes nothing.

Apply all pending mirror migrations through the protected mirror modes before
installing this job. 0121 adds `revision` and `titles_sequence` to the checkpoint.
The latter starts NULL even for a store that already says `published`. For
such a pair, stop replay and [check the pair](#live-data-feed-replay),
including checkpoint equality and projected links. Skip the export and run `plan`. Follow the
same title approval, capacity and `apply` steps as for first publication.
The granted cycle compares the complete set of differing titles by release,
medium, position and recording under lock. A missing, extra or changed title
aborts the recheck. Leave the timer off and recover a matching pair. A match
confirms the current sequence without rewriting tracks.

Readers can use track titles only while `titles_sequence` equals `sequence`.
A packet carries that confirmation forward only from a confirmed checkpoint
and a published store. Otherwise it clears confirmation. The revision changes
with each packet, title publication, confirmation, withdrawal or link backfill
so cached reads also change when the sequence stays put.

A source store starts without track names, because `prepare` must still
produce the file pinned by `BASELINE_FILE_SHA`. On its first run this code
adds a nullable `track.name`, records the current sequence as
`track_title.since` and moves the store to format 3. Older builds refuse format 3
(`source_format_change`). From then on every packet names the tracks it
touches. A NULL name means unknown, because MusicBrainz never stores an empty
track name. Until a release publishes them, replay writes no titles at all, so
no release shows a mix of track and recording titles. That only matches a
mirror with no titles, so before the first packet the job checks whether
`mb_track` holds any and records the answer in `track_title.state`, whether or
not `titles` has run. On a mirror upgraded in place the check scans `mb_track`
once. A mirror missing the checkpoint columns fails the checkpoint read
(`mirror_replay_failed`, SQLSTATE `42703`). Complete the mirror migrations
before retrying.

To finish the upgrade, fetch a full export whose `REPLICATION_SEQUENCE` lies
between `since` and the store's sequence. A store prepared from the Rank 157
archive can use that archive until it replays a packet; a store that has
already replayed needs an export published after the upgrade. The export's
track table must hold every unnamed track at the same recording, medium and
position. Run `titles` only once the mirror has a checkpoint: until then the
protected `plan` refuses any store but the pinned file
(`baseline_digest_mismatch`), and `titles` changes the store. Stop the timer,
wait until `systemctl is-active nntunev2-mb-replay.service` prints `inactive`,
and run `python3 -B live_job.py --work <dir> titles <mbdump.tar.bz2>`. While a
run holds the lock, `titles` exits 0 without output or changes. Any unnamed
track the export cannot name refuses the whole fill (`track_names_incomplete`).
An export outside the window refuses with `track_name_dump_out_of_range`.
Titles then publish only in the first cycle of a protected `apply`, which
grants that cycle exactly the rows its `titles` approval and capacity report
name ([mirror releases](../../docs/ops.md#musicbrainz-mirror-releases)). That
cycle publishes every title in one transaction guarded by the checkpoint and
reports `titled` for a nonempty set. Every other run, including a timer or service started by
hand, holds them back and replays as usual, except over a mirror this ETL
imported (below). The granted cycle writes only the
titles: the link backfill, packets and the search views wait for the next run. A
title the mirror already holds
must match, or the run stops. For first publication the job marks the titles
unchecked before it sends them, and the next run checks the mirror again. If the publish never
committed, the mirror holds no titles and replay continues as usual. If it
committed, every run stops with `track_titles_unchecked` before it stages a
packet until an `apply` retries it, which changes no rows, or `titles-clear`
backs it out. While another session of the replay role is open on the mirror,
as a cut-short publish that can still commit would be, the check refuses with
`replay_still_writing` and changes nothing. On
a synthetic 2M-track store with 14% differing titles, the fill took 11 to 14 s
and the publish about 6 s. The backfill script is capped at 2 GiB
(`title_backfill_too_large`). Above the cap `plan` refuses every release while
replay continues without titles, so count the differing titles in the export's
curated `mbdump-track.tsv` before starting, and remove the names with
`titles-clear` as below if it trips.

Restore a pair as [replay](#live-data-feed-replay) describes when you have one;
it also names the pair's titles again or backs them out. Otherwise re-import
into a new database, and keep the old mirror and its store as they are until
the new one replays. Never import over a mirror that replay
has kept: `import.sh` refuses a dump older than a stored link, and a newer dump
exits 0 but keeps every row replay made newer and the old checkpoint, and a
store prepared from the export then stops with `checkpoint_diverged`.

Only the mirror steps build a new mirror, and only in a database that reads as
new: no role made an object in it, or its objects are exactly those earlier
bootstrap steps made. They compare objects by kind and name with those that the
migrations its receipts list make in an empty PostgreSQL 18 database
(`MIRROR_OBJECTS`), so a mirror migration needs that pin as well as its
`MIRROR_SCHEMA` pin. Any other object, such as a table, view, function, schema,
extension, policy or column default, makes the mirror steps refuse, whether it
was made before `mirror-plan`, between plan and apply, or during
`mirror-apply`, which checks again before each migration and the seed. The
check sees only objects. A comment, a grant, row-level security turned on, a
column added to the `schema_migrations` ledger or a database setting passes it,
so start from a database nobody has changed by hand. Missing mirror tables or
an empty checkpoint do not make a database new. `plan` and `apply` refuse a
database nothing was imported into (`mirror_not_imported`), and the mirror
steps refuse any such database that is not new (`unexpected_mirror_database`),
all without writing. A database imported into before its seed never reads as
new; start from another.

`0001` creates the `pg_trgm` extension in `public`, so the mirror login needs
`CREATE` on the new database. The database's owner has it, and `pg_trgm` is a
trusted extension, so no superuser is needed. Leave the extension to `0001`: a
database where it was enabled beforehand is not new until it is dropped. The
runner commits its `public.schema_migrations` ledger before a migration's own
transaction, so the bootstrap creates the ledger inside the first migration's
transaction instead, and a refused or interrupted first migration leaves
nothing behind. A database that an earlier attempt left holding only that ledger
is not new. If the table has no rows, drop it as the mirror login and plan again:
`mirror-plan` reads the database as new only if nothing else is left.
Otherwise start from another.

1. Have a reviewed change to `main` pin the new database's host as
   `MIRROR_HOST_SHA` and its name and branch as `VOLUME` in
   `staging_replay_deploy.py`, and set its `volume_identity` in the host config
   ([mirror releases](../../docs/ops.md#musicbrainz-mirror-releases)). Until
   then every mode but `rollback` refuses `unexpected_mirror_endpoint`.
2. Dispatch `mirror-plan`. On a new database it plans every mirror migration
   and `"seed": true`. Have it approved and dispatch `mirror-apply`: it applies
   each migration under the `mb-mirror-bootstrap` receipt author, then seeds
   the 190836 checkpoint. After a stop or refusal, plan again; the plan lists
   only what is left, or just the seed. After a refused first migration, such
   as `runner_refused_0001_mb_mirror.sql` without `CREATE`, fix its cause and
   plan again on the same database.
3. After the seed, verify the [coordinator](#required-application-contract)
   and the offline target before running `import.sh` with the pinned export.
   Stop if coordinator provisioning conflicts with bootstrap object checks.
   The import changes the cursor digest, so every mode but `rollback` refuses
   `unexpected_mirror_database` until a reviewed change pins the imported
   mirror's digest as `CURSOR_SHA`.
4. Move the old store aside and `prepare` a new one from the 190836 archive.
   Read the old store as [replay](#live-data-feed-replay) shows. If it reads
   `published`, run `titles` with that archive and release the titles as for a
   fresh import (below). If it reads `untitled` or `none`, the old mirror
   served no titles: dispatch `titles-clear`, which clears the titles the import
   wrote, then `plan` and `apply`. Otherwise decide from the release history as
   replay describes, or stop.

To roll back, first [hold publication](#writer-recovery-and-cutover).
Dispatch `rollback`, put the kept store back and revert the
pinning changes on `main`; the kept mirror then continues through `plan` and
`apply`.

A re-import starts from the pinned 190836 archive. `prepare` refuses any other
(`source_archive_digest_mismatch`) and `apply` seeds only 190836, so a later
baseline needs a reviewed re-pin of the baseline in `live_source.py` and
`staging_replay_deploy.py`. The feed must still serve every packet from 190837
on. At a missing packet replay stops with `sequence_gap` after the last packet
it applied and writes nothing more; `apply` refuses with `first_cycle_failed`
and the timer stays off. Such a mirror needs that later baseline.

A fresh import by this ETL writes a six-field `mbdump-track.tsv`, so the mirror
already holds titles. Before `titles` runs, its first cycle stops with
`track_titles_unnamed` before it stages a packet, neither checkpoint moves, and
`apply` refuses with `first_cycle_failed`. Run `titles` with the archive the
store was prepared from. Until you release the titles as above, every run then
stops with `track_titles_unchecked` before it stages a packet. The release's
cycle replays no packet, so with both checkpoints still at the seed, `apply`
publishes the titles and then refuses with `first_cycle_not_committed`. A plain
`plan` and `apply` then runs the first replay and enables the timer. An import
in which no track differs from its recording holds no titles, so it replays like
a mirror upgraded in place.

Check free disk first. The fill extracts the export's `mbdump/track` member
into the work directory (`tar -tvjf` lists its size), and its journal and the
new names take about 25 bytes per track plus the names, so keep the archive
on another disk. On the mirror, publishing and then clearing the titles
peaked at up to 2.48 times `pg_total_relation_size('public.mb_track')` with WAL
archiving stalled, and at about 1.2 times with it working (PostgreSQL 18.7, 2M
tracks, 14% titled), so `apply` needs a capacity report with room for three
times that size plus four times the title bytes. That bound holds only while
archiving keeps up: with it stalled, checkpoints during the publish multiply
the WAL ([mirror releases](../../docs/ops.md#musicbrainz-mirror-releases)).

Rollback keeps the column: a migration dropping it fails the rollback-safety
gate, because other tables still use the name `title`. Clear the titles only
with the protected `titles-clear` mode
([backing titles out](../../docs/ops.md#musicbrainz-mirror-releases)), never as
the mirror owner by hand. With both jobs stopped and the store's
`state.seq` equal to the mirror's `mb_cc0_refresh_state.sequence`, it saves the
mirror's titles and a copy of the store, returns the store to format 2, and then
clears every title, and any `titles_sequence` that tells readers to trust them, in
one transaction guarded by the checkpoint. It refuses while
the store holds a packet the mirror lacks (`checkpoints_differ`), because the
previous code would publish it, titles included. A retry keeps the first backup
and finishes the step. Verify the mirror holds no titles and
`titles_sequence` is NULL before reverting the replay job alone. Keep the
current release command, grants, receipts, schema and pins through 0121.
The previous writer cannot maintain confirmation. Leave titles off while
it runs.

To go forward again, reinstall this code. The upgrade records a new `since`,
and replay continues because the cleared mirror holds no titles. Once the store
has replayed past an export published after the reinstall, stop replay as above
and run `titles` with that export. If a run instead stops with
`track_titles_unnamed`, or with `mirror_replay_failed` (SQLSTATE `P0001`) when it
publishes titles, the mirror holds titles the store cannot match, for example
after a rollback that skipped `titles-clear`. Stop replay, run `titles-clear`
and start it again.

The job records that the mirror holds no titles only after every other session
of the replay role has left, so a cut-short publish is never missed. It does not
check again, so titles that reach the mirror any other way, by hand or with the
store's state forced, are invisible to replay. A rename then leaves the old
title in place without error, and the first packet that changes more than the
title of a titled row stops with `mirror_replay_failed` (SQLSTATE `P0001`) with
the store a packet ahead.
Before that stop both checkpoints match, so `titles-clear` backs the titles out
and replay continues as over an import without titles. After it the titles have
diverged: `titles-clear` refuses (`checkpoints_differ`) and the packet fails
again on every run. Restore a pair taken before the titles reached the mirror,
as [replay](#live-data-feed-replay) describes, and if the store's state was
forced, decide whether titles were on from the release history rather than the
current store. Without such a pair, re-import into a new database (above).
