"""Print the replayed searches, one `class<TAB>raw query string` per line: the same list each time.

Names come from the made-up catalogue, so most searches have many equally good answers: one common
word, a few letters, a title that a hundred songs share.
"""
import random
from collections.abc import Iterator
from urllib.parse import urlencode

from catalog import COMMON, MADE_UP, OTHER, artist_name, words

rng = random.Random(2026)


def title(n: int | None = None):
    return words(rng, n or rng.choice((1, 2, 2, 3, 3, 4)), 0.8).lower()


def artist():
    return artist_name(int(1_200_000 * (0.02 + 0.98 * rng.random()) ** 3)).lower()


def typo(text: str):
    i = rng.randrange(1, len(text) - 1)
    return text[:i] + rng.choice(("", text[i + 1] + text[i], "e")) + text[i + rng.choice((1, 2)):]


def made() -> Iterator[tuple[str, str]]:
    yield from (("letters", w[:2]) for w in COMMON[:120:4])
    yield from (("letters", t) for w in COMMON[:40:2] for t in (w[:3], w + " ") if len(t.strip()) > 1)
    yield from (("letters", f"the {c}") for c in "abdlsw")
    yield from (("one word", w) for w in COMMON[1:180:3] if len(w) > 1)
    yield from (("one word", w) for w in MADE_UP[:30])
    yield from (("two words", f"{COMMON[a]} {COMMON[b]}") for a, b in (
        (rng.randrange(40), rng.randrange(60)) for _ in range(60)))
    for _ in range(50):
        yield "title", title()
        yield "artist", artist()
        yield "title artist", f"{title()} {artist()}"
        yield "artist title", f"{artist()} {title()}"
    for _ in range(40):
        yield "half typed", f"{title(2)} {artist()}"[:-2]
        yield "typo", typo(f"{title(2)} {artist()}")
    yield from (("punctuation", q) for q in (
        "don't", "don't stop", "rock'n'roll", "anti-hero", "can't", "it's", "mr. blue", "a$ap", "24/7", "r.e.m.", "(live)",
        "love (live)", "night - remastered 2011", "don’t you", "“love”"))
    yield from (("other script", q) for q in (*OTHER[:10], "夜 愛", "ночь любовь", "東京 night"))
    for _ in range(8):
        a, w = artist(), COMMON[rng.randrange(1, 60)]
        yield "tags", f'artist:"{a}"'
        yield "tags", f'artist:"{a}" track:{w}'
        yield "tags", f"{w} year:1990-1999"
        yield "tags", f"{w} tag:new"
        yield "tags", f"genre:{COMMON[rng.randrange(1, 60)]} {w}"
        yield "tags", f'album:"{title(1)}"'
        yield "tags", f'label:"{title(2)} records" {w}'
        yield "tags", f"track:{w} {title(1)}"
    yield from (("long", f"{title(4)} {title(3)}"[:100]) for _ in range(20))
    yield from (("nothing", q) for q in ("zzqx", "zzqx vvkp", "qqqqqqqq", "xq zw", "wwww eeee rrrr tttt", "0", "00 11"))


def main():
    for n, (kind, q) in enumerate(made()):
        if not 2 <= len(" ".join(q.split())) <= 100:
            continue
        options: tuple[dict[str, str | int], ...] = ({}, {}, {}, {"type": ("track", "album", "artist")[n // 5 % 3], "limit": 25}, {"playable": 1})
        extra = options[n % 5]
        print(f"{kind}\t{urlencode({'q': q, **extra})}")


if __name__ == "__main__":
    main()
