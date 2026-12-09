#!/usr/bin/env python3
"""wikidata_genres.py with a fake transport; no network.

Run from the repository root: python3 -B containers/mb-import/tests/test_wikidata_genres.py
"""

import io
import json
import subprocess
import sys
import tempfile
import unittest
import urllib.error
import urllib.parse
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
import load_extras
import wikidata_genres as wg

ROCK, POP, HIPHOP = ("00000000-0000-4000-8000-00000000000%d" % n for n in (1, 2, 3))


def artist(n):
    return "a0000000-0000-4000-8000-%012d" % n


def claim(qid, **extra):
    return {"mainsnak": {"snaktype": "value", "datavalue": {"value": {"id": qid}}}, **extra}


def entity(qid, genres=(), label=None):
    body = {"id": qid, "claims": {"P136": [claim(g) for g in genres]} if genres else []}
    if label:
        body["labels"] = {"en": {"language": "en", "value": label}}
    return body


class FakeWikidata:
    """Answers wbgetentities from a dict of entities; `script` entries run first, one per call."""

    def __init__(self, entities, script=()):
        self.entities = entities
        self.script = list(script)
        self.calls = []

    def __call__(self, url):
        query = urllib.parse.parse_qs(urllib.parse.urlparse(url).query)
        self.calls.append(query)
        if self.script:
            step = self.script.pop(0)
            if isinstance(step, Exception):
                raise step
            if step is not None:
                return step
        found = {}
        for qid in query["ids"][0].split("|"):
            if qid.startswith("Q9"):
                found[qid] = {"id": qid, "missing": ""}
            else:
                found[qid] = self.entities.get(qid, entity(qid))
        return json.dumps({"entities": found, "success": 1}).encode()


class Sleeper:
    def __init__(self):
        self.now = 0.0
        self.sleeps = []

    def sleep(self, seconds):
        self.sleeps.append(seconds)
        self.now += seconds

    def clock(self):
        return self.now


class WikidataGenresTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        base = Path(self.tmp.name)
        self.curated, self.cache, self.out = base / "curated", base / "cache", base / "out"
        self.curated.mkdir()

    def write_inputs(self, artists, genres=None, genre_qids=None):
        genres = genres or {ROCK: "Rock", POP: "pop", HIPHOP: "hip hop"}
        genre_qids = genre_qids or {ROCK: "Q11399", POP: "Q37073", HIPHOP: "Q11401"}
        (self.curated / "mbdump-genre.tsv").write_text("".join(f"{m}\t{n}\t0\n" for m, n in genres.items()))
        (self.curated / "mbdump-genre_wikidata.tsv").write_text("".join(f"{m}\t{q}\n" for m, q in genre_qids.items()))
        (self.curated / "mbdump-artist_wikidata.tsv").write_text("".join(f"{m}\t{q}\n" for m, q in artists))

    def run_tool(self, fake, limit=None):
        sleeper = Sleeper()
        client = wg.Client(fake, sleep=sleeper.sleep, clock=sleeper.clock)
        report = wg.run(self.curated, self.cache, self.out, limit, client)
        self.sleeper = sleeper
        return report

    def output(self):
        return (self.out / "mbdump-artist_genre.tsv").read_text()

    def test_batches_of_fifty_and_polite_parameters(self):
        self.write_inputs([(artist(n), f"Q{1000 + n}") for n in range(120)])
        fake = FakeWikidata({})
        report = self.run_tool(fake)
        sizes = [len(call["ids"][0].split("|")) for call in fake.calls]
        self.assertEqual(sizes, [50, 50, 20])
        self.assertEqual(report["requests"], 3)
        for call in fake.calls:
            self.assertEqual(call["maxlag"], ["5"])
            self.assertEqual(call["props"], ["claims"])
        self.assertTrue(all(pause >= wg.MIN_INTERVAL - 1e-9 for pause in self.sleeper.sleeps))
        self.assertEqual(self.output(), "")

    def test_maps_by_qid_then_label_and_counts_the_rest(self):
        self.write_inputs(
            [(artist(1), "Q101"), (artist(2), "Q102"), (artist(3), "Q103")],
        )
        fake = FakeWikidata(
            {
                "Q101": entity("Q101", ["Q11399", "Q777", "Q888"]),
                "Q102": entity("Q102", ["Q777", "Q888"]),
                "Q103": entity("Q103", ["Q888"]),
                "Q777": entity("Q777", label="Hip Hop"),
                "Q888": entity("Q888", label="vaporwave"),
            }
        )
        report = self.run_tool(fake)
        self.assertEqual(
            self.output(),
            f"{artist(1)}\t{ROCK}\n{artist(1)}\t{HIPHOP}\n{artist(2)}\t{HIPHOP}\n",
        )
        # The loader must accept exactly what this tool writes.
        width = len(load_extras.SIDECARS["mb_artist_genre"][1].split())
        self.assertEqual(load_extras.scan(self.out / "mbdump-artist_genre.tsv", width)[1], 3)
        self.assertEqual(report["p136_values_mapped_by_qid"], 1)
        self.assertEqual(report["p136_values_mapped_by_label"], 2)
        self.assertEqual(report["p136_values_unmapped"], 3)
        self.assertEqual(report["unmapped_top_labels"][0], {"qid": "Q888", "label": "vaporwave", "artists": 3})
        label_calls = [call for call in fake.calls if call["props"] == ["labels"]]
        self.assertEqual(len(label_calls), 1)
        self.assertEqual(label_calls[0]["languages"], ["en"])
        saved = json.loads((self.out / "artist_genre.report.json").read_text())
        self.assertEqual(saved, report)

    def test_redirected_and_missing_entities(self):
        self.write_inputs([(artist(1), "Q101"), (artist(2), "Q902"), (artist(3), "Q103")])
        redirected = entity("Q555", ["Q37073"])
        redirected["redirects"] = {"from": "Q101", "to": "Q555"}
        fake = FakeWikidata({"Q101": redirected, "Q103": entity("Q103")})
        report = self.run_tool(fake)
        self.assertEqual(self.output(), f"{artist(1)}\t{POP}\n")
        self.assertEqual(report["artists_queried"], 3)
        self.assertEqual(report["artists_with_p136"], 1)

    def test_entity_answered_under_its_redirect_target_key(self):
        self.write_inputs([(artist(1), "Q101")])
        redirected = entity("Q555", ["Q37073"])
        redirected["redirects"] = {"from": "Q101", "to": "Q555"}
        data = json.dumps({"entities": {"Q555": redirected}}).encode()
        self.run_tool(FakeWikidata({}, script=[data]))
        self.assertEqual(self.output(), f"{artist(1)}\t{POP}\n")

    def test_throttling_backs_off_and_honours_retry_after(self):
        self.write_inputs([(artist(1), "Q101")])
        fake = FakeWikidata(
            {"Q101": entity("Q101", ["Q11399"])},
            script=[wg.Throttled(), wg.Throttled(7), json.dumps({"error": {"code": "maxlag"}}).encode()],
        )
        report = self.run_tool(fake)
        self.assertEqual(report["requests"], 4)
        self.assertEqual(self.sleeper.sleeps[:3], [1, 7, 4])
        self.assertEqual(self.output(), f"{artist(1)}\t{ROCK}\n")

    def test_gives_up_after_bounded_attempts_and_keeps_the_cache(self):
        self.write_inputs([(artist(n), f"Q{1000 + n}") for n in range(60)])
        fake = FakeWikidata({}, script=[None] + [wg.Throttled()] * wg.MAX_ATTEMPTS)
        with self.assertRaisesRegex(RuntimeError, "throttling"):
            self.run_tool(fake)
        self.assertEqual(len(fake.calls), 1 + wg.MAX_ATTEMPTS)
        self.assertEqual(len(wg.Cache(self.cache / "claims.jsonl").items), 50)
        self.assertFalse((self.out / "mbdump-artist_genre.tsv").exists())

    def test_rerun_from_cache_costs_no_requests_and_resumes_a_killed_run(self):
        self.write_inputs([(artist(n), f"Q{1000 + n}") for n in range(60)] + [(artist(99), "Q101")])
        entities = {"Q101": entity("Q101", ["Q777"]), "Q777": entity("Q777", label="pop")}
        with self.assertRaisesRegex(RuntimeError, "throttling"):
            self.run_tool(FakeWikidata(entities, script=[None] + [wg.Throttled()] * wg.MAX_ATTEMPTS))
        resumed = FakeWikidata(entities)
        first = self.run_tool(resumed)
        self.assertEqual(sorted(len(call["ids"][0].split("|")) for call in resumed.calls if call["props"] == ["claims"]), [11])
        again = FakeWikidata(entities)
        second = self.run_tool(again)
        self.assertEqual(again.calls, [])
        self.assertEqual(second["requests"], 0)
        self.assertEqual(first["artist_genre_rows"], second["artist_genre_rows"])
        self.assertEqual(self.output(), f"{artist(99)}\t{POP}\n")

    def test_output_is_sorted_deduplicated_and_newline_terminated(self):
        rows = [(artist(3), "Q103"), (artist(1), "Q101"), (artist(2), "Q101"), (artist(1), "Q101"), (artist(1), "Q104")]
        self.write_inputs(rows, genre_qids={ROCK: "Q11399", POP: "Q11399", HIPHOP: "Q11401"})
        fake = FakeWikidata(
            {
                "Q101": entity("Q101", ["Q11401", "Q11399"]),
                "Q103": entity("Q103", ["Q11399"]),
                "Q104": entity("Q104", ["Q11401"]),
            }
        )
        self.run_tool(fake)
        lines = self.output().split("\n")
        self.assertEqual(lines[-1], "")
        body = lines[:-1]
        self.assertEqual(body, sorted(set(body)))
        self.assertEqual(
            body,
            [f"{artist(1)}\t{g}" for g in (ROCK, POP, HIPHOP)]
            + [f"{artist(2)}\t{g}" for g in (ROCK, POP, HIPHOP)]
            + [f"{artist(3)}\t{g}" for g in (ROCK, POP)],
        )
        self.assertEqual(sorted(p.name for p in self.out.iterdir()), ["artist_genre.report.json", "mbdump-artist_genre.tsv"])

    def test_malformed_answers_and_input_are_dropped_not_trusted(self):
        bad = [(artist(1), "Q101"), ("not-a-uuid", "Q102"), (artist(3), "Q0"), (artist(4), "Q05"), (artist(5), "P136")]
        self.write_inputs(bad)
        hostile = {
            "id": "Q101",
            "claims": {
                "P136": [
                    claim("Q11399", rank="deprecated"),
                    claim("Q0"),
                    claim("Q01"),
                    claim("__import__('os')"),
                    {"mainsnak": {"snaktype": "somevalue"}},
                    {"mainsnak": {"snaktype": "value", "datavalue": {"value": "Q37073"}}},
                    {"mainsnak": None},
                    "junk",
                    claim("Q11401"),
                ]
            },
        }
        report = self.run_tool(FakeWikidata({"Q101": hostile}))
        self.assertEqual(self.output(), f"{artist(1)}\t{HIPHOP}\n")
        self.assertEqual(report["input_rows_rejected"], 4)
        self.assertEqual(report["p136_values_mapped_by_qid"], 1)

    def test_non_dict_claims_and_garbage_cache_lines_are_tolerated(self):
        self.write_inputs([(artist(1), "Q101"), (artist(2), "Q102")])
        self.cache.mkdir()
        (self.cache / "claims.jsonl").write_text('not json\n{"id": "Q102", "v": ["Q37073"]}\n{"id": "bad", "v": 1}\n[]\n')
        fake = FakeWikidata({"Q101": {"id": "Q101", "claims": "nope"}})
        self.run_tool(fake)
        self.assertEqual(len(fake.calls), 1)
        self.assertEqual(fake.calls[0]["ids"], ["Q101"])
        self.assertEqual(self.output(), f"{artist(2)}\t{POP}\n")

    def test_answer_without_entities_is_refused(self):
        self.write_inputs([(artist(1), "Q101")])
        with self.assertRaisesRegex(RuntimeError, "no entities"):
            self.run_tool(FakeWikidata({}, script=[b'{"entities": []}']))

    def test_limit_queries_only_the_first_artists(self):
        self.write_inputs([(artist(n), f"Q{1000 + n}") for n in range(10)])
        fake = FakeWikidata({})
        report = self.run_tool(fake, limit=3)
        self.assertEqual(report["artists_queried"], 3)
        self.assertEqual(fake.calls[0]["ids"][0].count("|"), 2)

    def test_gz_sidecars_are_read(self):
        import gzip

        self.write_inputs([(artist(1), "Q101")])
        plain = self.curated / "mbdump-genre.tsv"
        with gzip.open(self.curated / "mbdump-genre.tsv.gz", "wt") as handle:
            handle.write(plain.read_text())
        plain.unlink()
        self.run_tool(FakeWikidata({"Q101": entity("Q101", ["Q11399"])}))
        self.assertEqual(self.output(), f"{artist(1)}\t{ROCK}\n")

    def test_http_errors_become_throttling_only_when_retryable(self):
        def fail(code, retry_after=None):
            headers = {"Retry-After": retry_after} if retry_after else {}
            return urllib.error.HTTPError("u", code, "m", headers, io.BytesIO())

        with patch("urllib.request.urlopen", side_effect=fail(429, "12")):
            with self.assertRaises(wg.Throttled) as caught:
                wg.urllib_transport("https://example.invalid/")
        self.assertEqual(caught.exception.retry_after, 12)
        with patch("urllib.request.urlopen", side_effect=fail(503, "Wed, 21 Oct 2026 07:28:00 GMT")):
            with self.assertRaises(wg.Throttled) as caught:
                wg.urllib_transport("https://example.invalid/")
        self.assertIsNone(caught.exception.retry_after)
        with patch("urllib.request.urlopen", side_effect=fail(404)):
            with self.assertRaisesRegex(RuntimeError, "HTTP 404"):
                wg.urllib_transport("https://example.invalid/")

    def test_cli_runs_isolated_and_fails_on_bad_limit(self):
        result = subprocess.run(
            [sys.executable, "-I", str(ROOT / "wikidata_genres.py"), str(self.curated), "--cache-dir", "c", "--out-dir", "o", "--limit", "0"],
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 2)
        self.assertIn("--limit", result.stderr)


if __name__ == "__main__":
    unittest.main()
