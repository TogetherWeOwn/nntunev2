# Catalog search latency

Goal: make the slowest 1% of catalog searches 10 times faster without changing one ranking.

Result: the slowest 1% is 4.3 times cheaper and every answer is identical. The goal of 10 is missed.

| 616 searches, database instructions in millions | before | after | gain |
| --- | ---: | ---: | ---: |
| half of the searches take at most | 463 | 389 | 1.2x |
| 95% take at most | 3,708 | 1,881 | 2.0x |
| **99% take at most** | **11,956** | **2,789** | **4.3x** |
| the worst one | 25,403 | 5,314 | 4.8x |

Both versions returned the same 30,805 rows (9,705 songs) in the same order, with every field equal, in each of five runs.

Time on a shared server moves with its load, so the table counts instructions, which repeat within 0.1%. Over five
alternating runs, 99% of searches used at most this much database time:

- **Before:** 777 ms in the middle run, 560 to 1,036 ms across the runs.
- **After:** 176 ms in the middle run, 165 to 287 ms across the runs.

For half of the searches the runs of the two versions overlap, so the time shows no clear gain there.
[`results.txt`](results.txt) has the rest, also by kind of search.

## Run it

You need PostgreSQL 18, Rust, Python 3.11 with `psycopg`, and `sudo` for the instruction counter. The database takes
4 GB and the build 1 GB.

```sh
tests/experiment-3/lab.sh up /tmp/search-lab
tests/experiment-3/replay.sh build /tmp/search-replay fe2c4b0978
tests/experiment-3/replay.sh run /tmp/search-replay 5
tests/experiment-3/lab.sh drop /tmp/search-lab
```

- `lab.sh` starts a private PostgreSQL and fills it with `catalog.py`'s made-up catalog: 375,714 artists, 699,629 albums
  and 1,482,736 songs that search can find, close to the live counts. The same seed gives the same rows.
- `queries.py` makes the 616 searches: two letters up to eight words, repeated common words, titles and artists in either
  order, half typed and misspelled ones, other scripts, punctuation, and every tag.
- `replay.sh` compiles `replay.rs` into two copies of the API. It runs each search through the real `search_mirror`, one at
  a time, and alternates the copies. It fails when any answer differs.

The API reads more when the mirror has edition titles. To compare that too, use a small second catalog:

```sh
export LAB_PORT=54184
tests/experiment-3/lab.sh up /tmp/search-editions 0.05
psql -h 127.0.0.1 -p 54184 -U postgres nntune_ci -f tests/experiment-3/editions.sql
tests/experiment-3/replay.sh run /tmp/search-replay 1
```

It returned the same 19,217 rows from both versions.

## What was slow

1. **A tag read the whole catalog.** `artist:`, `album:`, and `track:` compared a text built for each row, so no index could
   answer them. They now compare the stored text, which has one.
2. **Rows that could not reach the page were still compared and scored.** A score is a similarity of at most 1, a bonus for
   the start of the title, and a part for the release count. Once a page of rows is known, a row with too few releases cannot
   enter it. Search now drops such rows first.
3. **Long searches ran twice.** Search reads close matches first, and reads loose ones when those do not fill the page. A
   search of five words or more nearly always needed both. It now reads the loose ones first. If they do not fill the page,
   the close ones cannot either, and one read is enough.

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
- With edition titles on, search keeps 300 edition matches in no set order. A search of five words or more could differ only
  if more than 300 editions hold every word and belong to fewer than 25 songs. None of the searches here did.
- A search such as `go year:1990-1999`, with two letters and a tag, still reads every row. These are the worst ones left.
- 338 of the 616 searches cost slightly more, by 7 million instructions on average and 70 million at most.
