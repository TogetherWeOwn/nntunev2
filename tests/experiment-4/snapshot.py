#!/usr/bin/env python3
"""Write a made-up core dump in the MusicBrainz COPY format, the same bytes every time.

Row counts are fractions of the full mirror. The full counts are estimates from the
relation sizes in docs/ops/mb-mirror-disk.md (a uuid key takes about 46 bytes a row).
--entities scales artists, releases, recordings and tracks. --urls scales URLs and
their links, so a dump can carry the full number of URLs and still be small.
"""

import argparse
import multiprocessing
import random
import sys
from pathlib import Path

ETL = Path(__file__).resolve().parents[2] / "containers/mb-import"
sys.path.insert(0, str(ETL))
import etl
import stream_extract

FULL = {"artist": 2_800_000, "release_group": 4_100_000, "release": 5_500_000, "recording": 36_800_000,
        "track": 60_000_000, "isrc": 7_100_000, "work": 2_400_000, "label": 300_000,
        "url": 4_060_000, "artist_url": 2_000_000, "recording_url": 3_000_000}
TS = "2026-12-01 00:00:00+00"
WORDS = ("Night Café Söng Río 夜 Love River Blue Дом Echo Light Über Stone Fire Moon Glass Paper Wild "
         "Slow Static Tab\\tbed Back\\\\slash Oct\\303\\251 Hex\\x41").split()
ARTIST_URL_TYPES = [t for t, (family, _) in etl.ALLOWLISTED_LINKS.items() if family == "artist-url"]
KEPT_LINKS = 400          # link ids below this belong to allowlisted types
OTHER_LINK = 900          # one link of a type the import drops
FIRST_RELATION_LINK = 1000


def gid(rng, upper=False):
    raw = f"{rng.getrandbits(128):032x}"
    text = f"{raw[:8]}-{raw[8:12]}-{raw[12:16]}-{raw[16:20]}-{raw[20:]}"
    return text.upper() if upper else text


def name(rng):
    return " ".join(rng.choices(WORDS, k=rng.randint(1, 4))) + f" {rng.randrange(100000)}"


def fill(table, values):
    """Place values by 1-based position; every other field is NULL."""
    row = ["\\N"] * etl.FIELD_COUNTS[table]
    for position, item in values.items():
        row[position - 1] = str(item)
    return "\t".join(row) + "\n"


def url_id(index):
    return index * 5 + 3   # real ids have gaps, so the largest id is well above the row count


def date(rng):
    year = rng.randint(1950, 2026) if rng.random() < .9 else "\\N"
    return year, rng.randint(1, 12), rng.randint(1, 28)


def relation(table, index, link, entity0, entity1):
    return f"{index + 1}\t{link}\t{entity0}\t{entity1}\t0\t{TS}\t0\t\t\n"


def alias(table, rng, index, entity):
    return fill(table, {1: index + 1, 2: entity, 3: name(rng), 4: rng.choice(["en", "ja", "\\N"]),
                        8: name(rng), 15: rng.choice("tf")})


def rows(table, n):
    """Yield the lines of one table. n holds the row count of every entity."""
    rng = random.Random(table)
    pick = lambda entity: rng.randrange(n[entity]) + 1
    if table == "artist_type":
        yield from (fill(table, {1: i, 2: t}) for i, t in enumerate(("Person", "Group", "Orchestra"), 1))
    elif table == "area":
        yield from (fill(table, {1: i, 2: gid(rng), 3: f"Area {i}"}) for i in range(1, 251))
    elif table == "iso_3166_1":
        # Area 200 has a code the validator rejects, so its artists and their releases reach the dead letters.
        yield from (f"{i}\t{'usa' if i == 200 else chr(65 + i // 26) + chr(65 + i % 26)}\n" for i in range(1, 201))
    elif table == "artist":
        for i in range(1, n["artist"] + 1):
            begin = date(rng) if rng.random() < .3 else ("\\N",) * 3
            yield fill(table, {1: i, 2: gid(rng), 3: name(rng), 4: name(rng), **dict(zip((5, 6, 7), begin)),
                               11: rng.choice(["1", "2", "3", "\\N"]), 17: "f",
                               12: rng.randint(1, 250) if rng.random() < .6 else "\\N"})
    elif table == "artist_credit_name":
        for credit in range(1, n["credit"] + 1):
            for position in range(1 + (credit % 5 == 0) + (credit % 20 == 0)):
                yield f"{credit}\t{position}\t{pick('artist')}\t{name(rng)}\t & \n"
    elif table == "release_group_primary_type":
        yield from (fill(table, {1: i, 2: t}) for i, t in enumerate(("Album", "Single", "EP", "Other"), 1))
    elif table == "release_group":
        for i in range(1, n[table] + 1):
            yield fill(table, {1: i, 2: gid(rng), 3: name(rng), 4: pick("credit"), 5: rng.choice("1234") if i % 9 else "\\N"})
    elif table == "release":
        for i in range(1, n[table] + 1):
            yield fill(table, {1: i, 2: gid(rng, i % 50 == 0), 3: name(rng), 4: pick("credit"), 5: pick("release_group")})
    elif table == "release_country":
        for i in range(1, n["release"] + 1):
            for country in rng.sample(range(1, 200), rng.choice((0, 1, 1, 1, 3))):
                yield "\t".join(map(str, (i, country, *date(rng)))) + "\n"
    elif table == "release_unknown_country":
        yield from ("\t".join(map(str, (i, *date(rng)))) + "\n" for i in range(1, n["release"] + 1, 7))
    elif table == "medium":
        for i in range(1, n[table] + 1):
            first = i <= n["release"]
            yield fill(table, {1: i, 2: i if first else i - n["release"], 3: 1 if first else 2, 9: gid(rng)})
    elif table == "recording":
        for i in range(1, n[table] + 1):
            length = -5 if i % 9001 == 0 else rng.randint(1000, 900000) if i % 11 else "\\N"
            yield fill(table, {1: i, 2: gid(rng, i % 50 == 0), 3: name(rng), 4: pick("credit"), 5: length})
    elif table == "track":
        for i in range(1, n[table] + 1):
            medium, position = (i - 1) % n["medium"] + 1, (i - 1) // n["medium"] + 1
            yield fill(table, {1: i, 2: gid(rng), 3: pick("recording"), 4: medium,
                               5: -position if i % 20011 == 0 else position, 6: position, 7: name(rng)})
    elif table == "isrc":
        for i in range(1, n[table] + 1):
            code = "BAD" if i % 5003 == 0 else f"{rng.choice(('us', 'GB', 'JP'))}ABC{rng.randrange(10**7):07}"
            recording = pick("recording")
            yield f"{i}\t{recording}\t{code}\t0\t{TS}\n"
            if i % 100 == 0:
                yield f"{n[table] + i}\t{recording}\t{code.upper()}\t0\t{TS}\n"
    elif table in ("recording_gid_redirect", "artist_gid_redirect"):
        entity = table.split("_")[0]
        yield from (f"{gid(rng)}\t{pick(entity)}\t{TS}\n" for _ in range(n[entity] // 50 + 1))
    elif table in ("work_type", "label_type"):
        yield fill(table, {1: 1, 2: "Song"})
    elif table == "work":
        for i in range(1, n[table] + 1):
            yield fill(table, {1: i, 2: gid(rng), 3: name(rng), 4: "1" if i % 2 else "\\N"})
    elif table == "label":
        for i in range(1, n[table] + 1):
            yield fill(table, {1: i, 2: gid(rng), 3: name(rng), 10: i, 11: "1"})
    elif table == "release_label":
        for i in range(1, n["release"] // 2 + 1):
            yield f"{i}\t{pick('release')}\t{pick('label')}\tCAT-{i}\t{TS}\n"
    elif table.endswith("_alias"):
        entity = table.removesuffix("_alias")
        yield from (alias(table, rng, i, pick(entity)) for i in range(n[entity] // 20 + 1))
    elif table == "link_type":
        for i, (key, (family, label)) in enumerate(etl.ALLOWLISTED_LINKS.items(), 1):
            first, second = family.split("-")
            yield fill(table, {1: i, 4: key, 5: first, 6: second, 7: label, 13: "f"})
        extra = [("artist", "url", "social network"), ("recording", "url", "purchase for download")]
        extra += [(*pair, "performance") for pair in etl.ENTITY_RELATIONS]
        for i, (first, second, label) in enumerate(extra, 21):
            yield fill(table, {1: i, 4: gid(rng), 5: first, 6: second, 7: label, 13: "f"})
    elif table == "link_attribute_type":
        yield fill(table, {1: 1, 5: etl.VIDEO_ATTR_GID, 6: "video"})
        yield fill(table, {1: 2, 5: gid(rng), 6: "guitar"})
    elif table == "link":
        for i in range(1, KEPT_LINKS):
            yield fill(table, {1: i, 2: (i - 1) % 8 + 1, 11: "f"})
        yield fill(table, {1: OTHER_LINK, 2: 21, 11: "f"})
        yield fill(table, {1: OTHER_LINK + 1, 2: 22, 11: "f"})
        for i in range(n["relation_link"]):
            yield fill(table, {1: FIRST_RELATION_LINK + i, 2: 23 + i % 4, 11: "f"})
    elif table == "link_attribute":
        yield from (f"{i}\t1\t{TS}\n" for i in range(1, KEPT_LINKS) if i // 8 % 2)
        yield from (f"{FIRST_RELATION_LINK + i}\t2\t{TS}\n" for i in range(0, n["relation_link"], 3))
    elif table == "url":
        for i in range(n[table] + n[table] // 4):
            yield f"{url_id(i)}\t{gid(rng)}\thttps://music.example/{rng.getrandbits(64):016x}/{i}\t0\t{TS}\n"
    elif table in ("l_artist_url", "l_recording_url"):
        entity = table.split("_")[1]
        total = n[f"{entity}_url"]
        types = [i for i, (family, _) in enumerate(etl.ALLOWLISTED_LINKS.values(), 1) if family == f"{entity}-url"]
        offset = 0 if entity == "recording" else n["url"] - total
        for i in range(total + total // 4):
            kept = i < total
            link = rng.choice(types) + 8 * rng.randrange(KEPT_LINKS // 8 - 1) if kept else OTHER_LINK + (entity == "recording")
            target = url_id((i + offset) % n["url"] if kept else n["url"] + rng.randrange(n["url"] // 4))
            yield relation(table, i, link, pick(entity), target)
    elif table == "l_recording_recording":
        for i in range(n["recording"] // 500 + 2):
            first, second = pick("recording"), pick("recording")
            yield relation(table, 2 * i, 8, first, second)
            if i % 4 == 0:
                yield relation(table, 2 * i + 1, 8, second, first)
    elif table.startswith("l_artist_") or table == "l_recording_work":
        _, source, target = table.split("_")
        family = etl.ENTITY_RELATIONS.index((source, target)) if (source, target) in etl.ENTITY_RELATIONS else None
        if family is not None:
            for i in range(n[target] // 4 + 1):
                link = FIRST_RELATION_LINK + family + 4 * rng.randrange(n["relation_link"] // 4)
                yield relation(table, i, link, pick(source), pick(target))


def write(job):
    table, counts, out = job
    with open(out / table, "w", encoding="utf-8", newline="") as target:
        target.writelines(rows(table, counts))
    return table


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("out", type=Path)
    parser.add_argument("--entities", type=float, default=1 / 400)
    parser.add_argument("--urls", type=float, default=1 / 400)
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    scale = lambda key: args.urls if "url" in key else args.entities
    counts = {key: max(40, round(total * scale(key))) for key, total in FULL.items()}
    counts["medium"] = counts["release"] + counts["release"] // 10
    counts["credit"] = counts["artist"] * 2
    counts["relation_link"] = max(8, round(500_000 * args.entities))
    # Empty tables are valid here; the ETL reads them and writes nothing.
    jobs = [(table, counts, args.out) for table in stream_extract.REQUIRED_TABLES]
    with multiprocessing.Pool(8) as pool:
        for _ in pool.imap_unordered(write, sorted(jobs, key=lambda job: job[0] not in ("url", "track", "recording"))):
            pass
    for file, text in (("TIMESTAMP", TS), ("SCHEMA_SEQUENCE", "31"), ("REPLICATION_SEQUENCE", "")):
        (args.out / file).write_text(text + "\n")
    size = sum(path.stat().st_size for path in args.out.iterdir())
    print(f"{args.out}: {size / 1e6:.0f} MB, " + ", ".join(f"{k}={v}" for k, v in counts.items()))


if __name__ == "__main__":
    main()
