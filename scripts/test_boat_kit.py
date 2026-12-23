import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import unittest

KIT = Path(__file__).resolve().parent / 'boat'

# Runs each "sandbox" as a local home directory. A job upload waits until both machines' uploads have
# started, so a command file shared between machines always holds the wrong command for one of them.
BOAT = r'''#!/bin/bash
root=$(dirname "$0")
action=$1; shift 2
case $action in
scp)
	box=${2%%:*}
	[ -d "$root/$box" ] || { echo '{"error":"not found"}'; exit 1; }
	if [ -d "$root/meet" ]; then
		touch "$root/meet/$box"
		for _ in $(seq 100); do [ "$(ls "$root/meet" | wc -l)" = 2 ] && break; sleep .05; done
		sleep .2
	fi
	cp "$1" "$root/$box/${2#*:}" ;;
exec)
	[ -d "$root/$1" ] || { echo '{"error":"not found"}'; exit 1; }
	cd "$root/$1"
	HOME=$PWD bash -c "$3" >"$root/$1.out" 2>&1; code=$?
	python3 -c 'import json,sys; print(json.dumps({"stdout": open(sys.argv[1]).read(), "stderr": "", "exitCode": int(sys.argv[2])}))' "$root/$1.out" $code
	exit $code ;;
esac
'''

DOCKER = r'''#!/bin/bash
[ "$2" = served ] || exit 1
[ "$3" = curl ] && exit 0
exit 7
'''


# Answers for a replay in which everything works. BROKEN names the part that does not.
REPLAY_BX = r'''#!/bin/bash
name=$3
case $2 in
wait)
	case $name in base | mutant | broken) exit 1 ;; wrong-db) exit 101 ;; none) exit 3 ;; never-started) exit 124 ;; esac ;;
sh)
	case $3 in
	*spec.sh*) exit 2 ;;
	*base*log | *mutant*log | *fix*log) [ "$BROKEN" != logs ] || exit 1; echo '  1 passed' ;;
	esac ;;
esac
exit 0
'''


class BoatKitTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        for name, body in (('boat', BOAT), ('docker', DOCKER)):
            (self.root / name).write_text(body)
            (self.root / name).chmod(0o755)
        for box in ('box-a', 'box-b'):
            (self.root / box).mkdir()
        self.env = {**os.environ, 'PATH': f'{self.root}:{os.environ["PATH"]}', 'HOME': str(self.root)}

    def spawn(self, *command):
        return subprocess.Popen(command, env=self.env, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)

    def bx(self, *args):
        process = self.spawn(KIT / 'bx', *args)
        out, _ = process.communicate(timeout=60)
        return process.returncode, out

    def test_jobs_started_together_on_two_machines_run_their_own_command(self):
        (self.root / 'meet').mkdir()
        starts = [self.spawn(KIT / 'bx', box, 'bg', 'job', f'echo for {box}') for box in ('box-a', 'box-b')]
        self.assertEqual([(p.communicate(timeout=60)[0], p.returncode) for p in starts], [('started\n', 0)] * 2)
        for box in ('box-a', 'box-b'):
            self.assertEqual(self.bx(box, 'wait', 'job', '30'), (0, 'rc 0\n'))
            self.assertEqual(self.bx(box, 'sh', 'cat job.log'), (0, f'for {box}\n'))

    def until(self, ready):
        deadline = time.monotonic() + 30
        while not ready():
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.02)

    def test_a_running_job_keeps_its_name(self):
        home = self.root / 'box-a'
        for gate in ('first', 'second'):
            os.mkfifo(home / gate)
        self.assertEqual(self.bx('box-a', 'bg', 'retry', 'echo one; read _ < first; exit 5'), (0, 'started\n'))
        self.until(lambda: (home / 'retry.log').exists() and (home / 'retry.log').read_text() == 'one\n')

        code, _ = self.bx('box-a', 'bg', 'retry', 'echo two; read _ < second; exit 7')
        if code == 0:
            self.until(lambda: (home / 'retry.log').read_text() == 'two\n')
        self.assertEqual(self.bx('box-a', 'wait', 'retry', '0')[0], 124)
        (home / 'first').write_text('go\n')
        result = self.bx('box-a', 'wait', 'retry', '30')
        if code == 0:
            (home / 'second').write_text('go\n')
        self.assertNotEqual(code, 0, f'both starts succeeded, and wait gave the second one {result}')
        self.assertEqual(result, (5, 'rc 5\n'))
        self.assertEqual((home / 'retry.log').read_text(), 'one\n')

        self.assertEqual(self.bx('box-a', 'bg', 'retry', 'echo three; exit 7'), (0, 'started\n'))
        self.assertEqual(self.bx('box-a', 'wait', 'retry', '30'), (7, 'rc 7\n'))
        self.assertEqual((home / 'retry.log').read_text(), 'three\n')

    def replay(self, broken):
        kit = self.root / 'kit'
        shutil.copytree(KIT, kit, dirs_exist_ok=True)
        (kit / 'bx').write_text(REPLAY_BX)
        (self.root / 'git').write_text('#!/bin/sh\necho abc123\n')
        (self.root / 'git').chmod(0o755)
        self.env['BROKEN'] = broken
        process = self.spawn(kit / 'replay.sh', 'box-a', 'box-b')
        out, _ = process.communicate(timeout=60)
        return process.returncode, out

    def test_replay_passes_only_with_the_spec_results(self):
        self.assertEqual(self.replay('nothing')[0], 0)
        code, out = self.replay('logs')
        self.assertNotEqual(code, 0, out)

    def test_wait_exits_with_the_code_of_the_job(self):
        self.assertEqual(self.bx('box-a', 'bg', 'job', 'exit 7')[0], 0)
        self.assertEqual(self.bx('box-a', 'wait', 'job', '30'), (7, 'rc 7\n'))

    def test_wait_fails_when_the_job_has_not_finished(self):
        self.assertEqual(self.bx('box-a', 'bg', 'job', 'echo working; sleep 5')[0], 0)
        code, out = self.bx('box-a', 'wait', 'job', '0')
        self.assertEqual(code, 124)
        self.assertIn('not finished', out)

    def test_every_action_fails_on_a_missing_machine(self):
        for args in (('sh', 'true'), ('bg', 'job', 'true'), ('wait', 'job', '0'),
                     ('put', __file__, 'x'), ('get', 'x', str(self.root / 'x'))):
            with self.subTest(args[0]):
                self.assertNotEqual(self.bx('box-missing', *args)[0], 0)

    def test_sh_exits_with_the_code_of_the_command(self):
        self.assertEqual(self.bx('box-a', 'sh', 'echo hi; exit 5'), (5, 'hi\n'))

    def test_spec_tells_a_failing_spec_from_a_missing_server(self):
        for variant, code in (('served', 7), ('absent', 2)):
            with self.subTest(variant):
                process = self.spawn(KIT / 'spec.sh', variant, 'tag', '1', 'some.spec.ts')
                process.communicate(timeout=60)
                self.assertEqual(process.returncode, code)


if __name__ == '__main__':
    unittest.main()
