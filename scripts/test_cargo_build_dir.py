#!/usr/bin/env python3
"""Replay source trees that share one Cargo target directory and have stale mtimes."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

CONFIG = Path(__file__).resolve().parents[1] / '.cargo' / 'config.toml'
MANIFEST = '[package]\nname = "replay"\nversion = "0.0.0"\nedition = "2021"\n[workspace]\n'
GOOD = 'fn main() {}\n'
BROKEN = 'compile_error!("broken tree was compiled");\nfn main() {}\n'
STALE = 1_577_836_800


class CargoBuildDirReplay(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()

    def tree(self, name, source, config=True):
        tree = self.root / name
        (tree / 'src').mkdir(parents=True)
        (tree / 'Cargo.toml').write_text(MANIFEST)
        (tree / 'src/main.rs').write_text(source)
        if config:
            (tree / '.cargo').mkdir()
            shutil.copy(CONFIG, tree / '.cargo/config.toml')
        for path in tree.rglob('*'):
            os.utime(path, (STALE, STALE))
        return tree

    def build(self, tree, target=None):
        env = {key: value for key, value in os.environ.items()
               if key != 'CARGO_TARGET_DIR' and not key.startswith('CARGO_BUILD_')}
        env['CARGO_HOME'] = str(self.root / 'cargo-home')
        if target:
            env['CARGO_TARGET_DIR'] = str(target)
        return subprocess.run(['cargo', 'build', '--offline'], cwd=tree, env=env,
                              capture_output=True, text=True)

    def assert_passes(self, result):
        self.assertEqual(result.returncode, 0, result.stderr)

    def assert_broken(self, result):
        self.assertNotEqual(result.returncode, 0, result.stderr)
        self.assertIn('broken tree was compiled', result.stderr)

    def test_without_the_config_a_broken_second_tree_passes(self):
        target = self.root / 'shared'
        self.assert_passes(self.build(self.tree('first', GOOD, config=False), target))
        self.assert_passes(self.build(self.tree('second', BROKEN, config=False), target))

    def test_shared_target_dir_fails_only_the_broken_tree(self):
        target = self.root / 'shared'
        first, second = self.tree('first', GOOD), self.tree('second', BROKEN)
        self.assert_passes(self.build(first, target))
        self.assert_broken(self.build(second, target))
        self.assert_passes(self.build(first, target))

    def test_linked_target_fails_only_the_broken_tree(self):
        (self.root / 'shared').mkdir()
        first, second = self.tree('first', GOOD), self.tree('second', BROKEN)
        for tree in (first, second):
            (tree / 'target').symlink_to(self.root / 'shared')
        self.assert_passes(self.build(first))
        self.assert_broken(self.build(second))
        self.assert_passes(self.build(first))

    def test_extracting_over_the_same_path_needs_tar_m(self):
        archive = self.root / 'broken.tar'
        subprocess.run(['tar', '-cf', archive, '-C', self.tree('broken', BROKEN), '.'], check=True)
        checkout = self.tree('checkout', GOOD)
        self.assert_passes(self.build(checkout))
        subprocess.run(['tar', '-xf', archive, '-C', checkout], check=True)
        self.assert_passes(self.build(checkout))
        subprocess.run(['tar', '-xmf', archive, '-C', checkout], check=True)
        self.assert_broken(self.build(checkout))


if __name__ == '__main__':
    unittest.main()
