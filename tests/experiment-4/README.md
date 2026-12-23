# Experiment 4: a MusicBrainz import with 90% less peak memory

**Passed.** On a dump with as many URLs as the live mirror, `etl.py` needed 285.5 MB
before and needs 19.8 MB now, 93% less. The curated files, the rows and the links
are the same.

## What used the memory

`etl.py` kept the id of every linked URL in a Python set. A set takes about 65 bytes
an id, and the full mirror has about 4 million URLs. The new `IdSet` takes one bit an id.
The rows also went to SQLite in lists of 5,000. They now go one at a time.

`import.sh` grows little with the dump, from 16 to 21 MB here, so it did not change.

## Results

Peak anonymous memory, in MB. The kernel cannot drop this memory, so a machine must hold it.
Both versions got the same dump, tools and settings. PostgreSQL is not counted, because
production's database is another machine.

| Dump | Stage | Before | After |
|---|---|---:|---:|
| Large, 968 MB, 4,060,000 linked URLs | extract, `lbzip2 -n 1` | 23 to 28 | not changed |
| | `etl.sh` | 285.5 | **19.8** |
| | `import.sh` | 21.1 | not changed |
| Small, 34 MB, 10,150 linked URLs | extract, `lbzip2 -n 1` | 19.1 | 19.1 |
| | `etl.sh` | 20.3 | 17.3 |
| | `import.sh` | 16.1 | 16.1 |

- **Whole run.** The peak was `etl.sh` at 285.5 MB. It is now the extract stage at 27.6 MB in its
  highest run, 90.3% less.
- **Shared libraries.** If you also count them and file pages, `etl.sh` went from 297.3 to 31.4 MB, 89.4% less.
- **Small dumps gain little.** Python and its modules take 11 MB before any row is read.
- **Repeats.** `etl.sh` on the large dump gave 285.5 in three runs before, and 19.8 in three runs after.

### Hard limits

Sampling can miss a short spike, so the stages also ran under a kernel memory limit with no swap.
`import.sh` had such a limit on the small dump only.

| Stage | Dump | Limit | Result |
|---|---|---:|---|
| `etl.sh` before | large | 256 and 288 MB | killed |
| `etl.sh` before | large | 296 MB | passes |
| `etl.sh` after | large | **29 MB** | passes, same files |
| all three after | small | 28 MB | pass, same rows and links |
| extract, `lbzip2 -n 1` | large | 30 MB | passes in 3 of 4 runs |
| extract, `lbzip2 -n 1` | large | 32 MB | passes in 4 of 4 runs |
| extract, `bzip2` | large | 16 MB | passes in 115 s. At 24 MB it takes 41 s |

A limit this tight makes `etl.sh` slow, because the kernel makes each disk write wait. At 29 MB it
took 763 s, and without a limit 75 to 117 s. Give it more than the minimum.

### Decompression depends on the number of cores

`lbzip2 -dc` starts one worker per core, and each holds about 25 MB. On the large dump the
extract stage took 752 MB with 32 workers, 115 MB with 4, 52 MB with 2 and 23 to 28 MB with 1.
With one worker it took 12 to 19 seconds, and with four it took 9.

**So the 90% needs `-n 1`.** The results above use one worker on both sides. With four workers the
extract stage would be the new peak, and the whole run would drop by 60% only. `stream_extract.py`
now gives `-n 1` in its usage text.

### Same rows, same links

`facts.sql` prints a row count and a hash of the rows for each mirror table, the number of rows
that each foreign key joins, the number it fails to join, and the dead letters by reason.

- Small dump: all 28 curated files are byte-identical, and all 69 lines of facts match.
- Large dump: all 28 curated files are byte-identical. `import.sh` did not change, so both
  versions load the same bytes with the same code. One load covers both. It put
  9,454,121 rows in the mirror, and all 10,444,386 foreign key values in them point at a row that exists.
- The check notices changes. It reported one changed track title, and one deleted URL.

### Speed

No measurable change. Over seven alternating pairs on the small dump, median CPU time was 3.82 s
before and 3.57 s after. The ranges overlap (3.20 to 4.45 and 3.34 to 4.09), so this is not a gain.

## The dump

`snapshot.py` writes made-up rows in the MusicBrainz COPY format, the same bytes every time.
The row counts come from the index sizes in `docs/ops/mb-mirror-disk.md`, so they are estimates.
The large dump has the full number of linked URLs and 1/400 of the artists, releases,
recordings and tracks. It includes bad country codes, negative lengths and positions, bad ISRCs
and repeated rows, so the dead letters and the orphan checks run too.

A real full dump was not measured. It has more relationship links than this dump, and the old code
kept those ids in a set as well. Its track table splits into about 30,000 chunks, and that list of
file names should add 3 to 5 MB to `import.sh`. That is an estimate.

## Repeat it

You need Linux with cgroup v2, a systemd user session, PostgreSQL 18, `lbzip2`, and `mb-validate`
from `cargo build --locked --release -p mb-import-validate`. The large dump takes
1 GB, each ETL run on it 1 GB more, and its database about 3 GB.

```sh
export W=$(mktemp -d) MB_VALIDATE_BIN=/path/to/mb-validate MB_IMPORT_CREDITS=1
git worktree add --detach "$W/old" d8779fe294
cd tests/experiment-4
python3 -B snapshot.py "$W/small"
python3 -B snapshot.py "$W/large" --urls 1

# Peak memory of the ETL, before and after.
python3 -B measure.py "$W/old" "$W/large" "$W/large-old" --stages etl
python3 -B measure.py ../..    "$W/large" "$W/large-new" --stages etl
(cd "$W/large-old/dump/curated/" && sha256sum *) | (cd "$W/large-new/dump/curated/" && sha256sum -c --quiet) && echo same files

# Rows and links after a whole import. Loading "$W/large" instead takes about 20 minutes a side.
mkdir "$W/pg" && bash mirror.sh start "$W/pg"
for side in old new; do
  tree=$([ $side = old ] && echo "$W/old" || echo ../..)
  bash mirror.sh reset "$W/pg" $side
  DATABASE_URL="host=$W/pg user=postgres dbname=$side" python3 -B measure.py "$tree" "$W/small" "$W/small-$side"
  bash mirror.sh facts "$W/pg" $side > "$W/$side.facts"
done
diff "$W/old.facts" "$W/new.facts" && echo same rows and links

# Hard limits, in MB, and speed.
bash floor.sh "$W/old" "$W/large" "$W/limits-old" etl 256 288 296
bash floor.sh ../..    "$W/large" "$W/limits-new" etl 29
bash speed.sh "$W/old" ../.. "$W/small" "$W/speed"
bash mirror.sh stop "$W/pg"
```

The regression tests are `EtlMemoryTest` in
[`test_stream_extract.py`](../../containers/mb-import/tests/test_stream_extract.py). The memory
test fails on the old code, where 300,000 more URLs add 17 MB. They add 1 MB now.
They also pass on Python 3.11, which the import image uses. The other runs used 3.12.
