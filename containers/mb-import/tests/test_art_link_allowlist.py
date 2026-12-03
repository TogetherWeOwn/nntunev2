"""Every link name the MB Worker's art lookup reads must reach the mirror."""

import re
import sys
import unittest
from pathlib import Path

TESTS = Path(__file__).resolve().parent
sys.path.insert(0, str(TESTS.parent))
from etl import ALLOWLISTED_LINKS
from live_projection import LINKS

UPSTREAM = TESTS.parents[2] / "workers" / "mb" / "src" / "art" / "upstream.rs"


class ArtLinkAllowlistTest(unittest.TestCase):
    def test_art_lookup_link_names_are_imported_and_replayed(self):
        source = UPSTREAM.read_text()
        read = set(re.findall(r'\bpick\(\s*"([^"]+)"', source))
        self.assertGreaterEqual(read, {"image", "wikidata"}, "art lookup link names moved; update this test")
        artist_links = {name: gid for gid, (family, name) in ALLOWLISTED_LINKS.items() if family == "artist-url"}
        for name in sorted(read):
            with self.subTest(link_name=name):
                self.assertIn(name, artist_links, "missing from the import allowlist (etl.py)")
                self.assertIn(artist_links[name], LINKS, "missing from the replay allowlist (live_projection.py)")


if __name__ == "__main__":
    unittest.main()
