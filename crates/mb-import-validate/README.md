# mb-import-validate

Curated mbdump TSV row validator for the mb-import container job. Per
physical dump line it decides whether the line is safe to feed to Postgres
`COPY (FORMAT text)` plus the typed upsert, and if not, which poison reason
routes it to the dead-letter table. It never touches the database:
`containers/mb-import/import.sh` drives it as the `mb-validate` binary.

(Sources: driven by `import.sh`
`containers/mb-import/import.sh:26,104,425`.)

Container-job prose (chunking, cursor, upsert, prune, resume) lives with the
job itself.

## Offline release credits

`release_credits::lookup` reads up to 1 MiB of uncompressed curated
`mbdump-release_credit.tsv` bytes using the same COPY field decoder as the
importer. It does not add an importer table, an HTTP route, or a backend.
An empty result describes this artifact only. The integration test reads the
synthetic golden artifact from [the merged producer](https://github.com/TogetherWeOwn/nntunev2/pull/1476).

Alias lookup and ranked search, and typed relation traversal (including
recording-to-work), still need separate read contracts and fixture coverage.

## Curated column contracts

Each curated TSV carries exactly these columns, in dump order; anything else
is `column_count` poison. The field counts are enforced per table.

| Table (`--table`) | Columns | Fields |
|---|---|---|
| `artist` | mbid, name, sort_name, type, country, updated_at | 6 |
| `release_group` | mbid, name, artist_mbid, type, updated_at | 5 |
| `release` | mbid, artist_mbid, title, release_type, year, caa_url, release_group_mbid, updated_at | 8 |
| `recording` | mbid, release_mbid, title, track_no, duration_ms, updated_at | 6 |
| `track` | release_mbid, recording_mbid, medium_no, track_no, title, updated_at | 6 |
| `url` | mbid, url, updated_at | 3 |
| `artist_url` | artist_mbid, url_mbid, link_name, updated_at | 4 |
| `recording_url` | recording_mbid, url_mbid, link_name, is_video, updated_at | 5 |
| `recording_music_video` | recording_a_mbid, recording_b_mbid, updated_at | 3 |
| `recording_isrc` | recording_mbid, isrc, updated_at | 3 |
| `recording_artist` | recording_mbid, position, artist_mbid, updated_at | 4 |
| `recording_redirect` | old_mbid, recording_mbid, updated_at | 3 |
| `artist_redirect` | old_mbid, artist_mbid, updated_at | 3 |

(Sources: field counts `src/lib.rs:38-53`;
job-side input contract `containers/mb-import/import.sh:46-64` and per-table
columns `containers/mb-import/import.sh:155-223`.)

Per-column kinds (`src/lib.rs:104-180`): `artist` is uuid/not-null,
text/not-null, text/not-null, text/nullable, country/nullable,
timestamp/not-null; `release_group` is uuid/not-null, text/not-null,
uuid/nullable, text/nullable, timestamp/not-null; `release` is
uuid/not-null, uuid/nullable, text/not-null, text/nullable,
smallint/nullable, text/nullable, uuid/nullable, timestamp/not-null;
`recording` is uuid/not-null, uuid/nullable, text/not-null,
smallint/nullable, duration/nullable, timestamp/not-null; `track` is
uuid/not-null, uuid/not-null, position/not-null, position/not-null,
text/nullable, timestamp/not-null. Every column of the other tables is
not-null: `*_mbid` and `mbid` are uuid, `url` and `link_name` text,
`is_video` bool, `isrc` isrc, `position` position and `updated_at`
timestamp.

## What makes a line poison

`validate_line(table, line_no, raw)` returns the normalized line on success
or `(reason, line_no)` for the dead-letter table on failure
(`src/lib.rs:94-189`). Checks run in this order per field: verbatim `\N`
gate, COPY-escape decode, empty-value rule, then the per-kind shape check
on the decoded value (`src/lib.rs:235-320`).

- **Shape:** wrong field count is `column_count`; an empty line is
  `empty_line` (`src/lib.rs:96-102`). Typed columns validate their
  COPY-decoded value: UUIDs must decode to lowercase-or-uppercase hex
  `8-4-4-4-12` with no braces or `urn:` (`bad_uuid`; see
  `src/lib.rs:409-419`). Smallints must decode to an `i16` (`bad_int`,
  `src/lib.rs:275-276`); durations to a non-negative `i32`
  (`negative_duration`, `src/lib.rs:305-308`); medium/track positions to a
  non-negative `i16` (`negative_position`, `src/lib.rs:311-313`).
  Timestamps must decode to `YYYY-MM-DD`, optionally followed by `T` or
  space plus `HH:MM:SS[.f{1,6}]`; `Z`/`z` may follow either form, while a
  `±hh`, `±hhmm` or `±hh:mm` offset (hours ≤ 15, minutes ≤ 59) is accepted
  only after a time — `HH:MM` without seconds, a date-only value with a
  numeric offset, and >6 fractional digits are `bad_timestamp`. Impossible
  months/days and leap-day on non-leap years are also rejected
  (`is_timestamp`, `src/lib.rs:436-456`; seconds required
  `src/lib.rs:538-541`; numeric zone only after a time
  `src/lib.rs:467-471`). Country must decode to
  exactly 2 chars (`bad_country`, `src/lib.rs:288-291`): `\x55S` is `US`,
  while the two-byte spelling `\t` is one character and poison.
- **Escapes:** one bounded decoder validates and decodes every field:
  only the documented COPY text escapes may follow a backslash (`\\`,
  `\b \f \n \r \t \v`, octal `\` + 1-3 octal digits, hex `\x` + 1-2 hex
  digits); anything else — including `\q`, `\o`, `\u`, a bare `\x`,
  `\8`/`\9`, out-of-range `\400`, NUL-producing and non-UTF8-decoding
  sequences, or a raw CR or LF inside a field — is `bad_escape`
  (`src/lib.rs:331-390`). Deliberately stricter than COPY, which would load
  unknown escapes mangled instead of refusing them.
- **NULL discipline:** a literal `\N` in a NOT NULL column is
  `null_in_not_null` poison (it would load as NULL and violate the
  constraint inside the chunk transaction); in a nullable column it passes
  through as the NULL marker (`src/lib.rs:244-249`). The gate sees the raw
  token only: an ENCODED backslash-N (e.g. `\134N`) is data, never NULL.
  An empty NOT NULL
  timestamp/uuid/numeric is `bad_timestamp` / `bad_uuid` / `bad_int`
  (an empty value would be rejected by COPY into the typed staging table
  — `""` fails for timestamptz and numerics — and abort the chunk
  transaction; the staging table carries no column defaults
  (`CREATE TEMP TABLE stage (LIKE mb_${table})`,
  `containers/mb-import/import.sh:575`), so no `now()` stamping occurs);
  an empty NOT NULL text column
  passes through as `""` (`src/lib.rs:251-265`).

Poison reason strings are lowercase snake_case with no tabs and are copied
verbatim into the dead-letter table (`src/lib.rs:76-92`):
`column_count`, `empty_line`, `bad_uuid`, `bad_int`, `bad_timestamp`,
`bad_escape`, `null_in_not_null`, `bad_country`, `negative_duration`,
`negative_position`, `bad_isrc`, `bad_bool`, `invalid_encoding`,
`bad_line_number`, `bad_video_pair`. `invalid_encoding` is produced only
by the binary for non-UTF8 input bytes (`src/main.rs:109-124`); the
`fk_missing_*` reasons are produced only by `import.sh`'s orphan split, not
by this crate (`containers/mb-import/import.sh:474-549`).

## Normalization and `line_no` (`\N` + append rule, pinned to source)

- **`\N` normalization:** an empty value in a **nullable** column of any
  kind normalizes to the COPY null marker `\N` (`src/lib.rs:264`); a
  literal `\N` already in a nullable column stays `\N`
  (`src/lib.rs:244-249`).
- **Typed canonicalization:** every spelling of one typed value emits one
  canonical COPY-safe form, so encoded/literal aliases load the same key:
  UUIDs emit lowercase (`src/lib.rs:267-273`); smallints, durations and
  positions emit plain integers (`+001`, `0002`, `\x31` all emit `1`;
  `src/lib.rs:274-277,304-313`); timestamps emit their decoded
  value, which a validated timestamp keeps COPY-safe
  (`src/lib.rs:278-284`); countries emit their decoded value re-escaped
  for COPY (`\x55S` emits `US`, a decoded tab emits `\t`, a decoded
  backslash-N emits `\\N` and never becomes NULL;
  `src/lib.rs:285-291`, escaper `src/lib.rs:392-407`).
- **Text pass-through:** text columns keep the original token
  byte-equal (`src/lib.rs:318`); Postgres decodes COPY text escapes on
  import, so the stored value is the decoded meaning of the dump's
  encoded bytes (`src/lib.rs:314-317`). Poison rows always keep the exact
  original dump bytes, never normalized values.
- **`line_no` append:** the 1-based line number in the whole dump file —
  chunk offset added by the caller — is appended as the final column, and
  the loader COPYs it into `line_no` (`src/lib.rs:187`).
  The binary computes it as `--line-offset + index + 1`
  (`src/main.rs:107-108`).

`escape_poison_field` escapes a poison raw line (`reason \t line_no \t
raw`) so it round-trips through COPY text: backslash first, then tab/CR/LF
and NUL (`src/lib.rs:191-204`).

## Supported input contract

Short version of the sections above, for dump producers:

| Input spelling | Typed meaning | Emitted to COPY |
|---|---|---|
| Literal canonical (`US`, `2024`, `1`, lowercase UUID, `2024-02-29 12:34:56+00:00`) | as written | byte-equal |
| Supported COPY escapes in a typed field (`\141`, `\x55`, `\303\251`, `\040`, `\t`, `\\`) | decoded value | canonical re-escaped form |
| Uppercase UUID, padded/signed integers (`+001`, `0002`) | same value | lowercase UUID / plain integer |
| Empty or `\N` in a nullable column | NULL | `\N` |
| Decoded backslash-N in a typed field (`\134N`) | two data chars | `\\N` (never NULL) |

Refused, always: malformed/unsupported escapes (`\q`, `\o`, `\u`,
bare `\x`, `\8`), out-of-range octal (`\400`), NUL-producing and
non-UTF-8 decodings, raw CR/NUL, semantic failures on the decoded value
(overflow, negative duration/position, impossible dates) under the same
reason codes as their literal twins. Text columns accept the same escape
vocabulary but pass the token through untouched. The importer's
whole-file and per-chunk duplicate checks decode and canonicalize keys
the same way before comparing, so aliases cannot evade refusal
(`containers/mb-import/import.sh:231-389,449-473`).

## `mb-validate` binary role

Two modes; poison rows are expected data and never change the exit code
(`src/main.rs:157-167`).

- **Validate mode** (default):
  `mb-validate --table <table> --in <tsv>
  --valid-out <tsv> --poison-out <tsv> --line-offset <n>`
  (`src/main.rs:5-10,62-68`), where `<table>` is any name listed in the
  column contracts above. Writes normalized valid rows and
  `reason \t line_no \t escaped-raw` poison rows, then prints exactly
  `valid=<n> poison=<m>` (`src/main.rs:128-145,157`). `import.sh` parses
  that summary, recounts both files against it, and refuses on any
  disagreement (`containers/mb-import/import.sh:425-448`). Every output
  write and flush is checked: a short write (disk full, closed pipe) exits
  2 instead of printing counts the cursor would advance on
  (`src/main.rs:109-156`).
- **Plan mode:**
  `mb-validate --plan --completed <n> --total <n> --size <n>` prints the
  1-based inclusive chunk ranges still pending after the resume cursor, one
  `start-end` per line (`src/main.rs:33-60`, ranges
  `src/lib.rs:206-219,579-591`). `--size 0` is a usage error; a closed downstream
  (BrokenPipe) is a clean shutdown (`src/main.rs:37-60`).
- **Exit codes:** 0 success, 2 usage or I/O error (`src/main.rs:9,72`). A
  chunk whose line numbers exceed the database's `BIGINT` limit exits 2
  before either output is opened (`src/main.rs:90-93`). Any validator
  exit other than 0 keeps the cursor pinned
  (`containers/mb-import/import.sh:425-431`).
- **Line splitting:** input splits on LF only, matching how Postgres reads
  the same file; one trailing newline ends the last line and is not an
  extra empty line, while an empty file yields zero lines
  (`src/main.rs:82-88`). One trailing CR per line is stripped so CRLF
  dumps validate like the LF dumps COPY would read
  (`src/main.rs:125-126`).

## Checks

```sh
cargo test -p mb-import-validate
cargo clippy -p mb-import-validate --all-targets
python3 .github/scripts/docs_link_lint.py --root .
python3 .github/scripts/public_text_lint.py
```
