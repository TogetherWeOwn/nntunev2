"""Pin the scheduled cargo-deny workflow to ci.yml's cargo-deny policy and its least-privilege shape."""

from pathlib import Path
import re
import unittest

import yaml

ROOT = Path(__file__).resolve().parents[2]
WORKFLOWS = ROOT / ".github/workflows"


def load(name):
    text = (WORKFLOWS / name).read_text()
    return text, yaml.load(text, Loader=yaml.BaseLoader)


class CargoDenyMainTests(unittest.TestCase):
    def setUp(self):
        self.text, self.doc = load("cargo-deny-main.yml")
        self.ci_text, self.ci = load("ci.yml")
        self.audit_run = "\n".join(s.get("run", "") for s in self.doc["jobs"]["audit"]["steps"])
        self.ci_deny_run = "\n".join(s.get("run", "") for s in self.ci["jobs"]["cargo-deny"]["steps"])

    def test_runs_daily_on_a_schedule_and_by_hand_only(self):
        self.assertEqual(set(self.doc["on"]), {"schedule", "workflow_dispatch"})
        (entry,) = self.doc["on"]["schedule"]
        minute, hour, day, month, weekday = entry["cron"].split()
        self.assertEqual((day, month, weekday), ("*", "*", "*"))
        self.assertTrue(minute.isdigit() and hour.isdigit(), "one run per day")

    def test_cargo_deny_pin_and_manifests_match_ci(self):
        for pattern in (r'deny_version="([^"]+)"', r'expected_sha256="([0-9a-f]{64})"',
                        r"for manifest in ([^;]+); do"):
            ours = re.findall(pattern, self.audit_run)
            self.assertEqual(len(ours), 1, pattern)
            self.assertEqual(set(ours), set(re.findall(pattern, self.ci_deny_run)), pattern)

    def test_only_the_report_job_can_write_and_it_never_checks_out_code(self):
        self.assertEqual(self.doc["permissions"], {"contents": "read"})
        audit, report = self.doc["jobs"]["audit"], self.doc["jobs"]["report"]
        self.assertEqual(audit["permissions"], {"contents": "read"})
        self.assertEqual(report["permissions"], {"issues": "write"})
        self.assertFalse(any("uses" in s for s in report["steps"]))

    def test_failure_is_visible_and_recovery_closes_the_issue(self):
        self.assertIn("exit 1", self.audit_run)
        report = self.doc["jobs"]["report"]
        self.assertEqual(report["needs"], "audit")
        self.assertIn("always()", report["if"])
        script = report["steps"][0]["run"]
        for command in ("gh issue create", "gh issue comment", "gh issue close"):
            self.assertIn(command, script)
        # Anyone can open an issue with the same title: only the bot's own issue counts.
        self.assertIn('--author "app/github-actions"', script)
        self.assertNotIn("--search", script)

    def test_audit_keeps_the_lockfile_freshness_check(self):
        self.assertIn("cargo metadata --locked", self.audit_run)
        self.assertIn("cargo-deny --manifest-path", self.audit_run)

    def test_every_action_is_pinned_to_a_commit(self):
        for ref in re.findall(r"uses:\s+[^\s@]+@([^\s#]+)", self.text):
            self.assertRegex(ref, r"^[a-f0-9]{40}$")

    def test_ci_cargo_deny_job_name_is_unchanged(self):
        self.assertEqual(self.ci["jobs"]["cargo-deny"]["name"], "cargo-deny")
        self.assertIn("cargo-deny", self.ci["jobs"]["ci-ok"]["needs"])


if __name__ == "__main__":
    unittest.main()
