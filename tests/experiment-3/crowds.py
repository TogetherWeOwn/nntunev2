"""Titles that fill the 300 edition matches a search reads, for edition titles (run editions.sql first).

`crowds.py load` adds 36 made-up phrases to the lab database. Each has a crowd of loose matches, which
hold every word with two more in the middle, and some close ones. Their number, their order on disk,
and the songs they belong to vary; genre, label, artist, album, and year tell the two kinds apart.
Without `load` it prints the searches: each phrase alone and with every tag that keeps only the close ones.
"""
import random
import sys
from datetime import UTC, datetime
from urllib.parse import urlencode

from catalog import COMMON, copy, key, psql

LONG = [w for w in COMMON if len(w) > 2 and w.isalpha()]


def crowds():
    rng = random.Random(11)
    for i in range(36):
        phrase = rng.sample(LONG, 5 + i % 2)
        while not 26 <= len(" ".join(phrase)) <= 40:
            phrase = rng.sample(LONG, 5 + i % 2)
        loose = rng.choice((100, 299, 300, 400, 900))
        sides = (("loose", " ".join(["live", *phrase[:2], "bonus", "reprise", *phrase[2:]]),
                  loose, min(loose, rng.choice((1, 10, 24, 40, 900))), "1980"),
                 ("close", " ".join(["live", *phrase]),
                  *[rng.choice((10, 24, 25, 40, 290, 320, 600))] * 2, str(datetime.now(UTC).year)))
        yield i, phrase, ("loose first", "close first", "mixed")[i % 3], sides


def load():
    for _, phrase, _, sides in crowds():
        alike = [float(psql(f"SELECT word_similarity('{' '.join(phrase)}', '{title}')")[0]) for _, title, *_ in sides]
        assert 0.6 <= alike[0] < 0.8 <= alike[1], (phrase, alike)
    rng = random.Random(12)
    rows: dict[str, list[tuple[str, ...]]] = {t: [] for t in ("artist", "genre", "artist_genre", "label", "release_group", "release", "release_label",
                            "recording", "track")}
    for kind in "loose", "close":
        rows["genre"].append((key("crowd genre", kind), f"zq{kind}"))
    for i, _, order, sides in crowds():
        tracks: list[tuple[str, ...]] = []
        for kind, title, releases, songs, year in sides:
            name = f"{kind}{i}"
            artist, label = key("crowd artist", name), key("crowd label", name)
            rows["artist"].append((artist, f"Zq{name}"))
            rows["artist_genre"].append((artist, key("crowd genre", kind)))
            rows["label"].append((label, f"Zq{name}"))
            group, left = "", 0
            for n in range(releases):
                # Search holds the songs of an album with five releases or more; more of them rank higher.
                if not left:
                    group, left = key("crowd group", f"{name}/{n}"), min(releases - n, rng.randrange(5, 60))
                    left += releases - n - left if releases - n - left < 5 else 0
                    rows["release_group"].append((group, f"Zq{name}", artist))
                left -= 1
                release, song = key("crowd release", f"{name}/{n}"), key("crowd song", f"{name}/{n % songs}")
                rows["release"].append((release, artist, f"Zq{name}", year, group))
                rows["release_label"].append((release, label))
                if n < songs:
                    rows["recording"].append((song, release, "Zq"))
                tracks.append((release, song, "1", "1", title))
        if order == "close first":
            tracks.reverse()
        elif order == "mixed":
            rng.shuffle(tracks)
        rows["track"] += tracks
    columns = {"release_group": " (mbid, name, artist_mbid)", "artist": " (mbid, name)", "label": " (mbid, name)",
               "genre": " (mbid, name)", "artist_genre": " (artist_mbid, genre_mbid)",
               "release": " (mbid, artist_mbid, title, year, release_group_mbid)",
               "release_label": " (release_mbid, label_mbid)", "recording": " (mbid, release_mbid, title)",
               "track": " (release_mbid, recording_mbid, medium_no, track_no, title)"}
    for table, held in rows.items():
        copy(f"mb_{table}{columns[table]}", held)
    psql("SELECT public.mb_refresh_search()")
    for table in "mb_track", "mb_release", "mb_search_artist", "mb_search_album", "mb_search_track":
        psql(f"VACUUM (ANALYZE) public.{table}")


def main():
    for i, phrase, *_ in crowds():
        text = " ".join(phrase)
        for n, (tag, value) in enumerate((
                ("no tag", ""), ("year", " year:2000-2099"), ("new", " tag:new"), ("genre", " genre:zqclose"),
                ("label", f" label:zqclose{i}"), ("artist", f" artist:zqclose{i}"), ("album", f" album:zqclose{i}"),
                ("track", f' track:"{phrase[1]} {phrase[2]}"'))):
            options: tuple[dict[str, str | int], ...] = ({"type": "track", "limit": 25}, {}, {"playable": 1})
            extra = options[(i + n) % 3]
            print(f"{tag}\t{urlencode({'q': text + value, **extra})}")


if __name__ == "__main__":
    load() if sys.argv[1:] == ["load"] else main()
