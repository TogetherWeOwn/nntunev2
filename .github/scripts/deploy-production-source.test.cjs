const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const { test } = require("node:test");

const text = readFileSync(join(__dirname, "..", "workflows", "deploy-production.yml"), "utf8");
const parse = (input) =>
  JSON.parse(
    execFileSync(
      "python3",
      ["-c", "import json, sys, yaml; print(json.dumps(yaml.load(sys.stdin.buffer, yaml.BaseLoader)))"],
      { input },
    ),
  );

const RUN_COMMIT = "${{ github.sha }}";
const MOVES_SOURCE = /\bgit\b[^\n;&|]*\s(?:checkout|switch|reset|pull|merge|restore)\b/;
const SETS_COMMIT = /(?<![\w${])(?:DEPLOY|BUILD)_SHA(?:\+?=(?!=)|<<)/;

// The commits the status job's script publishes a status for, after a successful and a failed deploy.
async function statusCommits({ steps }) {
  const published = [];
  const github = { rest: { repos: { createCommitStatus: async ({ sha }) => published.push(sha) } } };
  const context = { sha: RUN_COMMIT, repo: { owner: "o", repo: "r" }, serverUrl: "https://example.invalid", runId: 1 };
  const script = steps.find(({ uses }) => uses?.startsWith("actions/github-script@")).with.script;
  const run = new Function("github", "context", "process", `return (async () => {${script}\n})();`);
  for (const DEPLOYED of ["true", "false"]) await run(github, context, { env: { DEPLOYED } });
  assert.equal(published.length, 2, "the status job publishes one status per deploy");
  return [...new Set(published)];
}

// Common ways the build and deploy jobs can use another commit, or they or the status job can report one.
// It does not follow scripts the steps call, caches, local actions or other jobs.
async function findings(workflow) {
  const found = [];
  for (const name of ["build", "deploy"]) {
    const { if: condition = "", env = {}, steps } = workflow.jobs[name];
    if (condition.includes("||") || !condition.split(" && ").includes("github.ref == 'refs/heads/main'")) {
      found.push(`${name}: runs off main`);
    }
    if (!steps[0].uses?.startsWith("actions/checkout@")) found.push(`${name}: checkout is not first`);
    for (const { uses = "", with: inputs = {}, run = "", env: stepEnv = {} } of steps) {
      if (uses.startsWith("actions/checkout@")) {
        if ((inputs.ref ?? RUN_COMMIT) !== RUN_COMMIT) found.push(`${name}: checks out ${inputs.ref}`);
        if (inputs.repository !== undefined) found.push(`${name}: checks out ${inputs.repository}`);
      }
      if (uses.startsWith("actions/download-artifact@") && inputs["run-id"] !== undefined) {
        found.push(`${name}: deploys a build from run ${inputs["run-id"]}`);
      }
      if (MOVES_SOURCE.test(run)) found.push(`${name}: moves the source after checkout`);
      if (SETS_COMMIT.test(run)) found.push(`${name}: a script sets the reported commit`);
      for (const key of ["DEPLOY_SHA", "BUILD_SHA"]) {
        if ((stepEnv[key] ?? RUN_COMMIT) !== RUN_COMMIT) found.push(`${name}: reports ${stepEnv[key]}`);
      }
    }
    if (name === "deploy" && env.DEPLOY_SHA !== RUN_COMMIT) found.push(`${name}: reports ${env.DEPLOY_SHA}`);
  }
  for (const sha of await statusCommits(workflow.jobs.status)) {
    if (sha !== RUN_COMMIT) found.push(`status: reports ${sha}`);
  }
  return found;
}

test("production builds, deploys and reports the commit the run started on", async () => {
  assert.deepEqual(await findings(parse(text)), []);
});

test("a production deploy that can ship or report another commit is refused", async () => {
  const checkout = (job) => job.steps.find(({ uses }) => uses?.startsWith("actions/checkout@"));
  const download = (job) => job.steps.find(({ uses }) => uses?.startsWith("actions/download-artifact@"));
  const status = (job, sha) => (job.steps[0].with.script = job.steps[0].with.script.replace("sha: context.sha", sha));
  const webBuild = (job) => job.steps.find(({ env }) => env?.BUILD_SHA);
  for (const [name, change, expected] of [
    ["build", (job) => (checkout(job).with.ref = "main"), "build: checks out main"],
    ["deploy", (job) => (checkout(job).with.ref = "main"), "deploy: checks out main"],
    ["deploy", (job) => (checkout(job).with.repository = "o/r"), "deploy: checks out o/r"],
    ["build", (job) => job.steps.unshift({ run: "true" }), "build: checkout is not first"],
    ["deploy", (job) => job.steps.push({ run: "git -C . checkout main" }), "deploy: moves the source after checkout"],
    ["deploy", (job) => (download(job).with["run-id"] = "1"), "deploy: deploys a build from run 1"],
    ["deploy", (job) => (job.env.DEPLOY_SHA = "x"), "deploy: reports x"],
    ["deploy", (job) => (webBuild(job).env.BUILD_SHA = "x"), "deploy: reports x"],
    ["deploy", (job) => job.steps.push({ run: "export DEPLOY_SHA=x" }), "deploy: a script sets the reported commit"],
    ["deploy", (job) => job.steps.push({ run: 'echo "DEPLOY_SHA=x" >> "$GITHUB_ENV"' }), "deploy: a script sets the reported commit"],
    ["deploy", (job) => job.steps.push({ run: 'echo "DEPLOY_SHA<<E" >> "$GITHUB_ENV"' }), "deploy: a script sets the reported commit"],
    ["status", (job) => status(job, "sha: 'x'"), "status: reports x"],
    ["status", (job) => status(job, "sha: ok ? context.sha : 'x'"), "status: reports x"],
    ["build", (job) => delete job.if, "build: runs off main"],
    ["deploy", (job) => (job.if += " || github.event_name == 'workflow_dispatch'"), "deploy: runs off main"],
  ]) {
    const workflow = parse(text);
    change(workflow.jobs[name]);
    assert.deepEqual(await findings(workflow), [expected]);
  }
});
