# Catalog search latency

**Historical experiment.** The measurements below describe the original branch before #3423, #3523 and #3755.
The merged implementation keeps main’s album ranking and edition scan. It uses indexed track tags, skips
track candidates that cannot reach the page, and reads loose matches first for long queries only when edition
search is off. The gains below have not been remeasured for this combination.

Goal: make the slowest 1% of catalog searches 10 times faster without changing one ranking.

Result: the slowest 1% is 4.3 times cheaper and every answer is identical. Once search also reads edition titles
(migration 0119), the slowest 1% is 2.3 times cheaper. The goal of 10 is missed.

| 616 searches, database instructions in millions | before | after | gain |
| --- | ---: | ---: | ---: |
| half of the searches take at most | 463 | 389 | 1.2x |
| 95% take at most | 3,708 | 1,881 | 2.0x |
| **99% take at most** | **11,956** | **2,789** | **4.3x** |
| the worst one | 25,403 | 5,314 | 4.8x |
| with edition titles, half take at most | 574 | 552 | 1.0x |
| with edition titles, 95% take at most | 4,603 | 3,645 | 1.3x |
| **with edition titles, 99% take at most** | **20,468** | **8,830** | **2.3x** |
| with edition titles, the worst one | 25,856 | 9,868 | 2.6x |

Both versions returned the same 30,805 rows (9,705 songs) in the same order, with every field equal, in each of five
runs. With edition titles they returned the same 30,811 rows, also in each of five.

The five runs without edition titles used 01ae4f388. The later fix doesn't change that mode: one more run, of d6323c55d,
gave the same rows, and its 99% took 2,806 million instructions against 2,805 for 01ae4f388 beside it.

Time on a shared server moves with its load, so the table counts instructions, which repeat within 0.2%. Over five
alternating runs, 99% of searches used at most this much database time:

| | before: middle run (range) | after: middle run (range) |
| --- | ---: | ---: |
| without edition titles | 777 ms (560 to 1,036) | 176 ms (165 to 287) |
| with edition titles | 2,092 ms (1,133 to 2,227) | 696 ms (662 to 1,309) |

With edition titles, the slowest run after overlaps the fastest run before, because other work kept the server busy. Every
round was still faster after than before. For half of the searches the runs overlap too, and the time shows no clear gain.
[`results.txt`](results.txt) has the rest, also by kind of search.

## Searches that lost results

The first version of this change (01ae4f388) lost songs once search read edition titles. Search stops at 300 matching
editions, in no set order, before it applies a tag and before it joins the editions of one song. A search of five words
or more read the loose matches first and skipped the close ones when the loose ones did not fill the page. When 300
loose editions came first, a full page of close ones was never read.

Such a search now reads the close matches first again while the catalog has edition titles. `crowds.py` puts 100 to 900
loose editions next to 10 to 600 close ones, in three orders on disk, and searches for them with each tag and without one:

| 288 searches with edition titles | answers that differ from the old version | rows in those answers |
| --- | ---: | ---: |
| first version | 48 | 162 of 1,131 |
| this version | 0 | |

`loose_editions_hide_no_close_one` in `postgres_tests.rs` is the same check in CI. It passes on the old version and on
this one. On the first version it finds 0 of 25 songs with a year, and 1 of 25 when one song has all 300 editions.

## Run it

You need PostgreSQL 18, Rust, Python 3.11, and `sudo` for the instruction counter. The database takes
4 GB and the build 1 GB.

Every command must return 0, apart from the two under "The version that lost results must fail". If one does not, stop
there: it says what failed, and no later result counts.

```sh
tests/experiment-3/lab.sh up /tmp/search-lab
tests/experiment-3/replay.sh build /tmp/search-replay base fe2c4b0978
tests/experiment-3/replay.sh build /tmp/search-replay first 01ae4f3885
tests/experiment-3/replay.sh build /tmp/search-replay new
tests/experiment-3/replay.sh run /tmp/search-replay 5 base new
```

- `lab.sh` starts a private PostgreSQL and fills it with `catalog.py`'s made-up catalog: 375,714 artists, 699,629 albums
  and 1,482,736 songs that search can find, close to the live counts. The same seed gives the same rows. It stops at the
  first migration that fails, and stops the database too. `start`, `stop` and `drop` refuse a database it did not make.
- `queries.py` makes the 616 searches: two letters up to eight words, repeated common words, titles and artists in either
  order, half typed and misspelled ones, other scripts, punctuation, and every tag.
- `replay.sh` compiles `replay.rs` into each copy of the API. It runs each search through the real `search_mirror`, one at
  a time, and alternates the copies. It fails when an answer differs from the first copy's.
- `replay.sh build` ends each program with a mark, and replaces nothing without it. It unpacks the code into `src` in the
  work folder, removes that at the end, and stops if `src` is already there. Only a build killed with `kill -9` leaves one.
- Each `replay.sh run` puts its searches and answers, 8 MB a version and round, in a new `run.` folder in the work folder.
- A statement may take 10 seconds. The slowest search on the base takes 2 to 5, so a very busy server can stop a replay.
  `replay.sh` then returns 1, and `/tmp/search-lab/data/lab.log` says `statement timeout`. Run it again when the server is
  quieter.

Then turn on edition titles in the same catalog, and add the crowds:

```sh
export PGHOST=127.0.0.1 PGPORT=54183 PGUSER=postgres PGDATABASE=nntune_ci
psql -f tests/experiment-3/editions.sql
python3 tests/experiment-3/crowds.py load
tests/experiment-3/replay.sh run /tmp/search-replay 5 base new
QUERIES=crowds.py tests/experiment-3/replay.sh run /tmp/search-replay 1 base new
```

The database tests of catalog search need an empty catalog, on a second port. All eight must pass on both versions:

```sh
LAB_PORT=54184 tests/experiment-3/lab.sh up /tmp/search-empty 0
LAB_PORT=54184 tests/experiment-3/replay.sh cases /tmp/search-replay base new
```

### The version that lost results must fail

This shows that the checks above can fail. With both databases still up, these two commands must return 1, for the reason
given and no other:

```sh
QUERIES=crowds.py tests/experiment-3/replay.sh run /tmp/search-replay 1 base first
LAB_PORT=54184 tests/experiment-3/replay.sh cases /tmp/search-replay first
```

- The first prints `first: 48 answers differ from base's first run`.
- The second prints seven `first ok` lines and one failure,
  `first FAILED an_edition_is_found_by_its_own_words_only_where_the_mirror_indexes_them`. Below it, `left` has 0 and 1
  songs where `right` has 25 and 25.

### Start again or clean up

Builds, runs and cases can be repeated as they are. `lab.sh up` refuses to replace a database, so drop the old one first:

```sh
tests/experiment-3/lab.sh drop /tmp/search-lab
tests/experiment-3/lab.sh drop /tmp/search-empty
```

`drop` stops the database and deletes its `data` folder. If the database does not stop, it returns 1 and deletes nothing.
No script deletes `/tmp/search-replay`, which holds the programs and the answers.

For a quick check of the crowds, `lab.sh up DIR 0.01` makes a catalog of 1% of the size. It also gives 48 and 0.

### Check the scripts

`python3 tests/experiment-3/test_scripts.py` checks in under a minute that `lab.sh` and `replay.sh` fail when they should
and pass when they should, and that they stop, replace and delete only what they made. It makes migrations, tests and
builds fail on purpose. It needs PostgreSQL 18, but no Rust and no catalog.

## What was slow

1. **A tag read the whole catalog.** `artist:`, `album:`, and `track:` compared a text built for each row, so no index could
   answer them. They now compare the stored text, which has one.
2. **Rows that could not reach the page were still compared and scored.** A score is a similarity of at most 1, a bonus for
   the start of the title, and a part for the release count. Once a page of rows is known, a row with too few releases cannot
   enter it. Search now drops such rows first.
3. **Long searches ran twice.** Search reads close matches first, and reads loose ones when those do not fill the page. A
   search of five words or more nearly always needed both. It now reads the loose ones first. If they do not fill the page,
   the close ones cannot either, and one read is enough. This does not hold for edition titles, so with those it still
   reads twice.

## Why not 10 times

Ten times would be 1,197 million instructions. A misspelled or invented search of seven words needs about 2,800 to 3,100,
and nearly all of it is one trigram index merging the lists of its letter groups. The loose read of songs alone takes 1,600.
No rewrite of the query removes that read, because the page is not full and any match could still belong on it.

These were tried and not kept:

- Dropping words from the index condition and lowering the threshold to match. It keeps every match, but no choice of words
  was cheaper.
- An index over blocks of 8, 16, or 32 neighboring songs. It keeps every match, and the loose read of songs costs 57% less. Searches of
  two common words cost 7 to 17 times more, and it needs a migration. A search could choose between the two indexes.

## Limits

- The catalog is made up. Its words share letter groups in other proportions than real titles do, so the gain on the live
  catalog will differ.
- The database fits in memory here. On the live one a read from disk also costs time, which this does not measure.
- Both versions ran without parallel workers and without JIT.
- With edition titles, the slowest searches have only tags, such as `artist:` or `album:`. In both versions they read every
  edition title, which takes nearly all of their 8,700 to 9,900 million instructions. Long searches gain nothing.
- The 300 editions that search keeps come in no set order, so the old version can give two answers to one search
  ([#3306](https://github.com/TogetherWeOwn/nntunev2/issues/3306)). The lab sets `synchronize_seqscans = off`, which
  makes every version read the same 300. Without it, three runs of the old version gave three answers to `me track:peel`.
- A search such as `go year:1990-1999`, with two letters and a tag, still reads every row. These are the worst ones left.
- 338 of the 616 searches cost slightly more, by 7 million instructions on average and 70 million at most. With edition
  titles, 378 do, by 5 million on average and 72 million at most.
