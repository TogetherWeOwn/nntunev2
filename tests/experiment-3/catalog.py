"""Load a made-up catalogue the size of the live search views into the lab database.

The import README gives the live sizes: 371k artists, 701k albums and 1.51M songs in the search
views. Every name is drawn from a fixed word list with a Zipf law and a seed per row, so each
run loads the same rows. SCALE shrinks everything for a quick check.
"""
import hashlib
import math
import random
import subprocess
import sys
from concurrent.futures import ProcessPoolExecutor

COMMON = (
    "the love of you me in a my to and i no night on live time it is for day life your be man heart blue down go with one "
    "home we dance girl black up world all baby away song this good little red sun don't rain out what never fire dream "
    "water light from big back moon let way like star new old white street city lost come summer blues now soul sky angel "
    "last house say river so wild take high eyes road too free sweet hold gone cold run stay again that alone wind at "
    "winter break heaven when hello remember only beautiful morning crazy sleep how young part woman death king devil sea "
    "intro outro theme prelude demo interlude session untitled christmas forever tonight waiting falling shadow silver "
    "golden electric rock roll funk house party lonely mother father children sunday friday paradise freedom power machine "
    "radio paper glass stone gold green ghost bird horse dog cat tree flower rose garden island ocean mountain desert snow "
    "storm thunder lightning north south east west left right first second third seven hundred thousand million zero").split()
SYLLABLES = ("ba be bo ca co cha da de di do el en er fa fi ga go ha in jo ka ke ki la le li lo ma me mi mo na ne ni no or "
             "pa pe ra re ri ro sa se sha si so sta ta te ti to tra va ve vi wa ya yo za é ö ñ x").split()
OTHER = ("夜 愛 東京 さくら ночь любовь москва サマー 사랑 밤 🔴 2000 1999 24/7 rock’n’roll anti‐hero can’t it's mr. u2 r.e.m. "
         "a$ap").split()
_rng = random.Random(7)
MADE_UP = ["".join(_rng.choice(SYLLABLES) for _ in range(_rng.choice((2, 2, 3, 3, 4)))) for _ in range(30000)]
WORDS = COMMON + [w for pair in zip(MADE_UP[:len(OTHER) * 40:40], OTHER) for w in pair] + MADE_UP
N = len(WORDS)
CHUNK = 20000


def words(rng: random.Random, n: int, flat: float):
    """n words. Word k has weight about 1/(k + 4); a `flat` under 1 favours rare words, as names do."""
    out: list[str] = []
    for _ in range(n):
        out.append(WORDS[min(N - 1, int(4 * math.pow(((N + 4) / 4), math.pow(rng.random(), flat)) - 4))].capitalize())
    return " ".join(out)


def key(kind: str, i: str | int):
    return hashlib.md5(f"{kind}{i}".encode()).hexdigest()


def artist_name(i: int):
    rng = random.Random(i * 10 + 1)
    u = rng.random()
    lead = "The " if u < 0.10 else "DJ " if u < 0.13 else ""
    return lead + words(rng, rng.choices((1, 2, 3), (25, 60, 15))[0], 0.55)


def copy(table: str, rows: list[tuple[str, ...]]):
    data = "\n".join("\t".join(row) for row in rows)
    subprocess.run(["psql", "-qX", "-v", "ON_ERROR_STOP=1", "-c", "SET session_replication_role = replica",
                    "-c", f"COPY public.{table} FROM STDIN"], input=data.encode(), check=True)


def artists(start: int, stop: int):
    copy("mb_artist (mbid, name, type, country)",
         [(key("artist", i), artist_name(i), "Person" if i % 5 < 3 else "Group", "US") for i in range(start, stop)])
    copy("mb_artist_genre", [(key("artist", i), key("genre", min(399, int(4 * math.pow(100, random.Random(i * 10 + 2).random()) - 4))))
                             for i in range(start, stop) if i % 2 == 0])


def groups(start: int, stop: int, n_artists: int, n_labels: int):
    group_rows: list[tuple[str, ...]] = []
    releases: list[tuple[str, ...]] = []
    labels: list[tuple[str, ...]] = []
    songs: list[tuple[str, ...]] = []
    tracks: list[tuple[str, ...]] = []
    for g in range(start, stop):
        rng = random.Random(g * 10 + 3)
        a = int((n_artists - 1) * (0.02 + 0.98 * rng.random()) ** 3)
        artist, group = key("artist", a), key("group", g)
        u = rng.random()
        size = (min(600, int(5 * math.pow((rng.random() + 1e-6), -0.45))) if u < 0.04
                else 2 + int(3 * rng.random() ** 2) if u < 0.35 else 1)
        u = rng.random()
        name = (artist_name(a) if u < 0.05 else "Greatest Hits" if u < 0.07
                else "Live at the " + words(rng, 1, 0.6) if u < 0.09
                else ("The " if u < 0.15 else "") + words(rng, 1 + int(math.pow(rng.random(), 1.3) * 5), 0.8))
        group_rows.append((group, name, artist, rng.choice(("Album", "Single", "EP"))))
        ids = [key("release", f"{g}/{n}") for n in range(size)]
        for release in ids:
            releases.append((release, artist, name, str(1955 + int(72 * math.pow(rng.random(), 0.5))), group))
            if rng.random() < 0.4:
                labels.append((release, key("label", min(n_labels - 1, int(4 * math.pow((n_labels / 4), rng.random()) - 4)))))
        if size < 5:
            continue
        title = ""
        for k in range(6 + int(26 * rng.random())):
            if not (title and rng.random() < 0.17):
                title = ("The " if rng.random() < 0.07 else "") + words(rng, 1 + int(math.pow(rng.random(), 1.4) * 5), 0.8)
            u = rng.random()
            tail = (" (live)" if u < 0.05 else " (remix)" if u < 0.08 else " - Remastered 2011" if u < 0.10
                    else f" (feat. {words(rng, 2, 0.55)})" if u < 0.11 else "")
            song, home = key("song", f"{g}/{k}"), rng.randrange(size)
            songs.append((song, ids[home], title + tail, str(90000 + rng.randrange(300000))))
            tracks.append((ids[home], song, "1", str(k + 1), "\\N"))
            if rng.random() < 0.4:
                printed = words(rng, 2, 0.8) + " (Session)" if rng.random() < 0.1 else "\\N"
                tracks.append((ids[(home + 1) % size], song, "2", str(k + 1), printed))
    copy('mb_release_group (mbid, name, artist_mbid, "type")', group_rows)
    copy("mb_release (mbid, artist_mbid, title, year, release_group_mbid)", releases)
    copy("mb_release_label (release_mbid, label_mbid)", labels)
    copy("mb_recording (mbid, release_mbid, title, duration_ms)", songs)
    copy("mb_track (release_mbid, recording_mbid, medium_no, track_no, title)", tracks)


def psql(sql: str):
    done = subprocess.run(["psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-c", "SET maintenance_work_mem = '512MB'", "-c", sql],
                          check=True, capture_output=True, text=True)
    return done.stdout.splitlines()


def main(scale: float):
    n_artists, n_groups, n_labels = int(1_200_000 * scale), int(2_000_000 * scale), max(50, int(40_000 * scale))
    indexes = psql("""SELECT pg_get_indexdef(i.indexrelid) FROM pg_index i JOIN pg_class c ON c.oid = i.indrelid
                      WHERE c.relkind = 'r' AND c.relnamespace = 'public'::regnamespace
                        AND NOT EXISTS (SELECT FROM pg_constraint k WHERE k.conindid = i.indexrelid)""")
    psql("""DO $$ DECLARE x regclass; BEGIN
              FOR x IN SELECT i.indexrelid FROM pg_index i JOIN pg_class c ON c.oid = i.indrelid
                       WHERE c.relkind = 'r' AND c.relnamespace = 'public'::regnamespace
                         AND NOT EXISTS (SELECT FROM pg_constraint k WHERE k.conindid = i.indexrelid) LOOP
                EXECUTE 'DROP INDEX ' || x; END LOOP; END $$""")
    copy("mb_genre", [(key("genre", i), f"{WORDS[i]}{' rock' if i % 3 == 0 else ''} {i}".removesuffix(f" {i}") if i < 200
                       else f"{WORDS[i]} {i}") for i in range(400) if WORDS.index(WORDS[i]) == i])
    copy("mb_label", [(key("label", i), words(random.Random(i * 10 + 4), 2, 0.7) + " Records") for i in range(n_labels)])
    with ProcessPoolExecutor(8) as pool:
        jobs = [pool.submit(artists, i, min(n_artists, i + CHUNK)) for i in range(0, n_artists, CHUNK)]
        jobs += [pool.submit(groups, g, min(n_groups, g + CHUNK), n_artists, n_labels) for g in range(0, n_groups, CHUNK)]
        for job in jobs:
            job.result()
    titles = psql("SELECT mbid FROM public.mb_recording WHERE title = '🔴' ORDER BY mbid LIMIT 140")
    copy("mb_recording_display_title", [(t, words(random.Random(i), 2, 0.8)) for i, t in enumerate(titles)])
    psql("""INSERT INTO public.mb_cc0_refresh_state (singleton, sequence, schema_sequence, snapshot_sha256, published_at)
            VALUES (true, 1, 31, repeat('a', 64), '2026-12-01')""")
    with ProcessPoolExecutor(6) as pool:
        list(pool.map(psql, indexes))
    with ProcessPoolExecutor(4) as pool:
        list(pool.map(psql, [f"VACUUM (ANALYZE) public.{t}" for t in (
            "mb_artist", "mb_release_group", "mb_release", "mb_recording", "mb_track", "mb_artist_genre", "mb_genre",
            "mb_label", "mb_release_label", "mb_recording_display_title", "mb_cc0_refresh_state")]))
    psql("SELECT public.mb_refresh_search()")
    views = ("mb_search_artist", "mb_search_album", "mb_search_track", "mb_search_album_pair")
    for view in views:
        psql(f"VACUUM (ANALYZE) public.{view}")
        print(view, *psql(f"SELECT count(*), pg_size_pretty(pg_total_relation_size('public.{view}')), "
                          f"bit_xor(hashtextextended(v::text, 0)) FROM public.{view} v"))


if __name__ == "__main__":
    main(float(sys.argv[1]) if len(sys.argv) > 1 else 1)
