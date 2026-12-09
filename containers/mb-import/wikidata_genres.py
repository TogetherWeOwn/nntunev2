#!/usr/bin/env python3
"""Build `mbdump-artist_genre.tsv` from Wikidata P136 (genre), which is CC0.

Usage: python3 -I wikidata_genres.py <curated-dir> --cache-dir <dir> --out-dir <dir> [--limit N]

Reads the sidecars `mbdump-artist_wikidata.tsv` (artist MBID, Q-id),
`mbdump-genre_wikidata.tsv` (genre MBID, Q-id) and `mbdump-genre.tsv`
(genre MBID, name; extra columns are ignored), each as `.tsv` or `.tsv.gz`.
MusicBrainz's own artist-genre votes are CC BY-NC-SA and are never read.

Each artist's P136 values are mapped to an MB genre by Q-id; a value the genre
table lacks is mapped by its English label, compared case-folded and exact, to
the MB genre name. Anything else is dropped and counted in the report.

Wikidata answers are untrusted: only the distilled, shape-checked P136 Q-ids
and English labels are kept, in an append-only JSONL cache keyed by Q-id, so a
rerun costs no requests. The network is the only side effect and nothing is
written outside --cache-dir and --out-dir.
"""

import argparse
import gzip
import json
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from collections import Counter
from pathlib import Path

API = "https://www.wikidata.org/w/api.php"
USER_AGENT = "nntune-genre-sidecar/1.0 (https://github.com/TogetherWeOwn/nntunev2)"
BATCH = 50
MIN_INTERVAL = 0.5
MAX_ATTEMPTS = 6
BACKOFF_CAP = 60
RETRY_AFTER_CAP = 300
MAX_BODY = 16 << 20
TOP_UNMAPPED = 50

QID = re.compile(r"Q[1-9][0-9]*")
MBID = re.compile(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")
COPY_ESCAPE = re.compile(r"\\([\\tnr])")
COPY_UNESCAPED = {"\\": "\\", "t": "\t", "n": "\n", "r": "\r"}


class Throttled(Exception):
    """The server or network asked us to slow down and try again."""

    def __init__(self, retry_after=None):
        super().__init__("throttled")
        self.retry_after = retry_after


def urllib_transport(url):
    request = urllib.request.Request(url, headers={"User-Agent": USER_AGENT, "Accept": "application/json"})
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            body = response.read(MAX_BODY + 1)
    except urllib.error.HTTPError as error:
        if error.code in (429, 503):
            raise Throttled(parse_retry_after(error.headers.get("Retry-After"))) from None
        raise RuntimeError(f"Wikidata answered HTTP {error.code}") from None
    except (urllib.error.URLError, TimeoutError, ConnectionError):
        raise Throttled() from None
    if len(body) > MAX_BODY:
        raise RuntimeError("Wikidata answer too large")
    return body


def parse_retry_after(value):
    if value is not None and value.strip().isascii() and value.strip().isdigit():
        return min(int(value), RETRY_AFTER_CAP)
    return None


class Client:
    """One request at a time, at most 1 / MIN_INTERVAL per second, with backoff."""

    def __init__(self, transport=urllib_transport, sleep=time.sleep, clock=time.monotonic):
        self.transport = transport
        self.sleep = sleep
        self.clock = clock
        self.requests = 0
        self.last_start = None

    def get(self, params):
        query = {**params, "action": "wbgetentities", "format": "json", "maxlag": "5"}
        url = API + "?" + urllib.parse.urlencode(query, safe="|")
        for attempt in range(MAX_ATTEMPTS):
            self.pace()
            self.requests += 1
            try:
                data = json.loads(self.transport(url))
                if not isinstance(data, dict):
                    raise Throttled()
                error = data.get("error")
                if isinstance(error, dict) and error.get("code") == "maxlag":
                    raise Throttled()
                if error is not None:
                    raise RuntimeError("Wikidata returned an API error")
                return data
            except (Throttled, ValueError) as caught:
                wait = getattr(caught, "retry_after", None) or min(BACKOFF_CAP, 2**attempt)
                if attempt + 1 < MAX_ATTEMPTS:
                    self.sleep(wait)
        raise RuntimeError(f"Wikidata still throttling after {MAX_ATTEMPTS} attempts")

    def pace(self):
        now = self.clock()
        if self.last_start is not None and now - self.last_start < MIN_INTERVAL:
            self.sleep(MIN_INTERVAL - (now - self.last_start))
            now = self.clock()
        self.last_start = now


def dig(value, *keys):
    for key in keys:
        if not isinstance(value, dict):
            return None
        value = value.get(key)
    return value


def entities_by_requested_id(data, ids):
    """Map each requested Q-id to its entity dict. A redirect answers under the requested id."""
    entities = data.get("entities")
    if not isinstance(entities, dict):
        raise RuntimeError("malformed Wikidata answer: no entities")
    wanted = set(ids)
    found = {}
    for key, entity in entities.items():
        if not isinstance(entity, dict) or "missing" in entity:
            continue
        origin = key if key in wanted else dig(entity, "redirects", "from")
        if origin in wanted:
            found[origin] = entity
    return found


def p136_values(entity):
    claims = dig(entity, "claims", "P136")
    values = set()
    for claim in claims if isinstance(claims, list) else []:
        if not isinstance(claim, dict) or claim.get("rank") == "deprecated":
            continue
        if dig(claim, "mainsnak", "snaktype") != "value":
            continue
        qid = dig(claim, "mainsnak", "datavalue", "value", "id")
        if isinstance(qid, str) and QID.fullmatch(qid):
            values.add(qid)
    return sorted(values)


def english_label(entity):
    label = dig(entity, "labels", "en", "value")
    return label if isinstance(label, str) and label.strip() else None


class Cache:
    """Append-only JSONL of `{"id": Q, "v": value}`; the last line for an id wins."""

    def __init__(self, path):
        self.path = path
        self.items = {}
        if path.exists():
            for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
                try:
                    record = json.loads(line)
                except ValueError:
                    continue
                if isinstance(record, dict) and isinstance(record.get("id"), str) and QID.fullmatch(record["id"]):
                    self.items[record["id"]] = record.get("v")

    def missing(self, ids):
        return [qid for qid in ids if qid not in self.items]

    def put(self, items):
        with self.path.open("a", encoding="utf-8") as handle:
            for qid, value in items.items():
                handle.write(json.dumps({"id": qid, "v": value}, sort_keys=True) + "\n")
        self.items.update(items)


def fill(cache, client, ids, props, distil):
    todo = cache.missing(sorted(set(ids)))
    for start in range(0, len(todo), BATCH):
        batch = todo[start : start + BATCH]
        params = {"ids": "|".join(batch), "props": props}
        if props == "labels":
            params["languages"] = "en"
        found = entities_by_requested_id(client.get(params), batch)
        cache.put({qid: distil(found[qid]) if qid in found else None for qid in batch})


def open_sidecar(directory, name):
    plain = directory / f"mbdump-{name}.tsv"
    if plain.exists():
        return plain.open(encoding="utf-8", errors="replace", newline="")
    return gzip.open(directory / f"mbdump-{name}.tsv.gz", "rt", encoding="utf-8", errors="replace", newline="")


def read_pairs(directory, name):
    """Yield the first two COPY columns of each non-blank line; the caller validates them."""
    with open_sidecar(directory, name) as handle:
        for line in handle:
            line = line.rstrip("\n")
            if line:
                columns = line.split("\t")
                yield columns[0], columns[1] if len(columns) > 1 else ""


def copy_decode(text):
    return COPY_ESCAPE.sub(lambda match: COPY_UNESCAPED[match.group(1)], text)


def load_inputs(directory, limit):
    rejected = 0
    genre_names = {}
    for mbid, name in read_pairs(directory, "genre"):
        if MBID.fullmatch(mbid) and name:
            genre_names[mbid] = copy_decode(name)
        else:
            rejected += 1
    genres_by_qid = {}
    for mbid, qid in read_pairs(directory, "genre_wikidata"):
        if mbid in genre_names and QID.fullmatch(qid):
            genres_by_qid.setdefault(qid, set()).add(mbid)
        else:
            rejected += 1
    artist_qids = {}
    for mbid, qid in read_pairs(directory, "artist_wikidata"):
        if not (MBID.fullmatch(mbid) and QID.fullmatch(qid)):
            rejected += 1
        elif mbid in artist_qids or limit is None or len(artist_qids) < limit:
            artist_qids.setdefault(mbid, set()).add(qid)
    genres_by_name = {}
    for mbid, name in genre_names.items():
        genres_by_name.setdefault(name.casefold(), set()).add(mbid)
    return artist_qids, genres_by_qid, genres_by_name, rejected


def atomic_write(path, text):
    scratch = path.with_name(path.name + ".tmp")
    scratch.write_text(text, encoding="utf-8")
    scratch.replace(path)


def run(directory, cache_dir, out_dir, limit=None, client=None):
    started = time.monotonic()
    client = client or Client()
    cache_dir.mkdir(parents=True, exist_ok=True)
    out_dir.mkdir(parents=True, exist_ok=True)
    artist_qids, genres_by_qid, genres_by_name, rejected = load_inputs(directory, limit)
    claims = Cache(cache_dir / "claims.jsonl")
    labels = Cache(cache_dir / "labels.jsonl")

    fill(claims, client, [qid for qids in artist_qids.values() for qid in qids], "claims", p136_values)
    values_by_artist = {
        artist: sorted({value for qid in qids for value in claims.items.get(qid) or []})
        for artist, qids in artist_qids.items()
    }
    unmapped = {value for values in values_by_artist.values() for value in values if value not in genres_by_qid}
    fill(labels, client, unmapped, "labels", english_label)

    pairs = set()
    by_qid = by_label = 0
    dropped = Counter()
    for artist, values in values_by_artist.items():
        for value in values:
            label = labels.items.get(value)
            genres = genres_by_qid.get(value)
            if genres:
                by_qid += 1
            elif label and genres_by_name.get(label.casefold()):
                genres = genres_by_name[label.casefold()]
                by_label += 1
            else:
                dropped[value] += 1
                continue
            pairs.update((artist, genre) for genre in genres)

    atomic_write(out_dir / "mbdump-artist_genre.tsv", "".join(f"{a}\t{g}\n" for a, g in sorted(pairs)))
    top = sorted(dropped.items(), key=lambda item: (-item[1], labels.items.get(item[0]) or "", item[0]))
    report = {
        "artists_queried": len(artist_qids),
        "artists_with_p136": sum(1 for values in values_by_artist.values() if values),
        "artists_with_genre": len({artist for artist, _ in pairs}),
        "artist_genre_rows": len(pairs),
        "p136_values_mapped_by_qid": by_qid,
        "p136_values_mapped_by_label": by_label,
        "p136_values_unmapped": sum(dropped.values()),
        "unmapped_top_labels": [
            {"qid": qid, "label": labels.items.get(qid) or "", "artists": count} for qid, count in top[:TOP_UNMAPPED]
        ],
        "input_rows_rejected": rejected,
        "requests": client.requests,
        "elapsed_seconds": round(time.monotonic() - started, 1),
    }
    atomic_write(out_dir / "artist_genre.report.json", json.dumps(report, indent=2, sort_keys=True) + "\n")
    return report


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("curated_dir", type=Path, help="directory holding the ETL sidecars")
    parser.add_argument("--cache-dir", type=Path, required=True)
    parser.add_argument("--out-dir", type=Path, required=True)
    parser.add_argument("--limit", type=int, help="query only the first N artists (smoke runs)")
    args = parser.parse_args(argv)
    if args.limit is not None and args.limit < 1:
        parser.error("--limit must be at least 1")
    try:
        report = run(args.curated_dir, args.cache_dir, args.out_dir, args.limit)
    except (OSError, RuntimeError) as error:
        print(f"wikidata_genres: {error}", file=sys.stderr)
        return 1
    print(json.dumps({key: value for key, value in report.items() if key != "unmapped_top_labels"}, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
