"""Checks that lab.sh and replay.sh fail when a step or a test fails, pass when none does, and touch only their own files.

    python3 tests/experiment-3/test_scripts.py

lab.sh runs on a real PostgreSQL 18 with small migrations of its own. replay.sh runs stand-ins for the
test programs that `replay.sh build` makes, so this needs no Rust and no catalog.
"""
import contextlib
import os
import random
import shutil
import signal
import socket
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
POSTGRES = Path(os.environ.get("PGBIN", "/usr/lib/postgresql/18/bin"))
REFRESH = """CREATE TABLE public.refreshed (n int);
CREATE FUNCTION public.mb_refresh_search() RETURNS void LANGUAGE sql AS 'INSERT INTO public.refreshed VALUES (1)';"""
PASSED = "echo 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured'"
PANICKED = """echo "thread 'x' panicked at src/x.rs:1:1:"; echo 'left: 0 songs'; exit 101"""


def run(*command: str | int | Path, **env: str):
    done = subprocess.run([str(c) for c in command], capture_output=True, text=True, env={**os.environ, **env})
    return done


class Case(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp(prefix="experiment-3-"))
        self.addCleanup(shutil.rmtree, self.dir)


class Lab(Case):
    def up(self, *migrations: str | None):
        """`lab.sh up` in a repository whose mirror migrations are these; None is a file that is not there."""
        here = self.dir / "tests/experiment-3"
        here.mkdir(parents=True)
        (self.dir / "migrations").mkdir()
        manifest = '[[migration]]\nfile = "app.sql"\ntarget = "app"\n'
        for n, sql in enumerate(migrations):
            manifest += f'[[migration]]\nfile = "{n}.sql"\ntarget = "mirror"\n'
            if sql is not None:
                (self.dir / f"migrations/{n}.sql").write_text(sql)
        (self.dir / "migrations/manifest.toml").write_text(manifest)
        self.script = shutil.copy(HERE / "lab.sh", here)
        self.port = self.free_port()
        self.addCleanup(self.kill, "lab")
        return self.lab("up")

    def lab(self, command: str, folder: str = "lab", **env: str):
        return run(self.script, command, self.dir / folder, 0, LAB_PORT=self.port, **env)

    def kill(self, folder: str):
        run(POSTGRES / "pg_ctl", "-D", self.dir / folder / "data", "-m", "immediate", "stop")

    def free_port(self):
        """Below 32768, because an outgoing connection can take a higher port before PostgreSQL does."""
        while True:
            port = random.randrange(20000, 32768)
            with contextlib.suppress(OSError), socket.create_server(("127.0.0.1", port)):
                return str(port)

    def psql(self, *arguments: str | Path, port: str | None = None, database: str = "nntune_ci"):
        return run("psql", "-qAtX", "-h", "127.0.0.1", "-p", port or self.port, "-U", "postgres", database, *arguments)

    def refused(self, up: subprocess.CompletedProcess[str], *words: str):
        """It fails, says why, runs nothing after the fault, and leaves no database for a replay to use."""
        self.assertNotEqual(up.returncode, 0, (up.stdout + up.stderr))
        for word in words:
            self.assertIn(word, (up.stdout + up.stderr))
        self.assertNotEqual(self.psql("-c", "SELECT 1").returncode, 0)
        self.assertEqual(self.lab("start").returncode, 0)
        self.assertEqual(self.psql("-c", "SELECT to_regclass('public.late'), count(*) FROM refreshed").stdout, "|0\n")

    def test_quiet_migrations_and_notices_pass(self):
        up = self.up(REFRESH, "CREATE SCHEMA IF NOT EXISTS public;", "DO $$ BEGIN RAISE WARNING 'slow disk'; END $$;")
        self.assertEqual(up.returncode, 0, (up.stdout + up.stderr))
        self.assertIn("slow disk", (up.stdout + up.stderr))
        self.assertNotIn("NOTICE", (up.stdout + up.stderr))
        self.assertEqual(self.psql("-c", "SELECT count(*) FROM refreshed").stdout, "1\n")

    def test_a_failed_migration_stops_setup(self):
        self.refused(self.up(REFRESH, "SELECT no_such_column;", "CREATE TABLE public.late ();"), "no_such_column")

    def test_a_failed_last_migration_stops_setup(self):
        self.refused(self.up(REFRESH, "DO $$ BEGIN RAISE EXCEPTION 'not today'; END $$;"), "not today")

    def test_a_missing_migration_stops_setup(self):
        self.refused(self.up(REFRESH, None, "CREATE TABLE public.late ();"), "1.sql")

    def test_edition_titles_stop_at_an_error(self):
        self.assertEqual(self.up(REFRESH).returncode, 0)
        titles = self.psql("-f", HERE / "editions.sql")
        self.assertNotEqual(titles.returncode, 0, (titles.stdout + titles.stderr))
        self.assertIn("mb_track", (titles.stdout + titles.stderr))

    def answers(self):
        return self.psql("-c", "SELECT count(*) FROM refreshed").stdout == "1\n"

    def test_a_lab_can_be_stopped_dropped_and_set_up_again(self):
        self.assertEqual(self.up(REFRESH).returncode, 0)
        (self.dir / "lab/log").write_text("mine")
        self.assertNotEqual(self.lab("up").returncode, 0)
        self.assertTrue(self.answers())
        self.assertEqual(self.lab("stop").returncode, 0)
        self.assertFalse(self.answers())
        self.assertEqual(self.lab("start").returncode, 0)
        self.assertTrue(self.answers())
        for stopped in False, True:
            with self.subTest(stopped=stopped):
                done = self.lab("drop")
                self.assertEqual(done.returncode, 0, (done.stdout + done.stderr))
                self.assertFalse(self.answers())
                self.assertEqual([path.name for path in (self.dir / "lab").iterdir()], ["log"])
                self.assertEqual((self.dir / "lab/log").read_text(), "mine")
                self.assertEqual(self.lab("up").returncode, 0)
                self.assertTrue(self.answers())
                self.assertEqual(self.lab("stop").returncode, 0)

    def test_only_a_lab_is_started_stopped_or_dropped(self):
        self.assertEqual(self.up(REFRESH).returncode, 0)
        for folder in "files", "theirs", "link":
            (self.dir / folder).mkdir()
            (self.dir / folder / "log").write_text("mine")
        (self.dir / "files/data").mkdir()
        (self.dir / "files/data/proof.txt").write_text("mine")
        (self.dir / "link/data").symlink_to(self.dir / "lab/data")
        data, port = self.dir / "theirs/data", self.free_port()
        run(POSTGRES / "initdb", "-D", data, "-U", "postgres", "--auth=trust")
        with (data / "postgresql.conf").open("a") as settings:
            settings.write(f"port = {port}\nlisten_addresses = '127.0.0.1'\nunix_socket_directories = ''\n")
        self.addCleanup(self.kill, "theirs")
        run(POSTGRES / "pg_ctl", "-D", data, "-l", self.dir / "server.log", "-w", "start")
        for folder in "files", "theirs", "link", "nothing":
            for command in "start", "stop", "drop":
                with self.subTest(folder, command=command):
                    self.assertNotEqual(self.lab(command, folder).returncode, 0)
                    self.assertEqual(self.psql("-c", "SELECT 1", port=port, database="postgres").stdout, "1\n")
                    self.assertTrue(self.answers())
                    self.assertTrue((self.dir / "link/data").is_symlink())
                    for path in "files/data/proof.txt", "files/log", "theirs/log", "link/log":
                        self.assertEqual((self.dir / path).read_text(), "mine")
        self.kill("theirs")
        self.assertNotEqual(self.lab("start", "theirs").returncode, 0)

    def test_a_lab_that_does_not_stop_keeps_its_files(self):
        self.assertEqual(self.up(REFRESH).returncode, 0)
        pid_file = self.dir / "lab/data/postmaster.pid"
        pid = int(pid_file.read_text().split()[0])
        os.kill(pid, signal.SIGSTOP)
        try:
            self.assertNotEqual(self.lab("drop", PGCTLTIMEOUT="1").returncode, 0)
        finally:
            os.kill(pid, signal.SIGCONT)
        for _ in range(100):
            if pid_file.exists():
                time.sleep(0.1)
        self.assertEqual(self.lab("start").returncode, 0)
        self.assertTrue(self.answers())
        self.assertEqual(self.lab("drop").returncode, 0)
        self.assertFalse(self.answers())


class Cases(Case):
    def version(self, name: str, listing: int = 0, **tests: str):
        """A stand-in for a test program: it lists `tests` and exits with `listing`, and each test runs its shell code."""
        listed = "".join(f"echo catalogue_search::postgres_tests::{t}: test\n" for t in tests)
        arms = "".join(f"*::{t}) {code} ;;\n" for t, code in tests.items())
        path = self.dir / name
        path.write_text(f'#!/bin/sh\nif [ "$2" = --list ]; then\n{listed}exit {listing}\nfi\ncase $2 in\n{arms}*) exit 9 ;;\nesac\n')
        path.chmod(0o755)

    def cases(self, *names: str):
        return run(HERE / "replay.sh", "cases", self.dir, *names)

    def test_every_test_passes(self):
        self.version("base", a=PASSED, b=PASSED)
        self.version("new", a=PASSED)
        (self.dir / "case.log").write_text("mine")
        done = self.cases("base", "new")
        self.assertEqual(done.returncode, 0, (done.stdout + done.stderr))
        for line in "base ok a", "base ok b", "new ok a":
            self.assertIn(line, done.stdout)
        self.assertEqual((self.dir / "case.log").read_text(), "mine")

    def test_one_failed_test_fails_and_the_rest_still_run(self):
        for code, reason in (PANICKED, "left: 0 songs"), ("echo 'connection reset'; exit 101", "connection reset"), (
                "kill -SEGV $$", ""), ("exit 1", ""):
            with self.subTest(code):
                self.version("first", a=code, b=PASSED)
                self.version("new", a=PASSED)
                done = self.cases("first", "new")
                self.assertNotEqual(done.returncode, 0, (done.stdout + done.stderr))
                for line in "first FAILED a", reason, "first ok b", "new ok a":
                    self.assertIn(line, done.stdout)

    def test_a_test_that_does_not_run_fails(self):
        self.version("base", a="echo 'test result: ok. 0 passed; 0 failed; 1 ignored; 0 measured'", b=PASSED)
        done = self.cases("base")
        self.assertNotEqual(done.returncode, 0, (done.stdout + done.stderr))
        self.assertIn("base FAILED a", done.stdout)

    def test_failed_discovery_fails(self):
        self.version("new", a=PASSED)
        self.version("broken", listing=12, a=PASSED)
        self.version("empty")
        for name in "broken", "empty", "missing":
            with self.subTest(name):
                done = self.cases(name, "new")
                self.assertNotEqual(done.returncode, 0, (done.stdout + done.stderr))
                self.assertIn(f"{name} FAILED", done.stdout)
                self.assertIn("new ok a", done.stdout)


class Replay(Case):
    def version(self, name: str, code: str):
        path = self.dir / name
        path.write_text(f"#!/bin/sh\n{code}\n")
        path.chmod(0o755)

    def answer(self, name: str, song: int):
        row = "\t".join(("tags", "q=a", "1000", "1000", "1000000", f'{{"tracks":[{{"mbid":"{song}"}}]}}'))
        self.version(name, f"printf '%s\\n' '{row}' >\"$REPLAY_OUT\"")

    def replay(self, *names: str):
        return run(HERE / "replay.sh", "run", self.dir, 1, *names, TIMING_LOCK=str(self.dir / "lock"))

    def test_equal_answers_pass_and_different_ones_fail(self):
        for name, song in ("base", 1), ("new", 1), ("first", 2):
            self.answer(name, song)
        others = [self.dir / name for name in ("queries", "run.log", "new.1.tsv")]
        for path in others:
            path.write_text("mine")
        done = self.replay("base", "new")
        self.assertEqual(done.returncode, 0, (done.stdout + done.stderr))
        self.assertEqual([path.read_text() for path in others], ["mine"] * 3)
        self.assertIn("new: 0 answers differ", done.stdout)
        done = self.replay("base", "first")
        self.assertNotEqual(done.returncode, 0, (done.stdout + done.stderr))
        self.assertIn("first: 1 answers differ", done.stdout)

    def test_a_replay_that_fails_or_writes_nothing_fails(self):
        self.answer("base", 1)
        for code, reason in (PANICKED, "left: 0 songs"), ("true", ""):
            with self.subTest(code):
                self.answer("new", 1)
                self.assertEqual(self.replay("base", "new").returncode, 0)
                # The answers of the run before are still there.
                self.version("new", code)
                done = self.replay("base", "new")
                self.assertNotEqual(done.returncode, 0, (done.stdout + done.stderr))
                self.assertIn(reason, (done.stdout + done.stderr))

    def build(self, work: Path, name: str, cargo: str):
        """`replay.sh build` with a stand-in for Cargo."""
        self.version("cargo", cargo)
        return run(HERE / "replay.sh", "build", work, name, "HEAD", PATH=f"{self.dir}:{os.environ['PATH']}")

    def test_a_build_replaces_only_what_an_earlier_one_made(self):
        work = self.dir / "work"
        for word in "one", "two":
            self.version("built", f"echo {word}")
            done = self.build(work, "new", f"""echo '{{"executable":"{self.dir}/built"}}'""")
            self.assertEqual(done.returncode, 0, (done.stdout + done.stderr))
            self.assertEqual(run(work / "new").stdout, f"{word}\n")
            self.assertEqual([path.name for path in work.iterdir()], ["new"])
        (work / "src").mkdir()
        self.assertNotEqual(self.build(work, "new", "exit 101").returncode, 0)
        self.assertEqual(run(work / "new").stdout, "two\n")
        (work / "src").rmdir()
        # A failed build must not leave the older program for a replay to use.
        self.assertNotEqual(self.build(work, "new", "exit 101").returncode, 0)
        self.assertEqual(list(work.iterdir()), [])

    def refused(self, name: str, *more: str):
        """A build with this name fails before it starts Cargo or changes a file."""
        top = Path(tempfile.mkdtemp(dir=self.dir))
        paths = [top / path for path in ("work/new/proof.txt", "work/notes", "work/program", "other/proof.txt", *more)]
        for path in paths:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("proof")
        (top / "work/program").chmod(0o755)
        (top / "work/link").symlink_to("../other")
        (top / "work/program-link").symlink_to("program")
        (top / "work/broken-link").symlink_to("nowhere")
        before = sorted(top.rglob("*"))
        done = self.build(top / "work", name, f"touch '{top}/started'; exit 101")
        self.assertNotEqual(done.returncode, 0, (done.stdout + done.stderr))
        self.assertTrue(sorted(top.rglob("*")) == before, (done.stdout + done.stderr))
        self.assertEqual({path.read_text() for path in paths}, {"proof"})

    def test_a_build_erases_nothing_it_did_not_make(self):
        for name in ("new", "new/", "notes", "program", "link", "program-link", "broken-link", "", ".", "..", "../other", "a/b",
                     "-n", "new.1.tsv", "src", "target"):
            with self.subTest(name):
                self.refused(name)
        with self.subTest("a src folder is already there"):
            self.refused("fresh", "work/src/proof.txt")

    def test_an_unknown_command_fails(self):
        self.assertNotEqual(run(HERE / "replay.sh", "case", self.dir, "base").returncode, 0)


if __name__ == "__main__":
    unittest.main()
