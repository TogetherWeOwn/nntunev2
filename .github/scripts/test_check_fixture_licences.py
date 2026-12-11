import contextlib
import io
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from check_fixture_licences import check_manifest, check_tracked_files, main

MANIFEST_PATH = "fixtures/cc0/album/manifest.json"
SHA = "a" * 64


def manifest(**overrides):
    data = {
        "license": "CC0-1.0",
        "license_url": "https://creativecommons.org/publicdomain/zero/1.0/",
        "source": "https://example.org/album",
        "tracks": [{"file": "flac/01.flac", "bytes": 123, "sha256": SHA}],
    }
    data.update(overrides)
    return json.dumps(data)


def rules(violations):
    return sorted({rule for _, _, rule in violations})


def scan(files):
    return check_tracked_files(sorted(files), lambda p: files[p])


class TestManifest(unittest.TestCase):
    def test_valid_manifest_lists_its_keys(self):
        violations, keys = check_manifest(MANIFEST_PATH, manifest())
        self.assertEqual([], violations)
        self.assertEqual({"fixtures/cc0/album/flac/01.flac"}, keys)

    def test_disallowed_licence_lists_nothing(self):
        violations, keys = check_manifest(
            MANIFEST_PATH, manifest(license="CC-BY-NC-SA-4.0")
        )
        self.assertIn((1, "manifest-licence"), violations)
        self.assertEqual(set(), keys)

    def test_missing_licence_fields(self):
        for field in ("license", "license_url", "source"):
            data = json.loads(manifest())
            del data[field]
            violations, keys = check_manifest(MANIFEST_PATH, json.dumps(data))
            self.assertIn((1, "manifest-licence"), violations, field)
            self.assertFalse(keys)

    def test_malformed_manifest_cannot_authorize_tracks(self):
        track = {"file": "f.flac", "bytes": 1, "sha256": SHA}
        for raw in (
            manifest(license=[]),
            manifest().replace('"license":', '"license": "bad", "license":'),
            manifest(tracks=[track, track]),
            manifest(tracks=[track, {**track, "file": "other.flac", "sha256": SHA + "\n"}]),
        ):
            with self.subTest(raw=raw):
                violations, keys = check_manifest(MANIFEST_PATH, raw)
                self.assertTrue(violations)
                self.assertFalse(keys)

    def test_track_file_path_traversal_is_a_shape_error(self):
        for bad in ("../x.flac", "flac/../../x.flac", "/x.flac", "flac//x.flac"):
            tracks = [{"file": bad, "bytes": 1, "sha256": SHA}]
            violations, keys = check_manifest(MANIFEST_PATH, manifest(tracks=tracks))
            self.assertIn((1, "manifest-shape"), violations, bad)
            self.assertEqual(set(), keys, bad)

class TestTrackedFiles(unittest.TestCase):
    def test_clean_repo(self):
        files = {
            MANIFEST_PATH: manifest(),
            "crates/x/tests/t.rs": 'let p = "fixtures/cc0/album/flac/01.flac";',
            "crates/x/tests/parsers.rs": 'const NAME: &str = "track.flac";',
        }
        self.assertEqual([], scan(files))

    def test_tracked_audio_outside_manifest_fails(self):
        files = {MANIFEST_PATH: manifest(), "assets/song.mp3": "bytes"}
        self.assertEqual(["tracked-audio-unlisted"], rules(scan(files)))

    def test_manifest_listed_nzb_still_fails(self):
        files = {
            MANIFEST_PATH: manifest(
                tracks=[{"file": "release.nzb", "bytes": 123, "sha256": SHA}]
            ),
            "fixtures/cc0/album/release.nzb": "<nzb/>",
        }
        self.assertEqual(["tracked-audio-unlisted"], rules(scan(files)))

    def test_listed_aiff_key_reference_passes(self):
        files = {
            MANIFEST_PATH: manifest(
                tracks=[{"file": "flac/01.aiff", "bytes": 123, "sha256": SHA}]
            ),
            "crates/x/tests/t.rs": 'let p = "fixtures/cc0/album/flac/01.aiff";',
        }
        self.assertEqual([], scan(files))

    def test_unlicensed_manifest_does_not_cover_its_audio(self):
        files = {
            MANIFEST_PATH: manifest(license="All-Rights-Reserved"),
            "fixtures/cc0/album/flac/01.flac": "fLaC",
        }
        self.assertEqual(
            ["manifest-licence", "tracked-audio-unlisted"], rules(scan(files))
        )

    def test_code_referencing_unlisted_key_fails(self):
        files = {
            MANIFEST_PATH: manifest(),
            "e2e/tests/play.spec.ts": "const k = 'fixtures/cc0/album/flac/99.flac';",
        }
        violations = scan(files)
        self.assertEqual(["audio-key-unlisted"], rules(violations))
        self.assertEqual(("e2e/tests/play.spec.ts", 1), violations[0][:2])

    def test_non_utf8_byte_cannot_hide_an_unlisted_key(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / MANIFEST_PATH).parent.mkdir(parents=True)
            (root / MANIFEST_PATH).write_text(manifest())
            (root / "play.ts").write_bytes(b"\xff const k = 'fixtures/cc0/album/flac/99.flac';")
            subprocess.run(["git", "-C", tmp, "init", "-q"], check=True)
            subprocess.run(["git", "-C", tmp, "add", "."], check=True)
            with contextlib.redirect_stdout(io.StringIO()) as out, contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(main(["--root", tmp]), 1)
            self.assertIn("play.ts:1: audio-key-unlisted", out.getvalue())

if __name__ == "__main__":
    unittest.main()
