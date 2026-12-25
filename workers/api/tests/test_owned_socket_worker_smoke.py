#!/usr/bin/env python3
import importlib.util
import io
import os
import socket
import subprocess
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import Mock, patch

spec = importlib.util.spec_from_file_location("smoke", Path(__file__).with_name("owned_socket_worker_smoke.py"))
smoke = importlib.util.module_from_spec(spec)
spec.loader.exec_module(smoke)

# Prints the messages and colour codes of Wrangler 4.170.0.
FAKE_WRANGLER = r"""
const { existsSync, readFileSync } = require("node:fs");
const error = (message) => `\n\x1b[31m✘ \x1b[41;31m[\x1b[41;97mERROR\x1b[41;31m]\x1b[0m \x1b[1m${message}\x1b[0m\n`;
const exit = (message) => { console.log(error(message)); process.exit(1); };
if (process.argv.includes("--version")) process.exit(0);
const port = Number(process.argv[process.argv.indexOf("--port") + 1]);
console.log("⎔ Starting local server...");
const [kind, message] = JSON.parse(readFileSync(`${__dirname}/outcome.json`));
if (kind === "exit") exit(message);
if (kind === "answer") console.log(error("Address already in use (synthetic). Please check that"));
require("node:http").createServer((_, response) => response.end(message))
    .on("error", () => exit(`Address already in use (127.0.0.1:${port}). Please check that you are not already ` +
        "running a server on this address or specify a different port with --port."))
    .listen(port, "127.0.0.1");
"""


class Started(Exception):
    pass


class WranglerStart(unittest.TestCase):
    def launched(self, process):
        pass

    def start(self, outcome, taken=0):
        """Run the smoke up to its first database check while another socket takes the first `taken` ports."""
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        modules = root / "apps/web/node_modules/.pnpm"
        files = {
            modules / "wrangler@0/node_modules/wrangler/package.json": f'{{"version": "{smoke.routing.WRANGLER_VERSION}"}}',
            modules / "wrangler@0/node_modules/wrangler/bin/wrangler.js": FAKE_WRANGLER,
            modules / "wrangler@0/node_modules/wrangler/bin/outcome.json": smoke.json.dumps(outcome),
            modules / "workerd@0/node_modules/workerd/bin/workerd": "#!/bin/sh\n",
            root / "bin/psql": "#!/bin/sh\necho 0\n",
            root / "bundle/index_bg.wasm": "owned-drive-ok:5",
            root / "bundle/worker/shim.mjs": "",
        }
        for path, text in files.items():
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
            path.chmod(0o755)
        self.ports = []
        self.output = io.StringIO()
        popen = subprocess.Popen

        def race(command, *args, **kwargs):
            if "--port" in command:
                self.ports.append(int(command[command.index("--port") + 1]))
                if len(self.ports) <= taken:
                    self.enterContext(socket.socket()).bind(("127.0.0.1", self.ports[-1]))
            process = popen(command, *args, **kwargs)
            if "--port" in command:
                self.launched(process)
            return process

        env = {"GITHUB_ACTIONS": "true", "RUNNER_ENVIRONMENT": "github-hosted",
               "OWNED_TEST_BUNDLE": str(root / "bundle"), "PATH": f"{root / 'bin'}:{os.environ['PATH']}"}
        with (patch.dict(os.environ, env), patch.object(smoke.routing, "ROOT", root),
              patch.object(subprocess, "Popen", race), patch.object(smoke, "billing_database", side_effect=Started),
              redirect_stdout(self.output)):
            smoke.main()

    def failed_start(self, outcome, taken=0):
        with self.assertRaises(smoke.routing.Failure) as caught:
            self.start(outcome, taken)
        return str(caught.exception)

    def test_failed_start_prints_the_end_of_the_log(self):
        failure = self.failed_start(["exit", 'The entry-point file at "shim.mjs" was not found.'])
        self.assertIn("wrangler exited before test response\nwrangler exited with status 1", failure)
        self.assertIn('✘ [ERROR] The entry-point file at "shim.mjs" was not found.', failure)
        self.assertEqual(len(self.ports), 1)

    def test_wrong_first_response_from_a_running_wrangler_is_not_retried(self):
        failure = self.failed_start(["answer", "synthetic refusal"])
        self.assertIn("unexpected test response: 200 'synthetic refusal'\nwrangler was still running", failure)
        self.assertIn("✘ [ERROR] Address already in use (synthetic)", failure)
        self.assertEqual(len(self.ports), 1)

    def test_taken_port_starts_again_on_a_new_port(self):
        with self.assertRaises(Started):
            self.start(["serve", "owned-drive-ok:5:11:12"], taken=1)
        self.assertEqual(len(set(self.ports)), 2)
        self.assertIn("RETRY: wrangler exited before test response: "
                      f"Address already in use (127.0.0.1:{self.ports[0]})", self.output.getvalue())

    def test_port_taken_at_every_start_fails(self):
        failure = self.failed_start(["serve", "owned-drive-ok:5:11:12"], taken=9)
        self.assertIn(f"✘ [ERROR] Address already in use (127.0.0.1:{self.ports[-1]})", failure)
        self.assertEqual(len(set(self.ports)), 3)

    def test_taken_port_past_the_time_limit_is_not_retried(self):
        clock = Mock(monotonic=Mock(return_value=0))

        def expire(process):
            process.wait(timeout=30)
            clock.monotonic.return_value = 181

        self.launched = expire
        with patch.object(smoke, "time", clock):
            failure = self.failed_start(["serve", "owned-drive-ok:5:11:12"], taken=9)
        self.assertIn(f"✘ [ERROR] Address already in use (127.0.0.1:{self.ports[0]})", failure)
        self.assertEqual(len(self.ports), 1)

    def test_worker_crash_that_names_a_taken_address_is_not_retried(self):
        crash = "service core:user:owned-socket-test: Uncaught Error: Address already in use (127.0.0.1:5432)"
        self.assertIn(crash, self.failed_start(["exit", crash]))
        self.assertEqual(len(self.ports), 1)


if __name__ == "__main__":
    unittest.main()
