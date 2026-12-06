"""Unit tests for worker_tools.py. Run: python3 <this file>."""

from __future__ import annotations

import base64
import hashlib
import io
import json
import ssl
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest import mock
from urllib.error import HTTPError, URLError
from urllib.parse import urlsplit

sys.path.insert(0, str(Path(__file__).resolve().parent))

import worker_tools as wt

GOOD_ENV = {
    "GITHUB_ACTIONS": "true",
    "RUNNER_TEMP": "/t",
    "GITHUB_ENV": "/e",
    "GITHUB_PATH": "/p",
}


def tar_with(name: str, data: bytes, kind=tarfile.REGTYPE, mode="w:gz") -> bytes:
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode=mode) as bundle:
        info = tarfile.TarInfo(name)
        info.type = kind
        info.size = len(data) if kind == tarfile.REGTYPE else 0
        if kind == tarfile.SYMTYPE:
            info.linkname = "/etc/passwd"
        bundle.addfile(info, io.BytesIO(data) if kind == tarfile.REGTYPE else None)
    return buffer.getvalue()


class ManifestAndLocks(unittest.TestCase):
    def test_pin_manifest_rejects_duplicate_fields(self):
        with tempfile.TemporaryDirectory() as directory:
            pins = Path(directory) / "pins.json"
            pins.write_text('{"rust":{"version":"first","version":"second"}}')
            with self.assertRaisesRegex(ValueError, "duplicate tool pin"):
                wt.load_pins(pins)

    def test_rust_verbose_version_rejects_duplicate_fields(self):
        from worker_rust_provenance import parse_vv

        with self.assertRaisesRegex(ValueError, "duplicate toolchain version field"):
            parse_vv("rustc 1.98.1\nrelease: other\nrelease: 1.98.1\n")

    def test_manifest_has_single_esbuild_version(self):
        pins = wt.load_pins()
        self.assertEqual(pins["runtime"]["esbuild"], "0.28.2")
        self.assertNotIn("version", pins["esbuild-npm"])
        self.assertTrue(pins["esbuild-npm"]["integrity"].startswith("sha512-"))

    def test_profile_selection_and_cli(self):
        manifest = wt.load_pins()
        ordinary, workers = wt.select_profile(manifest, "ordinary")
        self.assertEqual(workers, wt.LOCKED_WORKERS)
        self.assertEqual(ordinary["worker-build"]["version"], "0.9.0")
        repair, workers = wt.select_profile(manifest, "repair")
        stream, _ = wt.select_profile(manifest, "stream")
        self.assertEqual(workers, ("repair",))
        self.assertEqual(repair, stream)
        self.assertNotEqual(repair["worker-build"], ordinary["worker-build"])
        self.assertNotEqual(repair["wasm-bindgen-cli"], ordinary["wasm-bindgen-cli"])
        self.assertEqual(repair["binaryen"], ordinary["binaryen"])
        self.assertEqual(repair["esbuild-npm"], ordinary["esbuild-npm"])
        with self.assertRaises(ValueError):
            wt.select_profile(manifest, "unknown")
        with (mock.patch.object(wt, "install") as install,
              mock.patch("worker_rust_provenance.check_lock_identity") as check_lock,
              mock.patch("worker_rust_provenance.verify_rust_toolchain") as verify_rust):
            self.assertEqual(wt.main(["worker_tools.py", "install"]), 0)
            install.assert_called_once_with(profile="ordinary")
            check_lock.assert_called_once_with(manifest)
            verify_rust.assert_called_once_with(manifest)
            install.reset_mock()
            self.assertEqual(wt.main(["worker_tools.py", "install", "repair"]), 0)
            install.assert_called_once_with(profile="repair")
            self.assertEqual(wt.main(["worker_tools.py", "install", "unknown"]), 2)
            check_lock.assert_called_once()
            verify_rust.assert_called_once()
            with mock.patch.object(wt, "adopt") as adopt:
                self.assertEqual(wt.main(["worker_tools.py", "adopt", "stream"]), 0)
                adopt.assert_called_once_with(profile="stream")
                self.assertEqual(wt.main(["worker_tools.py", "adopt", "unknown"]), 2)
            with mock.patch.object(wt, "check_build") as check_build:
                self.assertEqual(wt.main(["worker_tools.py", "check-build", "log"]), 0)
                self.assertEqual(wt.main(["worker_tools.py", "check-build", "log", "repair"]), 0)
                self.assertEqual(wt.main(["worker_tools.py", "check-build", "log", "unknown"]), 2)
                self.assertEqual(check_build.call_count, 2)
                self.assertEqual(check_lock.call_count, 3)
                self.assertEqual(verify_rust.call_count, 3)

    def test_repair_lock_selection_and_mismatch(self):
        pins, workers = wt.select_profile(wt.load_pins(), "repair")
        worker_version = pins["worker-build"]["version"]
        bindgen_version = pins["wasm-bindgen-cli"]["version"]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            directory = root / "workers/repair"
            directory.mkdir(parents=True)
            lock = directory / "Cargo.lock"

            def write_lock(worker, bindgen):
                lock.write_text(
                    f'[[package]]\nname = "worker"\nversion = "{worker}"\n'
                    f'[[package]]\nname = "wasm-bindgen"\nversion = "{bindgen}"\n'
                )

            write_lock(worker_version, bindgen_version)
            wt.check_locks(pins, root, workers)
            for worker, bindgen in (("0.0.0", bindgen_version), (worker_version, "0.0.0")):
                write_lock(worker, bindgen)
                with self.assertRaises(ValueError):
                    wt.check_locks(pins, root, workers)
            lock.write_text(f'[[package]]\nname = "worker"\nversion = "{worker_version}"\n')
            with self.assertRaises(ValueError):
                wt.check_locks(pins, root, workers)

    def test_install_passes_selected_pins_to_verified_route(self):
        pins, workers = wt.select_profile(wt.load_pins(), "repair")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            env = {
                **GOOD_ENV,
                "RUNNER_TEMP": tmp,
                "GITHUB_ENV": str(root / "env"),
                "GITHUB_PATH": str(root / "path"),
            }
            installed = []

            def crate(name, pin, dl, source, target, run):
                installed.append((name, pin))

            def executable(pins, dl, source, target):
                return target / "bin/tool"

            def run(cmd, **kwargs):
                version = {
                    "wasm-bindgen": pins["wasm-bindgen-cli"]["version"],
                    "esbuild": "0.28.2", "wasm-opt": "version 132",
                    "worker-build": pins["worker-build"]["version"],
                }[Path(cmd[0]).name]
                return mock.Mock(stdout=version)

            with (
                mock.patch.object(wt, "require_actions"),
                mock.patch.object(wt, "check_locks") as locks,
                mock.patch.object(wt, "install_crate", side_effect=crate),
                mock.patch.object(wt, "install_wasm_opt", side_effect=executable),
                mock.patch.object(wt, "install_esbuild", side_effect=executable),
                mock.patch.object(wt.os, "access", return_value=True),
            ):
                wt.install(env, run=run, profile="repair")
            locks.assert_called_once_with(pins, workers=workers)
            self.assertEqual(
                installed,
                [(name, pins[name]) for name in ("worker-build", "wasm-bindgen-cli")],
            )
            self.assertIn("WASM_OPT_BIN=", (root / "env").read_text())

    def adopt_env(self, tmp, versions=None, build=True):
        pins, _ = wt.select_profile(wt.load_pins(), "stream")
        root = Path(tmp) / "worker-tools-stream"
        versions = versions or {"wasm-bindgen": pins["wasm-bindgen-cli"]["version"], "esbuild": "0.28.2",
                                "wasm-opt": "version 132", "worker-build": pins["worker-build"]["version"]}
        if build:
            (root / "installed/bin").mkdir(parents=True)
            for name in versions:
                (root / "installed/bin" / name).write_text("")
                (root / "installed/bin" / name).chmod(0o755)
        env = {**GOOD_ENV, "RUNNER_TEMP": tmp, "GITHUB_ENV": f"{tmp}/env", "GITHUB_PATH": f"{tmp}/path"}
        run = lambda cmd, **kwargs: mock.Mock(stdout=versions[Path(cmd[0]).name])  # noqa: E731
        return env, run, root

    def test_adopt_reverifies_prepared_tools_and_exposes_them(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.object(wt, "require_actions") as actions:
            env, run, root = self.adopt_env(tmp)
            wt.adopt(env, run=run, profile="stream")
            actions.assert_called_once_with(env)
            self.assertEqual(Path(tmp, "env").read_text(), "".join(
                f"{name}={root}/installed/bin/{tool}\n" for name, tool in (
                    ("WASM_BINDGEN_BIN", "wasm-bindgen"), ("ESBUILD_BIN", "esbuild"), ("WASM_OPT_BIN", "wasm-opt"))
            ) + f"XDG_CACHE_HOME={root}/empty-cache\n")
            self.assertEqual(Path(tmp, "path").read_text(), f"{root}/installed/bin\n")
            self.assertEqual(list((root / "empty-cache").iterdir()), [])

    def test_adopt_refuses_missing_tools(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.object(wt, "require_actions"):
            env, run, _ = self.adopt_env(tmp, build=False)
            with self.assertRaisesRegex(ValueError, "prepared worker tools are missing"):
                wt.adopt(env, run=run, profile="stream")
            self.assertFalse(Path(tmp, "env").exists())

    def test_adopt_refuses_wrong_versions(self):
        pins, _ = wt.select_profile(wt.load_pins(), "stream")
        good = {"wasm-bindgen": pins["wasm-bindgen-cli"]["version"], "esbuild": "0.28.2",
                "wasm-opt": "version 132", "worker-build": pins["worker-build"]["version"]}
        for tool in good:
            with (self.subTest(tool=tool), tempfile.TemporaryDirectory() as tmp,
                  mock.patch.object(wt, "require_actions")):
                env, run, _ = self.adopt_env(tmp, {**good, tool: "0.0.1"})
                with self.assertRaisesRegex(ValueError, "version disagrees"):
                    wt.adopt(env, run=run, profile="stream")
                self.assertFalse(Path(tmp, "env").exists())

    def test_adopt_refuses_outside_actions(self):
        with self.assertRaises(RuntimeError):
            wt.adopt({}, run=lambda *a, **k: self.fail("ran a tool"))

    def test_repository_locks_agree(self):
        manifest = wt.load_pins()
        wt.check_locks(manifest, workers=(*wt.LOCKED_WORKERS, "transcode"))
        repair, workers = wt.select_profile(manifest, "repair")
        wt.check_locks(repair, workers=workers)
        stream, workers = wt.select_profile(manifest, "stream")
        wt.check_locks(stream, workers=(*workers, "youtube"))

    def test_stream_tools_match_the_shared_workspace_lock(self):
        manifest = wt.load_pins()
        pins, workers = wt.select_profile(manifest, "stream")
        self.assertEqual(workers, ("stream",))
        self.assertEqual(pins["worker-build"]["version"], "0.8.7")
        self.assertEqual(pins["wasm-bindgen-cli"]["version"], "0.2.129")
        wt.check_locks(pins, workers=workers)
        with self.assertRaisesRegex(ValueError, "stream locked library disagrees with worker tool"):
            wt.check_locks(manifest, workers=workers)

    def test_lock_mismatch_refused(self):
        pins = wt.load_pins()
        with tempfile.TemporaryDirectory() as tmp:
            for worker in wt.LOCKED_WORKERS:
                directory = Path(tmp) / "workers" / worker
                directory.mkdir(parents=True)
                (directory / "Cargo.lock").write_text(
                    f'[[package]]\nname = "worker"\nversion = "{pins["worker-build"]["version"]}"\n'
                    f'[[package]]\nname = "wasm-bindgen"\nversion = "{pins["wasm-bindgen-cli"]["version"]}"\n'
                )
            wt.check_locks(pins, Path(tmp))
            (Path(tmp) / "workers/mb/Cargo.lock").write_text(
                f'[[package]]\nname = "worker"\nversion = "{pins["worker-build"]["version"]}"\n'
                '[[package]]\nname = "wasm-bindgen"\nversion = "0.0.0"\n'
            )
            with self.assertRaises(ValueError):
                wt.check_locks(pins, Path(tmp))


class Refusals(unittest.TestCase):
    def test_runner_temp_must_fit_one_actions_output_line(self):
        with self.assertRaisesRegex(RuntimeError, "RUNNER_TEMP"):
            wt.require_actions({**GOOD_ENV, "RUNNER_TEMP": "/tmp/first\nsecond"}, "linux", "x86_64")

    def test_accepts_actions_linux(self):
        wt.require_actions(GOOD_ENV, "linux", "x86_64")

    def test_outside_actions(self):
        with self.assertRaises(RuntimeError):
            wt.require_actions(
                {**GOOD_ENV, "GITHUB_ACTIONS": "false"}, "linux", "x86_64"
            )

    def test_wrong_platform(self):
        with self.assertRaises(RuntimeError):
            wt.require_actions(GOOD_ENV, "darwin", "x86_64")
        with self.assertRaises(RuntimeError):
            wt.require_actions(GOOD_ENV, "linux", "aarch64")

    def test_credentials_refused(self):
        for key in ("CLOUDFLARE_API_TOKEN", "CLOUDFLARE_ACCOUNT_ID", "CF_API_TOKEN"):
            with self.assertRaises(RuntimeError):
                wt.require_actions({**GOOD_ENV, key: "x"}, "linux", "x86_64")

    def test_install_refuses_before_work(self):
        calls = []
        with self.assertRaises(RuntimeError):
            wt.install(
                {}, dl=lambda *a: calls.append(a), run=lambda *a, **k: calls.append(a)
            )
        self.assertEqual(calls, [])


class Checksums(unittest.TestCase):
    def test_sha256(self):
        data = b"abc"
        self.assertEqual(wt.verified(data, hashlib.sha256(data).hexdigest()), data)
        with self.assertRaises(ValueError):
            wt.verified(data + b"x", hashlib.sha256(data).hexdigest())

    def test_integrity(self):
        data = b"abc"
        good = "sha512-" + base64.b64encode(hashlib.sha512(data).digest()).decode()
        self.assertEqual(wt.verified_integrity(data, good), data)
        with self.assertRaises(ValueError):
            wt.verified_integrity(b"abd", good)
        with self.assertRaises(ValueError):
            wt.verified_integrity(data, good.replace("sha512", "sha1"))

    def crate_archive(self, extra=(), lock=True, version="1.0.0"):
        files = [
            (
                "tool-x-1.0.0/Cargo.toml",
                f'[package]\nname = "tool-x"\nversion = "{version}"\n'.encode(),
                tarfile.REGTYPE,
            ),
            ("tool-x-1.0.0/src/main.rs", b"fn main() {}", tarfile.REGTYPE),
        ]
        if lock:
            files.append(("tool-x-1.0.0/Cargo.lock", b"version = 4\n", tarfile.REGTYPE))
        buffer = io.BytesIO()
        with tarfile.open(fileobj=buffer, mode="w:gz") as bundle:
            for name, data, kind in [*files, *extra]:
                info = tarfile.TarInfo(name)
                info.type = kind
                info.size = len(data) if kind == tarfile.REGTYPE else 0
                if kind in (tarfile.SYMTYPE, tarfile.LNKTYPE):
                    info.linkname = "Cargo.toml"
                bundle.addfile(
                    info, io.BytesIO(data) if kind == tarfile.REGTYPE else None
                )
        return buffer.getvalue()

    def install_archive(self, archive, root, run):
        pin = {"version": "1.0.0", "sha256": hashlib.sha256(archive).hexdigest()}
        index = json.dumps(
            {"vers": "1.0.0", "yanked": False, "cksum": pin["sha256"]}
        ).encode()
        downloads = []

        def dl(url, limit):
            downloads.append(url)
            return index if "index.crates.io" in url else archive

        wt.install_crate("tool-x", pin, dl, root, root / "installed", run=run)
        return downloads

    def test_cargo_installs_verified_source_with_shipped_lock(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            calls = []

            def run(cmd, **kwargs):
                calls.append(cmd)
                source = Path(cmd[cmd.index("--path") + 1])
                self.assertEqual(source, root / "tool-x/tool-x-1.0.0")
                self.assertEqual((source / "src/main.rs").read_bytes(), b"fn main() {}")
                self.assertEqual((source / "Cargo.lock").read_bytes(), b"version = 4\n")
                self.assertEqual(kwargs, {"cwd": wt.ROOT, "check": True})
                self.assertEqual(
                    cmd,
                    [
                        "cargo",
                        "install",
                        "--path",
                        str(source),
                        "--locked",
                        "--root",
                        str(root / "installed"),
                        "--target-dir",
                        str(root.parent / "worker-tools-target"),
                    ],
                )

            downloads = self.install_archive(self.crate_archive(), root, run)
            self.assertEqual(len(calls), 1)
            self.assertEqual(len(downloads), 2)

    def test_crate_rejects_unsafe_members_before_cargo(self):
        for name, kind in (
            ("../escape", tarfile.REGTYPE),
            ("/absolute", tarfile.REGTYPE),
            ("tool-x-1.0.0/../escape", tarfile.REGTYPE),
            ("other-1.0.0/file", tarfile.REGTYPE),
            ("tool-x-1.0.0/link", tarfile.SYMTYPE),
            ("tool-x-1.0.0/link", tarfile.LNKTYPE),
            ("tool-x-1.0.0/pipe", tarfile.FIFOTYPE),
            ("tool-x-1.0.0/Cargo.toml", tarfile.REGTYPE),
        ):
            with (
                self.subTest(name=name, kind=kind),
                tempfile.TemporaryDirectory() as tmp,
                self.assertRaises(ValueError),
            ):
                self.install_archive(
                    self.crate_archive([(name, b"x", kind)]),
                    Path(tmp),
                    lambda *a, **k: self.fail("must not build"),
                )

    def test_crate_requires_matching_identity_and_lock(self):
        for archive in (
            self.crate_archive(lock=False),
            self.crate_archive(version="2.0.0"),
        ):
            with tempfile.TemporaryDirectory() as tmp, self.assertRaises(ValueError):
                self.install_archive(
                    archive, Path(tmp), lambda *a, **k: self.fail("must not build")
                )

    def test_crate_tamper_and_index_mismatch(self):
        crate = self.crate_archive()
        pin = {"version": "1.0.0", "sha256": hashlib.sha256(crate).hexdigest()}
        index = json.dumps(
            {"vers": "1.0.0", "yanked": False, "cksum": pin["sha256"]}
        ).encode()

        def make(body, idx):
            return lambda url, limit: idx if "index.crates.io" in url else body

        ran = []
        with tempfile.TemporaryDirectory() as tmp:
            wt.install_crate(
                "tool-x",
                pin,
                make(crate, index),
                Path(tmp),
                Path(tmp) / "i",
                run=lambda cmd, **k: ran.append(cmd),
            )
        self.assertIn("--locked", ran[0])
        self.assertIn("--path", ran[0])
        self.assertNotIn("--version", ran[0])
        self.assertNotIn("tool-x", ran[0])
        with tempfile.TemporaryDirectory() as tmp, self.assertRaises(ValueError):
            wt.install_crate(
                "tool-x",
                pin,
                make(b"tampered", index),
                Path(tmp),
                Path(tmp) / "i",
                run=lambda *a, **k: self.fail("must not build"),
            )
        for entry in (
            {"vers": "1.0.0", "yanked": False, "cksum": "0" * 64},
            {"vers": "1.0.0", "yanked": True, "cksum": pin["sha256"]},
            {"vers": "2.0.0", "yanked": False, "cksum": pin["sha256"]},
        ):
            with tempfile.TemporaryDirectory() as tmp, self.assertRaises(ValueError):
                wt.install_crate(
                    "tool-x",
                    pin,
                    make(crate, json.dumps(entry).encode()),
                    Path(tmp),
                    Path(tmp) / "i",
                    run=lambda *a, **k: self.fail("must not build"),
                )

    def pins_for(self, archive: bytes):
        return {
            "binaryen": {
                "version": "version_9",
                "asset": "b.tar.gz",
                "sha256": hashlib.sha256(archive).hexdigest(),
            }
        }

    def test_wasm_opt_tamper(self):
        archive = tar_with("binaryen-version_9/bin/wasm-opt", b"ELF")
        pins = self.pins_for(archive)
        sha = f"{pins['binaryen']['sha256']}  b.tar.gz".encode()

        def dl(body):
            return lambda url, limit: sha if url.endswith(".sha256") else body

        with tempfile.TemporaryDirectory() as tmp:
            target = wt.install_wasm_opt(pins, dl(archive), Path(tmp), Path(tmp) / "i")
            self.assertEqual(target.read_bytes(), b"ELF")
        with tempfile.TemporaryDirectory() as tmp, self.assertRaises(ValueError):
            wt.install_wasm_opt(pins, dl(archive + b"x"), Path(tmp), Path(tmp) / "i")
        with tempfile.TemporaryDirectory() as tmp, self.assertRaises(ValueError):
            wt.install_wasm_opt(
                pins,
                lambda u, l: b"0 other" if u.endswith(".sha256") else archive,
                Path(tmp),
                Path(tmp) / "i",
            )

    def test_wasm_opt_rejects_link_member(self):
        archive = tar_with("binaryen-version_9/bin/wasm-opt", b"", kind=tarfile.SYMTYPE)
        pins = self.pins_for(archive)
        sha = f"{pins['binaryen']['sha256']}  b.tar.gz".encode()
        with tempfile.TemporaryDirectory() as tmp, self.assertRaises(ValueError):
            wt.install_wasm_opt(
                pins,
                lambda u, l: sha if u.endswith(".sha256") else archive,
                Path(tmp),
                Path(tmp) / "i",
            )

    def test_esbuild(self):
        archive = tar_with("package/bin/esbuild", b"ELF")
        integrity = (
            "sha512-" + base64.b64encode(hashlib.sha512(archive).digest()).decode()
        )
        pins = {
            "runtime": {"esbuild": "0.28.2"},
            "esbuild-npm": {"package": "@esbuild/linux-x64", "integrity": integrity},
        }
        urls = []

        def dl(url, limit):
            urls.append(url)
            return archive

        with tempfile.TemporaryDirectory() as tmp:
            target = wt.install_esbuild(pins, dl, Path(tmp), Path(tmp) / "i")
            self.assertEqual(target.read_bytes(), b"ELF")
        self.assertEqual(
            urls,
            ["https://registry.npmjs.org/@esbuild/linux-x64/-/linux-x64-0.28.2.tgz"],
        )
        with tempfile.TemporaryDirectory() as tmp, self.assertRaises(ValueError):
            wt.install_esbuild(
                pins, lambda u, l: archive + b"x", Path(tmp), Path(tmp) / "i"
            )
        wrong = tar_with("package/bin/other", b"ELF")
        pins["esbuild-npm"]["integrity"] = (
            "sha512-" + base64.b64encode(hashlib.sha512(wrong).digest()).decode()
        )
        with tempfile.TemporaryDirectory() as tmp, self.assertRaises(KeyError):
            wt.install_esbuild(pins, lambda u, l: wrong, Path(tmp), Path(tmp) / "i")

    def test_download_requires_https(self):
        with self.assertRaises(ValueError):
            wt.download("http://example.invalid/x", 10)

    def test_download_retries_transient_transport_and_http_failures(self):
        url = "https://index.crates.io/wo/rk/worker-build"
        responses = [
            URLError(ssl.SSLEOFError("interrupted TLS connection")),
            HTTPError(url, 503, "unavailable", {}, None),
            io.BytesIO(b"index"),
        ]
        with mock.patch("urllib.request.urlopen", side_effect=responses) as fetch, mock.patch("time.sleep") as sleep:
            self.assertEqual(wt.download(url, 5), b"index")
        self.assertEqual([call.args[0] for call in fetch.call_args_list], [url] * 3)
        self.assertEqual(sleep.call_args_list, [mock.call(1), mock.call(2)])

    def test_github_release_download_refreshes_expired_redirect(self):
        url = "https://github.com/org/repo/releases/download/v1/archive.tgz"
        responses = [HTTPError(url, 618, "jwt:expired", {}, None), io.BytesIO(b"asset")]
        with mock.patch("urllib.request.urlopen", side_effect=responses) as fetch, mock.patch("time.sleep"):
            self.assertEqual(wt.download(url, 5), b"asset")
        first, retry = (call.args[0] for call in fetch.call_args_list)
        self.assertEqual(first, url)
        split = urlsplit(retry)
        self.assertTrue(split.query)
        self.assertEqual(split._replace(query="").geturl(), url)

    def test_download_stops_after_three_failed_attempts(self):
        url = "https://example.invalid/tool"
        with mock.patch("urllib.request.urlopen", side_effect=TimeoutError) as fetch, mock.patch("time.sleep"):
            with self.assertRaises(TimeoutError):
                wt.download(url, 10)
        self.assertEqual(fetch.call_count, 3)

    def test_download_does_not_retry_permanent_failures(self):
        url = "https://example.invalid/tool"
        errors = [
            HTTPError(url, 404, "not found", {}, None),
            HTTPError(url, 618, "expired", {}, None),
            URLError(ssl.SSLCertVerificationError("invalid certificate")),
        ]
        for error in errors:
            with self.subTest(error=error), mock.patch("urllib.request.urlopen", side_effect=error) as fetch:
                with self.assertRaises(type(error)):
                    wt.download(url, 10)
                fetch.assert_called_once()
        with mock.patch("urllib.request.urlopen", return_value=io.BytesIO(b"too large")) as fetch:
            with self.assertRaisesRegex(ValueError, "size limit"):
                wt.download(url, 5)
            fetch.assert_called_once()


class CheckBuild(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        base = Path(self.tmp.name)
        self.cache = base / "cache"
        self.cache.mkdir()
        self.env = {
            "XDG_CACHE_HOME": str(self.cache),
            "WASM_BINDGEN_BIN": "/w/bin/wasm-bindgen",
            "ESBUILD_BIN": "/w/bin/esbuild",
            "WASM_OPT_BIN": "/w/bin/wasm-opt",
        }
        self.log = base / "build.log"
        self.lines = [
            "[INFO]: Using custom Wasm Bindgen from WASM_BINDGEN_BIN: /w/bin/wasm-bindgen",
            "[INFO]: Using custom Wasm Opt from WASM_OPT_BIN: /w/bin/wasm-opt",
            "[INFO]: Using custom Esbuild from ESBUILD_BIN: /w/bin/esbuild",
        ]

    def run_check(self, lines=None):
        self.log.write_text("\n".join(self.lines if lines is None else lines) + "\n")
        wt.check_build(str(self.log), self.env)

    def test_good(self):
        self.run_check()

    def test_wrangler_custom_build_log(self):
        self.run_check([f"\x1b[31m[custom build]\x1b[0m {line}" for line in self.lines])

    def test_ansi_emoji_and_crlf_log(self):
        coloured = [
            "\x1b[1m\x1b[2m[INFO]\x1b[0m: \u2699\ufe0f. " + l.split(": ", 1)[1] + "\r"
            for l in self.lines
        ]
        self.run_check(coloured)

    def test_missing_override(self):
        for i in range(3):
            with self.assertRaises(ValueError):
                self.run_check(self.lines[:i] + self.lines[i + 1 :])

    def test_unrelated_log_lines_cannot_supply_override_evidence(self):
        with self.assertRaisesRegex(ValueError, "missing or mismatched"):
            self.run_check(["cargo:warning=" + line for line in self.lines])

    def test_wrong_path(self):
        with self.assertRaises(ValueError):
            self.run_check([line.replace("/w/bin", "/x/bin") for line in self.lines])

    def test_fallback(self):
        warn = "[WARN]: WASM_OPT_BIN=/w not found, falling back to internal Wasm Opt implementation"
        with self.assertRaises(ValueError):
            self.run_check(self.lines + [warn])

    def test_download(self):
        with self.assertRaises(ValueError):
            self.run_check(self.lines + ["[INFO]: Downloading Esbuild@0.28.2..."])

    def test_cargo_registry_download_is_not_tool_download(self):
        self.run_check(
            self.lines + [" Downloading crates ...", "  Downloaded serde v1.0.228"]
        )

    def test_cache_dirt(self):
        (self.cache / "worker-build").mkdir()
        self.run_check()  # an empty directory is fine
        (self.cache / "worker-build" / "esbuild-x").mkdir()
        with self.assertRaises(ValueError):
            self.run_check()

    def test_cache_unset_or_relative_override(self):
        with self.assertRaises(ValueError):
            wt.check_build(str(self.log), {**self.env, "XDG_CACHE_HOME": ""})
        self.log.write_text("\n".join(self.lines))
        with self.assertRaises(ValueError):
            wt.check_build(str(self.log), {**self.env, "ESBUILD_BIN": "esbuild"})


if __name__ == "__main__":
    unittest.main()
