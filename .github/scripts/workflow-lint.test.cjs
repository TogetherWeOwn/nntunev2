const assert = require("node:assert/strict");
const { execFileSync, spawnSync } = require("node:child_process");
const { copyFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { join, resolve } = require("node:path");
const { test } = require("node:test");

const ROOT = resolve(__dirname, "../..");
const SCRIPT = join(ROOT, "scripts", "lint-workflows.sh");

function runLint(cwd) {
  return spawnSync("bash", ["scripts/lint-workflows.sh"], {
    cwd,
    encoding: "utf8",
  });
}

function makeTempWorkflowRepo(workflowText) {
  const dir = mkdtempSync(join(tmpdir(), "nntune-wf-lint-"));
  execFileSync("git", ["init", "-q", "-b", "main"], { cwd: dir });
  mkdirSync(join(dir, "scripts"), { recursive: true });
  mkdirSync(join(dir, ".github", "workflows"), { recursive: true });
  copyFileSync(SCRIPT, join(dir, "scripts", "lint-workflows.sh"));
  writeFileSync(join(dir, ".github", "workflows", "planted.yml"), workflowText, "utf8");
  return dir;
}

test("repository workflows pass pinned actionlint and zizmor", () => {
  const res = runLint(ROOT);
  assert.equal(res.status, 0, `scripts/lint-workflows.sh failed:\n${res.stdout}${res.stderr}`);
});

test("workflow lint refuses a planted broken expression", () => {
  const dir = makeTempWorkflowRepo(`name: Planted broken expression
on:
  pull_request:
permissions:
  contents: read
jobs:
  check:
    runs-on: ubuntu-24.04
    steps:
      - run: echo "\${{ github.planted_nonexistent_property }}"
`);
  try {
    const res = runLint(dir);
    assert.notEqual(res.status, 0, "expected actionlint to fail on undefined expression");
    assert.match(`${res.stdout}${res.stderr}`, /planted_nonexistent_property/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("workflow lint refuses a planted unsafe trigger", () => {
  const dir = makeTempWorkflowRepo(`name: Planted unsafe trigger
on:
  pull_request_target:
permissions:
  contents: read
jobs:
  check:
    runs-on: ubuntu-24.04
    steps:
      - run: echo "ok"
`);
  try {
    const res = runLint(dir);
    assert.notEqual(res.status, 0, "expected zizmor to fail on unreviewed pull_request_target");
    assert.match(`${res.stdout}${res.stderr}`, /dangerous-triggers/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
