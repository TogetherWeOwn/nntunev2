const assert = require("node:assert/strict");
const { execFileSync, spawnSync } = require("node:child_process");
const { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { join } = require("node:path");
const { test } = require("node:test");

const dir = join(__dirname, "..", "workflows");
const workflows = readdirSync(dir)
  .filter((f) => /\.ya?ml$/.test(f))
  .map((f) => ({
    file: f,
    text: readFileSync(join(dir, f), "utf8").replace(/^\s*#.*\n/gm, ""),
  }));

function jobs(text) {
  const body = text.split(/^jobs:\n/m)[1] ?? "";
  const found = {};
  for (const block of body.split(/^(?=  [\w-]+:\n)/m)) {
    const name = /^  ([\w-]+):\n/.exec(block)?.[1];
    if (name) found[name] = block;
  }
  return found;
}

const workflow = (file) => workflows.find((w) => w.file === file).text;
// A shell other than bash can skip a script and still succeed.
const otherShell = (text) => /^ *["']?shell["']?\s*:(?! *bash *$)/m.test(text);
const header = (block) => block.split(/^ {4}steps:\n/m)[0];
const steps = (block) => block.split(/^ {6}- /m).slice(1);
const canWrite = (block) =>
  /contents: write|write-all|create-github-app-token|packages: write/.test(block);
const runsProjectCode = (block) =>
  /setup-ci-deps|setup-vp@|\b(?:vp|pnpm|npm|npx|yarn|bun|cargo|uv|pip|poetry|go|make) (?:install|i|ci|run|build|test|exec|sync|get|generate)\b/.test(
    block,
  );

// These Docker commands never contact a registry. Any other one is reported, however it is spelled.
const localOnly = "(?:rm|exec|cp|logs|run --pull=never) ";
const directPull = new RegExp(
  String.raw`(?<![\w./-])docker(?!\w| ${localOnly})|/docker[ \t]+(?!${localOnly})|\b(?:public\.ecr\.aws|(?:mirror\.)?gcr\.io|docker\.io|ghcr\.io|quay\.io)/`,
);

// The parsed workflow, so the order and spelling of its keys do not matter.
const parse = (text) =>
  JSON.parse(
    execFileSync(
      "python3",
      ["-c", "import json, sys, yaml; print(json.dumps(yaml.load(sys.stdin.buffer, getattr(yaml, 'CBaseLoader', yaml.BaseLoader))))"],
      { input: text },
    ),
  );
const lines = (value) => (typeof value === "string" ? value.split("\n") : Object.values(value).flatMap(lines));

function singleRegistryPulls(text) {
  const found = [];
  for (const [name, { services, container, steps = [], ...job }] of Object.entries(parse(text).jobs)) {
    if (services !== undefined) found.push(`${name}: services`);
    // A job container cannot use ci_image.sh. Only the Playwright image that ci.yml already uses is accepted.
    const image = container?.image ?? container;
    if (image !== undefined && !/^mcr\.microsoft\.com\/playwright:/.test(image)) found.push(`${name}: container ${image}`);
    const checked = steps.map((step) =>
      step.uses === "./.github/actions/postgres" ? { ...step, with: { ...step.with, image: "" } } : step,
    );
    for (const line of lines([job, checked])) {
      if (directPull.test(line)) found.push(`${name}: ${line.trim()}`);
    }
  }
  return found;
}

const ci = workflows.find(({ file }) => file === "ci.yml").text;
// What the policy reports for one more job in ci.yml.
const probe = (job) =>
  singleRegistryPulls(ci.replace("\njobs:\n", `\njobs:\n  probe:\n${job}\n`)).filter((line) => line.startsWith("probe:"));

test("a step in ci.yml that can pull from one registry only is reported", () => {
  const [pinned] = /public\.ecr\.aws\/docker\/library\/postgres:18\S+@sha256:[0-9a-f]{64}/.exec(ci);
  const withStep = (step) => probe(`    steps:\n      - ${step}`);
  for (const step of [
    "run: docker pull postgres:18",
    "run: docker  pull postgres:18",
    "run: docker --debug pull postgres:18",
    "run: docker -H unix:///var/run/docker.sock pull postgres:18",
    "run: /usr/bin/docker pull postgres:18",
    "run: |\n          docker \\\n            pull postgres:18",
    "run: >-\n          docker\n          pull postgres:18",
    "run: docker image pull postgres:18",
    "run: docker compose up",
    "run: docker create postgres:18",
    "run: docker buildx build .",
    "run: docker run --rm postgres:18",
    `run: docker run --rm postgres:18@${pinned.split("@")[1]} postgres --version`,
    "run: |\n          docker run --rm \\\n            postgres:18",
    'run: docker run --rm "$IMAGE"',
    "run: docker run --pull=always postgres:18",
    "uses: docker://postgres:18",
    `uses: ./.github/actions/other\n        with:\n          image: ${pinned}`,
    `uses: ./.github/actions/postgres\n        with:\n          image: ${pinned}\n      - run: echo\n        env:\n          image: ${pinned}`,
  ]) {
    assert.equal(withStep(step).length, 1, step);
  }
  for (const step of [
    "run: bash .github/scripts/ci_image.sh pull x",
    "run: docker run --pull=never --rm nntune-repair:ci",
    'run: docker run --pull=never --rm "$POSTGRES_IMAGE" true',
    "run: docker exec fixture true",
    "run: docker rm -f fixture",
    `uses: ./.github/actions/postgres\n        with:\n          image: ${pinned}`,
  ]) {
    assert.deepEqual(withStep(step), [], step);
  }
});

test("a job image in ci.yml is reported before or after the steps", () => {
  const [playwright] = /mcr\.microsoft\.com\/playwright:\S+/.exec(ci);
  for (const [key, reported] of [
    ["services:\n      cache:\n        image: redis:7", ["probe: services"]],
    ["services: { cache: { image: redis:7 } }", ["probe: services"]],
    ["container: node:24", ["probe: container node:24"]],
    ['"container": node:24', ["probe: container node:24"]],
    ["container:\n      image: node:24", ["probe: container node:24"]],
    ["container: mcr.microsoft.com/other:1", ["probe: container mcr.microsoft.com/other:1"]],
    [`container: ${playwright}`, []],
    [`container:\n      image: ${playwright}`, []],
  ]) {
    const steps = "    steps:\n      - run: true";
    assert.deepEqual(probe(`    ${key}\n${steps}`), reported, `${key} before the steps`);
    assert.deepEqual(probe(`${steps}\n    ${key}`), reported, `${key} after the steps`);
  }
});

for (const { file, text } of workflows) {
  test(`${file}: third-party actions are pinned to a full commit SHA`, () => {
    for (const m of text.matchAll(/^\s*-?\s*uses:\s*([^\s#]+)/gm)) {
      const ref = m[1];
      // ./ and $/ are actions in this repository; $/ reads them at the workflow's own commit.
      if (ref.startsWith("./") || ref.startsWith("$/") || ref.startsWith("docker://")) continue;
      assert.match(ref, /@[0-9a-f]{40}$/, `${ref} is not pinned to a commit SHA`);
    }
  });

  test(`${file}: permissions are declared, at the top or on every job`, () => {
    if (/^permissions:/m.test(text)) return;
    for (const [name, block] of Object.entries(jobs(text))) {
      assert.match(header(block), /^ {4}permissions:/m, `${name} has no permissions block`);
    }
  });

  test(`${file}: secrets reach steps, never the whole workflow or job`, () => {
    const top = text.split(/^jobs:\n/m)[0];
    assert.doesNotMatch(top, /\$\{\{(?:(?!\}\}).)*\bsecrets\b/i, "workflow-level env holds a secret");
    for (const [name, block] of Object.entries(jobs(text))) {
      if (/^ {4}uses: /m.test(block)) continue; // reusable workflow call passes secrets: explicitly
      const env = /^ {4}env:\n((?: {6}.*\n)*)/m.exec(header(block))?.[1] ?? "";
      assert.doesNotMatch(env, /\$\{\{(?:(?!\}\}).)*\bsecrets\b/i, `${name} puts a secret in job-level env`);
    }
  });

  test(`${file}: no job both holds a write token and installs or runs project code`, () => {
    for (const [name, block] of Object.entries(jobs(text))) {
      if (/^ {4}uses: /m.test(block)) continue;
      assert.ok(!(canWrite(block) && runsProjectCode(block)), `${name} can write and runs code`);
    }
  });

  test(`${file}: every image pull can fall back to another registry`, () => {
    assert.deepEqual(
      singleRegistryPulls(text),
      [],
      "one registry's rate limit fails the job. Start PostgreSQL with ./.github/actions/postgres, pull and build images with .github/scripts/ci_image.sh, and start them with `docker run --pull=never`",
    );
  });

  if (/^\s*pull_request_target:/m.test(text)) {
    test(`${file}: pull_request_target never checks out the pull request's code`, () => {
      assert.doesNotMatch(
        text,
        /ref:\s*\$\{\{\s*github\.event\.pull_request\.head\.(?:sha|ref)/,
        "pull_request_target runs with secrets; checking out the PR head runs untrusted code with them",
      );
    });
  }
}

// The names under `on:`, in any of the forms that GitHub accepts. An inline mapping also returns its inner keys.
function triggers(text) {
  const [, inline, block] = /^["']?on["']?:(.*)\n((?:(?: .*)?\n)*)/m.exec(text);
  const flow = inline.replace(/#.*/, "").trim();
  if (flow) return `${flow}\n${block.replace(/#.*/g, "")}`.match(/\w+/g) ?? [];
  const indent = /^ +/.exec(block)[0];
  return [...block.matchAll(new RegExp(`^${indent}(?:- *)?["']?(\\w+)`, "gm"))].map((m) => m[1]);
}

// A job reaches production through the environment that holds its credentials, or by starting a workflow that does.
// A workflow that names a production deploy counts, however it would start one. A message about it does not.
const reachesProduction = (text) =>
  Object.values(jobs(text)).some((block) =>
    /production|\$\{\{/i.test(/^ {4}environment:(.*\n(?: {6}.*\n)*)/m.exec(block)?.[1] ?? ""),
  ) || /deploy(?:-[\w-]*| )production/i.test(text.replace(/^name:.*$|^ *#.*$|^ *echo "(?:[^"$`]|\$\{?\w)*"(?: >&2)?$/gm, ""));

test("only a manual run starts a workflow that can reach production", () => {
  const reaching = workflows.filter(({ text }) => reachesProduction(text));
  assert.ok(reaching.some(({ file }) => file === "deploy-production.yml"), "deploy-production.yml is not recognized");
  for (const { file, text } of reaching) {
    assert.deepEqual(triggers(text), ["workflow_dispatch"], `${file} can reach production without a manual run`);
  }
});

test("the manual-run rule sees every way to name a production deploy", () => {
  for (const command of [
    "gh workflow run deploy-production.yml --ref main",
    "gh workflow run \\\n            deploy-production.yml",
    "gh workflow run --ref main deploy-production.yml",
    "gh workflow run -R o/r 'Deploy production'",
    "gh api -X POST repos/o/r/actions/workflows/deploy-production.yml/dispatches",
    'echo "$(gh workflow run --ref main deploy-production.yml)"',
  ]) {
    assert.equal(reachesProduction(`on: push\njobs:\n  a:\n    steps:\n      - run: |\n            ${command}\n`), true, command);
  }
  assert.equal(reachesProduction('on: push\njobs:\n  a:\n    steps:\n      # deploy-production.yml\n      - run: |\n          echo "Start deploy-production.yml."\n'), false);
});

test("no automatic workflow has a token that can start another workflow", () => {
  const starts = (text) => /actions["']?: *["']?write|write-all/.test(text) || !/^permissions:/m.test(text);
  // Closes issues without an answer; it needs the permission for its own saved state.
  const allowed = ["stale-needs-more-info.yml"];
  const found = workflows.filter(({ file, text }) => starts(text) && triggers(text).some((name) => name !== "workflow_dispatch") && !allowed.includes(file));
  assert.deepEqual(found.map(({ file }) => file), []);
});

test("the manual-run rule sees an automatic trigger in every form", () => {
  for (const on of [
    "on:\n  push:\n    branches:\n      - main\n  workflow_dispatch:\n",
    "on:\n  workflow_dispatch:\n  schedule:\n    - cron: \"17 9 * * *\"\n",
    "on:\n  workflow_run: # after CI\n    workflows: [CI]\n",
    "on:\n  - workflow_dispatch\n  - push\n",
    "on: [push, workflow_dispatch]\n",
    "on: [workflow_dispatch,\n  push]\n",
    "on: [\n  workflow_dispatch, push]\n",
    "on: push\n",
    "on: { push: { branches: [main] } }\n",
  ]) {
    assert.notDeepEqual(triggers(`name: x\n\n${on}\njobs:\n`), ["workflow_dispatch"], on);
  }
  assert.deepEqual(triggers("on:\n  workflow_dispatch:\n    inputs:\n      push:\n        type: string\n\njobs:\n"), [
    "workflow_dispatch",
  ]);
});

test("a run that stops before it deploys leaves the production status of its commit alone", () => {
  const publish = jobs(workflow("deploy-production.yml"));
  assert.match(header(publish["status"]), /^ {4}if: .*needs\.deploy\.outputs\.started == 'true'/m);
  assert.match(header(publish.deploy), /^ {6}started: \$\{\{ steps\.production\.outputs\.started \}\}$/m);
  // The mark comes right before the first step that changes production, so a failed install or check before it is no deploy.
  const all = steps(publish.deploy);
  const mark = all.findIndex((text) => text.includes('run: echo "started=true" >> "$GITHUB_OUTPUT"') && /id: production$/m.test(text));
  assert.equal(mark, all.findIndex((text) => text.includes("production_app_pool.py")) - 1);
  assert.doesNotMatch(all[mark], /^ {8}["']?(?:if|continue-on-error)["']?\s*:/m);
});

test("a release stops unless its commit is the head of main with a passed Check", (t) => {
  const bin = mkdtempSync(join(tmpdir(), "release-gate-"));
  t.after(() => rmSync(bin, { recursive: true }));
  writeFileSync(
    join(bin, "gh"),
    '#!/usr/bin/env bash\ncase $2 in\n  */commits/main) cat "$MAIN" ;;\n  */check-runs\\?check_name=Check*) echo "$CHECKS"; [[ -z $NEXT ]] || echo "$NEXT" > "$MAIN" ;;\n  *) exit 1 ;;\nesac\n',
    { mode: 0o755 },
  );
  const sha = "a".repeat(40);
  // `next` is where main moves to while the gate reads the Check.
  const gateWhile = (next, main, ...check_runs) => {
    writeFileSync(join(bin, "main"), main && JSON.stringify({ sha: main }));
    return spawnSync("bash", [join(__dirname, "release-gate.sh")], {
      encoding: "utf8",
      env: {
        PATH: `${bin}:${process.env.PATH}`,
        GITHUB_REPOSITORY: "o/r",
        GITHUB_SHA: sha,
        MAIN: join(bin, "main"),
        NEXT: next && JSON.stringify({ sha: next }),
        CHECKS: JSON.stringify({ check_runs }),
      },
    });
  };
  const gate = (...answers) => gateWhile("", ...answers);
  const passed = { status: "completed", conclusion: "success" };
  assert.equal(gate(sha, passed).status, 0);
  const moved = gate("b".repeat(40), passed);
  assert.equal(moved.status, 1);
  assert.match(moved.stdout, /main is at b{40}/);
  assert.equal(gateWhile("b".repeat(40), sha, passed).status, 1, "main moved while the gate read the Check");
  for (const [name, stopped] of Object.entries({
    failed: gate(sha, { status: "completed", conclusion: "failure" }),
    "still running": gate(sha, { status: "in_progress", conclusion: null }),
    "one of two failed": gate(sha, passed, { status: "completed", conclusion: "failure" }),
    missing: gate(sha),
    "unreadable main": gate("", passed),
  })) {
    assert.notEqual(stopped.status, 0, `a release starts with a Check that is ${name}`);
  }
});

// The gate counts only as a step of its own that always runs and whose failure stops the job.
const gateStep = (step) =>
  /^ {8}run: bash \.github\/scripts\/release-gate\.sh$/m.test(step) && !otherShell(step) && !/^(?: {8})?["']?(?:if|continue-on-error)["']?\s*:/m.test(step);

function ungatedJobs(text) {
  return Object.entries(jobs(text))
    .filter(([, block]) => {
      const all = steps(block);
      const secret = all.findIndex((step) => /\$\{\{(?:(?!\}\}).)*\bsecrets\b/i.test(step));
      const gate = all.findIndex(gateStep);
      return secret >= 0 && (gate < 0 || gate >= secret || (/^ {4}["']?continue-on-error["']?\s*:/m.test(header(block)) || otherShell(text.split(/^jobs:/m)[0]) || otherShell(header(block))));
    })
    .map(([name]) => name);
}

test("each production job checks its commit before it reads a secret", () => {
  const text = workflow("deploy-production.yml");
  assert.deepEqual(ungatedJobs(text), []);
  const run = "        run: bash .github/scripts/release-gate.sh\n";
  for (const broken of [
    "",
    `        if: false\n${run}`,
    `        continue-on-error: true\n${run}`,
    `        shell: echo {0}\n${run}`,
    `        "continue-on-error": true\n${run}`,
    `        'if': false\n${run}`,
    `${run}        env:\n          TOKEN: \${{ secrets.TOKEN }}\n`,
    `${run}        env:\n          TOKEN: \${{ secrets['TOKEN'] }}\n`,
    `${run}        env:\n          ALL: \${{ toJSON(secrets) }}\n`,
  ]) {
    assert.notDeepEqual(ungatedJobs(text.replace(run, broken)), [], broken || "the gate removed");
  }
  const shell = "defaults:\n  run:\n    shell: echo {0}\n";
  for (const broken of [text.replace(/^jobs:/m, `${shell}$&`), text.replace(/^ {4}steps:/gm, `${shell.replace(/^/gm, "    ").trimEnd()}\n$&`)]) {
    assert.notDeepEqual(ungatedJobs(broken), [], "a shell that does not run the gate");
  }
});

test("a deploy checks its migrations against every release that can be live, not against the merge before", (t) => {
  const block = jobs(workflow("deploy-production.yml"))["deploy"];
  assert.match(block, /fetch-depth: 0/, "the live release is not in a shallow checkout");
  assert.match(block, /^ {6}actions: read\b/m, "the deploy runs are unreadable");
  const all = steps(block);
  const check = all.findIndex((step) => step.includes("live-release.sh"));
  assert.ok(check > all.findIndex((step) => step.includes("release-gate.sh")), "no check follows the release gate");
  assert.doesNotMatch(all[check], /^(?: {8})?["']?(?:if|continue-on-error)["']?\s*:/m);
  assert.ok(all.slice(0, check).every((step) => !/\$\{\{(?:(?!\}\}).)*\bsecrets\b/i.test(step)), "a step before the check reads a secret");
  const script = /^ {8}run: \|\n((?: {10}.*\n)+)/m.exec(all[check])[1].replace(/^ {10}/gm, "");

  const repo = mkdtempSync(join(tmpdir(), "live-release-"));
  t.after(() => rmSync(repo, { recursive: true }));
  const git = (...args) => {
    const done = spawnSync("git", ["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "core.hooksPath=/dev/null", "-c", "commit.gpgSign=false", ...args], { cwd: repo, encoding: "utf8" });
    assert.equal(done.status, 0, done.stderr);
    return done.stdout.trim();
  };
  const commit = (files) => {
    for (const [file, text] of Object.entries(files)) {
      spawnSync("mkdir", ["-p", join(repo, file, "..")]);
      writeFileSync(join(repo, file), text);
    }
    git("add", "-A");
    git("commit", "--allow-empty", "-qm", "x");
    return git("rev-parse", "HEAD");
  };
  git("init", "-q");
  const scripts = Object.fromEntries(
    [".github/scripts/live-release.sh", ".github/scripts/removed-migrations.cjs", ".github/scripts/migration_rollback_safe.py"].map((file) => [file, readFileSync(join(__dirname, "../..", file), "utf8")]),
  );
  const { createHash } = require("node:crypto");
  const manifest = (...files) =>
    files.map((file) => `[[migration]]\nfile = "${file}"\ntarget = "app"\nsha256 = "${createHash("sha256").update(readFileSync(join(repo, "migrations", file))).digest("hex")}"\n`).join("\n");
  commit({ ...scripts, "workers/a.rs": "SELECT id FROM things\n", "migrations/0001_things.sql": "CREATE TABLE things (id TEXT, live_col TEXT);\n" });
  const before = commit({ "migrations/manifest.toml": manifest("0001_things.sql") });
  const reads = commit({ "workers/a.rs": "SELECT live_col FROM things\n" });
  // GitHub names the step that decides whether a deploy goes on, so its name has to be the one the script looks for.
  const liveCheck = /^check="(.+)"$/m.exec(scripts[".github/scripts/live-release.sh"])?.[1] ?? "Check the migrations against the live release";
  const named = `      - name: ${liveCheck}\n`;
  assert.ok(block.includes(named), "the script looks for another step");
  const stopped = commit({ "workers/a.rs": "SELECT id FROM things\n", ".github/workflows/deploy-production.yml": named });
  const drops = commit({ "migrations/0002_drop.sql": "ALTER TABLE things DROP COLUMN live_col;\n" });
  writeFileSync(
    join(repo, ".git/gh"),
    '#!/usr/bin/env bash\n[[ -z $BROKEN || $2 != *"$BROKEN"* ]] || exit 1\npath=${2#repos/o/r/}\nif [[ $path == *created=* ]]; then\n  [[ -z $EMPTY ]] || exit 0\n  range=${path#*created=} range=${range%%&*} range=${range/"%3C%3D"/0..}\n  jq -c --arg from "${range%..*}" --arg to "${range#*..}" --argjson all "$([[ $* == *--paginate* ]] && echo true || echo false)" "[.runs[] | select(.created_at >= \\$from and .created_at <= \\$to)] | sort_by(.created_at) | reverse | (length + (\\$ENV.UNLISTED | tonumber)) as \\$total | range(0; if \\$all then ([length, 1] | max) else 1 end; 100) as \\$i | {total_count: \\$total, workflow_runs: .[\\$i:\\$i + 100]}" <<<"$ANSWERS"\n  exit\nfi\nif [[ $path == */statuses* ]]; then none="[]"; else none="{\\"total_count\\": 0, \\"workflow_runs\\": []}"; fi\njq -c --arg path "${path%[?&]per_page=*}" --argjson none "$none" ".[\\$path] // \\$none" <<<"$ANSWERS"\n',
    { mode: 0o755 },
  );
  writeFileSync(
    join(repo, ".git/curl"),
    '#!/usr/bin/env bash\nfor url; do :; done\npath=${url##*/scripts/}\n[[ -z $BROKEN || $path != *"$BROKEN"* ]] || exit 22\nkey=${path#*/}\n[[ $key != deployments || -z $ONLY || ${path%%/*} == "$ONLY" ]] || key=unchanged\njq -ec --arg key "$key" ".[\\$key]" <<<"$SERVING"\n',
    { mode: 0o755 },
  );
  // The newest success serves, and `back` serves next to it after a rollback by hand. A version was uploaded inside the
  // run that deployed it, or by hand, when no run was going on.
  const serving = (states, { back, by = "version_upload", hand = false, ended = "success", rerun = false, busy = false, twin, other, during, stuck, gap, earlier, lost, late, blank } = {}) => {
    const live = git("rev-list", "HEAD").split("\n").filter((sha) => states[sha]?.includes("success"));
    const github = {};
    // Each attempt is when it started and when it ended.
    let id = 1000;
    const ran = (head_sha, from, to, conclusion = "success", attempts = [[from, to]]) => {
      id++;
      for (const [n, [run_started_at, updated_at]] of attempts.entries()) github[`actions/runs/${id}/attempts/${n + 1}`] = { status: "completed", run_started_at, updated_at };
      return { id, run_attempt: attempts.length, head_sha, status: "completed", conclusion, created_at: from, updated_at: to };
    };
    const runs = lost ? [] : live.map((sha) => ran(sha, "2026-01-01T00:00:00Z", "2026-01-01T00:15:00Z"));
    if (late) runs.push({ ...ran(late, "2026-01-02T00:12:00Z", "2026-01-02T00:15:00Z"), created_at: "2026-01-02T00:00:00Z" });
    if (blank) runs.push({ ...ran(live[0], "2026-01-02T00:05:00Z", "2026-01-02T00:06:00Z"), [blank]: undefined });
    if (stuck) runs.push({ id: 1, run_attempt: 1, head_sha: stuck, status: "queued", created_at: "2026-01-01T00:00:00Z", updated_at: "2026-01-01T00:00:00Z" });
    // Later runs that fill the first page of GitHub's answer.
    if (busy) runs.push(...Array.from({ length: 100 }, () => ran(live[0], "2026-01-02T00:05:00Z", "2026-01-02T00:06:00Z")));
    const cloudflare = {};
    const items = [];
    const version = (id, number, code, day, trigger, run) => {
      const annotations = { "workers/triggered_by": trigger };
      items.unshift({ id, number, annotations });
      cloudflare[`versions/${id}`] = { result: { number, resources: { script: { etag: code } }, metadata: { created_on: `2026-01-0${day}T00:10:00.123456Z` }, annotations } };
      if (run) runs.push(ran(code, `2026-01-0${day}T00:00:00Z`, `2026-01-0${day}T00:15:00Z`, ended));
    };
    const secret = back && by === "secret";
    if (twin) {
      version("twin", 5, back, 1, "upload", false);
      if (lost !== "twin") runs.push(ran(twin, "2026-01-01T00:00:00Z", "2026-01-01T00:15:00Z"));
    }
    if (other) {
      version("other", 6, other, 1, "upload", false);
      runs.push(ran(other, "2026-01-01T00:00:00Z", "2026-01-01T00:15:00Z"));
    }
    if (during) runs.push(ran(during, "2026-01-04T00:00:00Z", "2026-01-04T00:15:00Z"));
    if (secret) version("source", 10, back, 2, "upload", !rerun && lost !== "source");
    if (back && !secret) version("back", 20, back, 2, by, !hand && !rerun && !earlier);
    const day = (date) => [`${date}T00:00:00Z`, `${date}T00:15:00Z`];
    const again = (sha, ...days) => runs.push(ran(sha, day(days[0])[0], day(days.at(-1))[1], "failure", days.map(day)));
    if (back && rerun) again(back, "2025-12-10", "2026-01-02");
    if (back && earlier) again(back, "2026-01-02", "2026-01-05");
    if (gap) again(gap, "2026-01-02", "2026-01-04");
    if (live.length) version("now", 30, live[0], 3, "upload", true);
    if (secret) version("back", 40, back, 4, by, false);
    const list = (names) => ({ result: { deployments: [{ versions: names.map((name) => ({ version_id: name, percentage: 50 })) }] } });
    const names = [...(live.length ? ["now"] : []), ...(back ? ["back"] : [])];
    Object.assign(cloudflare, { deployments: list(names), unchanged: list(["now"]), "versions?per_page=100": { result: { items } } });
    return { cloudflare, github: { ...github, runs } };
  };
  // A started deploy is a commit, or a commit with what its migration check said in each attempt.
  const answers = (states, started) => {
    const all = {};
    for (const [sha, list] of Object.entries(states)) {
      all[`commits/${sha}/statuses`] = list.map((state) => ({ context: "deploy / production", ...(state === "superseded" ? { state: "success", description: "Superseded by a newer main deploy." } : { state }) }));
    }
    for (const [id, run] of (started ?? []).entries()) {
      const { sha = run, checks = ["success"], status = "completed", listed = checks, unlisted = {} } = run;
      all[`actions/workflows/deploy-production.yml/runs?head_sha=${sha}`] = {
        total_count: 1 + (unlisted.runs ?? 0),
        workflow_runs: [{ id, status, run_attempt: checks.length }],
      };
      all[`actions/runs/${id}/jobs?filter=all`] = {
        total_count: listed.length * 2 + (unlisted.jobs ?? 0),
        jobs: listed.flatMap((conclusion, attempt) => [
          { run_attempt: attempt + 1, conclusion: "failure", steps: [{ name: "Checkout", conclusion: "success" }, { name: liveCheck, conclusion }] },
          { run_attempt: attempt + 1, conclusion: "skipped", steps: [] },
        ]),
      };
    }
    if (!started) {
      for (const sha of git("rev-list", "HEAD").split("\n")) {
        all[`actions/workflows/deploy-production.yml/runs?head_sha=${sha}`] = {};
      }
    }
    return all;
  };
  const deploy = (states, broken = "", started = [], run = script, base = "", hand = {}) =>
    spawnSync("bash", ["-e", "-c", run], {
      cwd: repo,
      encoding: "utf8",
      env: {
        PATH: `${join(repo, ".git")}:${process.env.PATH}`,
        GITHUB_REPOSITORY: "o/r",
        BROKEN: broken,
        EMPTY: hand.empty ? "1" : "",
        UNLISTED: String(hand.unlisted ?? 0),
        MIGRATIONS_BASE_REF: base,
        ANSWERS: JSON.stringify({ ...answers(states, started), ...serving(states, hand).github }),
        SERVING: JSON.stringify(serving(states, hand).cloudflare),
        ONLY: hand.only ?? "",
        CLOUDFLARE_ACCOUNT_ID: "account",
        CLOUDFLARE_API_TOKEN: "token",
        API_WORKER: "API_WORKER",
        CONSOLE_WORKER: "CONSOLE_WORKER",
      },
    });
  const batch = deploy({ [reads]: ["success"] });
  assert.notEqual(batch.status, 0, "a column goes while the live release still reads it");
  assert.match(batch.stdout + batch.stderr, /live_col/);
  assert.notEqual(deploy({ [stopped]: ["failure"], [reads]: ["success"] }).status, 0, "a failed deploy counts as live");
  const skipped = deploy({ [stopped]: ["superseded"], [reads]: ["success"] }, "", [], "bash .github/scripts/live-release.sh");
  assert.ok(skipped.stdout.split("\n").includes(reads), "a commit that a newer deploy skipped counts as live");
  const next = deploy({ [stopped]: ["success"], [reads]: ["success"] });
  assert.equal(next.status, 0, next.stdout + next.stderr);
  assert.equal(deploy({ [stopped]: ["failure", "success"] }).status, 0, "a later failed run hides the live release");
  assert.equal(deploy({ [drops]: ["success"] }).status, 0, "the live release cannot be deployed again");
  assert.notEqual(deploy({}).status, 0, "a deploy goes on without a known live release");
  assert.notEqual(deploy({ [stopped]: ["success"] }, drops).status, 0, "a deploy goes on when GitHub does not answer");
  assert.equal(deploy({ [before]: ["success"] }).status, 0, "a merge that was never deployed counts as live");
  for (const states of [{}, { [reads]: ["failure"] }]) {
    const lost = deploy({ ...states, [before]: ["success"] }, "", [reads]);
    assert.notEqual(lost.status, 0, "a column goes while a deploy without a recorded success can still read it");
    assert.match(lost.stdout + lost.stderr, /live_col/);
  }
  assert.equal(deploy({ [stopped]: ["success"] }, "", [reads]).status, 0, "a deploy before the live release counts as live");
  assert.notEqual(deploy({ [before]: ["success"] }, "", null).status, 0, "a deploy goes on when the deploy runs are unreadable");

  // A rollback by hand puts an older release back. GitHub still calls the newer one the last success.
  const releases = { [reads]: ["success"], [stopped]: ["success"] };
  const after = (hand, broken) => deploy(releases, broken, [], script, "", hand);
  assert.equal(after({}).status, 0, "a drop that no serving version reads is refused");
  const workers = [...script.matchAll(/live-release\.sh((?: [^\s)]+)*)\)/g)].flatMap(([, list]) => list.trim().split(" ")).map((name) => name.replace(/["$]|:.*/g, ""));
  assert.deepEqual(workers, ["nntune-mb-production", "nntune-stream", "nntune-api", "nntune-web"], "the deploy ships other Workers than the check asks for");
  for (const only of workers) {
    const rolled = after({ back: reads, only });
    assert.notEqual(rolled.status, 0, `a column goes while a rollback of ${only} still reads it`);
    assert.match(rolled.stdout + rolled.stderr, /live_col/);
  }
  const unknown = after({ back: stopped, hand: true });
  assert.notEqual(unknown.status, 0, "a version that no deploy uploaded counts as the newest release");
  assert.match(unknown.stderr, /No deploy uploaded the code/);
  // Another upload of the same code can have a known deploy, but it can have come with another container.
  for (const [why, hand] of Object.entries({
    "the older upload": { back: stopped, by: "secret", twin: reads, lost: "twin" },
    "the newer upload": { back: reads, by: "secret", twin: stopped, lost: "source" },
    "the upload that serves": { back: reads, twin: stopped, hand: true },
  })) {
    const missing = deploy({ [stopped]: ["success"] }, "", [], script, "", hand);
    assert.notEqual(missing.status, 0, `a deploy goes on when GitHub does not know the run of ${why}`);
    assert.match(missing.stderr, /not every upload of it has a known deploy/, why);
  }
  assert.equal(deploy({ [stopped]: ["success"] }, "", [], script, "", { back: stopped, by: "secret", twin: stopped }).status, 0, "two uploads with known deploys stop a safe drop");
  // A changed secret makes a new version of older code, so the upload of that code tells which releases it can be.
  for (const [why, hand] of Object.entries({
    "after a hundred later runs": { back: reads, by: "secret", busy: true },
    "from a deploy that failed later": { back: reads, by: "secret", ended: "failure" },
    "that two releases share": { back: stopped, by: "secret", twin: reads },
    "when the secret changed during another deploy": { back: reads, by: "secret", during: stopped },
    "from the first attempt of a run that started again later": { back: reads, earlier: true },
    "from a run that started again after a hundred others": { back: reads, rerun: true, busy: true },
  })) {
    const hidden = deploy({ [stopped]: ["success"] }, "", [], script, "", hand);
    assert.notEqual(hidden.status, 0, `a column goes while Cloudflare serves code ${why}`);
    assert.match(hidden.stdout + hidden.stderr, /live_col/, why);
  }
  assert.equal(after({ back: stopped, by: "secret", other: reads }).status, 0, "a changed secret stops a deploy although its code is known");
  assert.notEqual(after({ unlisted: 1 }).status, 0, "a deploy goes on when GitHub does not list every run");
  for (const broken of ["/deployments", "/versions/", "created=", "created=2025-12-02"]) {
    assert.notEqual(after({}, broken).status, 0, `a deploy goes on when ${broken} does not answer`);
  }
  assert.equal(after({ gap: reads }).status, 0, "a run counts as serving although the upload came between its attempts");
  assert.notEqual(after({ gap: reads }, "/attempts/").status, 0, "a deploy goes on when the attempts of a run are unreadable");
  const early = deploy({ [stopped]: ["success"] }, "", [], script, "", { back: stopped, hand: true, late: stopped });
  assert.match(early.stderr, /No deploy uploaded the code/, "an upload counts for a run that had not started yet");
  for (const bad of ["updated_at", "status"]) assert.notEqual(after({ blank: bad }).status, 0, `a deploy goes on when a run has no ${bad}`);
  assert.match(after({ empty: true }).stderr, /Could not find out which release is live/, "a deploy goes on when GitHub answers nothing");
  assert.equal(after({ stuck: reads }).status, 0, "a deploy that never started counts as serving");
  // A drop that is applied already must not stop the deploy that brings newer code back.
  for (const hand of [{ back: reads }, { back: reads, by: "secret" }]) {
    const past = deploy({ ...releases, [drops]: ["success"] }, "", [], script, "", hand);
    assert.equal(past.status, 0, `a rollback past an applied drop stops every deploy: ${past.stdout}${past.stderr}`);
  }
  // The check also reads the code of this commit, so a Worker whose source did not change since needs no older release.
  const asks = (worker) => deploy(releases, "", [], `bash .github/scripts/live-release.sh ${worker}`, "", { back: reads }).stdout.trim().split("\n").length === 3;
  assert.equal(asks("one"), true, "the release that serves again is missing");
  assert.equal(asks("one:workers"), true, "a Worker with other source than this commit is left out");
  assert.equal(asks("one:docs"), false, "a Worker with the source of this commit still counts as older");

  // A merge is no release: the pull request that takes the drop out again has to pass CI, or no deploy can start any more.
  const gateFiles = Object.fromEntries([".github/scripts/migrations_gate.py", ".github/scripts/migration_history.py"].map((file) => [file, readFileSync(join(__dirname, "../..", file), "utf8")]));
  const merged = commit({ ...gateFiles, "migrations/manifest.toml": manifest("0001_things.sql", "0002_drop.sql") });
  const list = { "migrations/manifest.toml": manifest("0001_things.sql") };
  const runs = [...workflow("ci.yml").matchAll(/^ {8}run: (?:\|\n((?: {10}.*\n)+)|(.*)\n)/gm)].map(([, lines, line]) => lines ?? line);
  const ci = runs.find((run) => run.includes('python3 .github/scripts/migrations_gate.py --root . --base-ref "$MIGRATIONS_BASE_REF"')).replace(/^ {10}/gm, "");
  git("rm", "-q", "migrations/0002_drop.sql");
  commit(list);
  const revert = (states, broken, started) => deploy(states, broken, started, ci, merged);
  const undone = revert({ [reads]: ["success"] });
  assert.equal(undone.status, 0, `a drop that was never deployed cannot be reverted: ${undone.stdout}${undone.stderr}`);
  assert.notEqual(revert({ [reads]: ["success"] }, "", [merged]).status, 0, "a migration that a deploy can have applied goes");
  assert.notEqual(revert({ [reads]: ["success"] }, merged).status, 0, "a migration goes when GitHub does not answer");

  // The live check stopped a deploy of the drop before it changed anything. That deploy must not stand in the way of the revert.
  const live = { [reads]: ["success"] };
  const refusedRun = (checks, more) => revert(live, "", [{ sha: merged, checks, ...more }]);
  const names = (checks, more, sha = merged) => {
    const run = deploy(live, "", [{ sha, checks, ...more }], "bash .github/scripts/live-release.sh");
    assert.equal(run.status, 0, run.stdout + run.stderr);
    return run.stdout.split("\n").includes(sha);
  };
  for (const checks of [["failure"], ["skipped"], ["cancelled"], ["failure", "failure"]]) {
    const refused = refusedRun(checks);
    assert.equal(refused.status, 0, `a deploy that was stopped (${checks}) blocks its revert: ${refused.stdout}${refused.stderr}`);
    assert.equal(names(checks), false, `a deploy that was stopped (${checks}) counts as live`);
  }
  for (const [why, checks, more, sha] of [
    ["passed the check", ["success"]],
    ["passed it before a retry was stopped", ["success", "failure"]],
    ["passed it in a retry", ["failure", "success"]],
    ["lost its runner", [null]],
    ["is still running", ["failure"], { status: "in_progress" }],
    ["has an attempt that GitHub does not list", ["failure", "failure"], { listed: ["failure"] }],
    ["has a job that GitHub does not list", ["failure"], { unlisted: { jobs: 1 } }],
    ["has a run that GitHub does not list", ["failure"], { unlisted: { runs: 1 } }],
    ["had no such check yet", ["failure"], {}, reads],
  ]) {
    if (sha) assert.equal(deploy({ [before]: ["success"] }, "", [{ sha, checks, ...more }], "bash .github/scripts/live-release.sh").stdout.split("\n").includes(sha), true, `a deploy that ${why} does not count as live`);
    else assert.equal(names(checks, more), true, `a deploy that ${why} does not count as live`);
  }
  assert.notEqual(deploy(live, "/jobs", [{ sha: merged, checks: ["failure"] }]).status, 0, "a deploy goes on when the jobs of a run are unreadable");

  // Code that stays can need what a merged migration adds. The live release is `stopped`, and `more` is another merge.
  const clean = git("rev-parse", "HEAD");
  const listed = (...files) => ({ "migrations/manifest.toml": manifest(...files) });
  const more = { "workers/b.rs": "SELECT 1\n" };
  const takeOut = (sql, stays, broken) => {
    git("reset", "-q", "--hard", clean);
    commit({ "migrations/0002_next.sql": sql, ...stays });
    const both = commit(listed("0001_things.sql", "0002_next.sql"));
    git("rm", "-q", "migrations/0002_next.sql");
    commit(listed("0001_things.sql"));
    return deploy({ [stopped]: ["success"] }, broken, [], ci, both);
  };
  const column = "ALTER TABLE things ADD COLUMN generation INTEGER NOT NULL DEFAULT 0;\n";
  const index = "CREATE UNIQUE INDEX things_id ON things (id);\n";
  const reader = (text) => ({ "workers/a.rs": `${text}\n` });
  for (const [why, sql, stays] of [
    ["adds a column that the code reads", column, reader("SELECT generation FROM things")],
    ["adds a table that the code reads", "CREATE TABLE extra (id TEXT);\n", reader("SELECT id FROM extra")],
    ["renames a column that the code reads", "ALTER TABLE things RENAME COLUMN live_col TO new_col;\n", reader("SELECT new_col FROM things")],
    ["adds an index that the code relies on", index, reader("INSERT INTO things (id) VALUES (1) ON CONFLICT (id) DO NOTHING")],
    ["drops one column and adds another", `ALTER TABLE things DROP COLUMN live_col;\n${column}`, reader("SELECT generation FROM things")],
    ["hides an addition behind a comment", `-- '\n${column}-- '\n`, reader("SELECT generation FROM things")],
    ["adds a column that no code names", column, more],
    ["writes rows", "INSERT INTO things (id) VALUES ('a');\n", more],
  ]) {
    const partial = takeOut(sql, stays);
    assert.notEqual(partial.status, 0, `a migration goes that ${why}`);
    assert.match(partial.stdout, /Keep this migration/, `${why}: ${partial.stdout}${partial.stderr}`);
  }
  for (const [why, sql, stays] of [
    ["only drops a column", "-- Unused.\nALTER TABLE things DROP COLUMN live_col;\n", more],
    ["adds an index, with all code as in the live release", index, {}],
  ]) {
    const whole = takeOut(sql, stays);
    assert.equal(whole.status, 0, `a migration has to stay that ${why}: ${whole.stdout}${whole.stderr}`);
  }
  // Only what the same database still gets in the same order is kept. Both sides are what follows the first migration.
  const single = { "0002_next.sql": column };
  const swap = (why, from, to) => {
    git("reset", "-q", "--hard", clean);
    const put = (files) => {
      commit(Object.fromEntries(Object.entries(files).map(([file, sql]) => [file.startsWith("/") ? file.slice(1) : `migrations/${file}`, sql])));
      const entries = (file) => manifest(file).replace('"app"', `"${/mirror/.test(why) && file === "0002_next.sql" && files === to ? "mirror" : "app"}"`);
      return commit({ "migrations/manifest.toml": ["0001_things.sql", ...Object.keys(files).filter((file) => /^\d/.test(file) && !(files === to && /unlisted/.test(why)))].map(entries).join("\n") });
    };
    commit(reader("SELECT generation FROM things"));
    const both = put(from);
    for (const file of Object.keys(from)) if (!to[file]) git("rm", "-q", `migrations/${file}`);
    put(to);
    return deploy({ [stopped]: ["success"] }, "", [], `node .github/scripts/removed-migrations.cjs ${both} ${stopped} migrations`);
  };
  const fill = "UPDATE things SET generation = 1;\nUPDATE things SET generation = 2;\n";
  const dropped = "ALTER TABLE things DROP COLUMN generation;\n";
  for (const [why, from, to] of [
    ["leaves a copy in the docs", single, { "/docs/design/schema.sql": column }],
    ["leaves a copy without a number", single, { "next.sql": column }],
    ["gives the migration to the mirror database", single, { ...single }],
    ["leaves the file unlisted", single, { ...single }],
    ["has an older twin that was dropped again", { ...single, "0003_drop.sql": dropped, "0004_again.sql": column }, { ...single, "0003_drop.sql": dropped }],
    ["now comes before the drop", { "0002_drop.sql": dropped, "0003_next.sql": column }, { "0002_next.sql": column, "0003_drop.sql": dropped }],
    ["is used after the drop now", { ...single, "0003_fill.sql": fill, "0004_drop.sql": dropped }, { ...single, "0003_drop.sql": dropped, "0004_fill.sql": fill }],
    ["has other spaces in a quoted name", { "0002_next.sql": 'ALTER TABLE things ADD COLUMN "full  name" TEXT;\n' }, { "0002_next.sql": 'ALTER TABLE things ADD COLUMN "full name" TEXT;\n' }],
    ["has other spaces in a value", { "0002_next.sql": "INSERT INTO things (id) VALUES ('a  b');\n" }, { "0002_next.sql": "INSERT INTO things (id) VALUES ('a b');\n" }],
    ["has other spaces next to a semicolon in a value", { "0002_next.sql": "INSERT INTO things (id) VALUES ('a ; b');\n" }, { "0002_next.sql": "INSERT INTO things (id) VALUES ('a;b');\n" }],
    ["was replaced in its file", single, { "0002_next.sql": index }],
  ]) {
    const moved = swap(why, from, to);
    assert.notEqual(moved.status, 0, `the code loses a column when its migration ${why}`);
    assert.match(moved.stdout, /Keep this migration/, `${why}: ${moved.stderr}`);
  }
  for (const [why, from, to] of [
    ["has another name", single, { "0003_next.sql": column }],
    ["has a new comment", single, { "0002_next.sql": `-- For the counter.\n${column}` }],
    ["loses a drop with a time limit", { "0002_drop.sql": "SET lock_timeout = '5s';\nALTER TABLE things DROP COLUMN live_col;\n" }, {}],
    ["is split", { "0002_next.sql": `BEGIN;\n${column}${index}COMMIT;\n` }, { "0002_next.sql": column, "0003_index.sql": index }],
  ]) {
    const same = swap(why, from, to);
    assert.equal(same.status, 0, `a migration is refused although it only ${why}: ${same.stdout}${same.stderr}`);
  }
  // SQL that stays can need it too, also when the code is that of the live release.
  const trigger = "CREATE TRIGGER note AFTER INSERT ON things BEGIN INSERT INTO history (id) VALUES (NEW.id); END;\n";
  const history = "CREATE TABLE history (id TEXT);\n";
  const unused = "ALTER TABLE things DROP COLUMN live_col;\n";
  const pending = (from, keep, code, how = ci) => {
    git("reset", "-q", "--hard", clean);
    const files = Object.keys(from);
    commit({ ...Object.fromEntries(files.map((file) => [`migrations/${file}`, from[file]])), ...code });
    const both = commit(listed("0001_things.sql", ...files));
    for (const file of files) if (!keep.includes(file)) git("rm", "-q", `migrations/${file}`);
    commit(listed("0001_things.sql", ...keep));
    return deploy({ [stopped]: ["success"] }, "", [], how.replace("BOTH", both), both);
  };
  for (const code of [{}, more]) {
    const because = `with ${code === more ? "other" : "the live"} code`;
    for (const [why, from, keep] of [
      ["makes the table that a trigger writes to", { "0002_history.sql": history, "0003_note.sql": trigger }, ["0003_note.sql"]],
      ["drops what a later one adds again", { "0002_drop.sql": unused, "0003_again.sql": "ALTER TABLE things ADD COLUMN live_col TEXT;\n" }, ["0003_again.sql"]],
      ["drops a table whose index name a later one uses", { "0002_a.sql": "CREATE TABLE history (id TEXT);\nCREATE INDEX by_id ON history (id);\n", "0003_drop.sql": "DROP TABLE history;\n", "0004_b.sql": "CREATE INDEX by_id ON things (id);\n" }, ["0002_a.sql", "0004_b.sql"]],
      ["drops what other tables hold on to", { "0002_drop.sql": "DROP TABLE history CASCADE;\n", "0003_other.sql": "CREATE TABLE other (id TEXT);\n" }, ["0003_other.sql"]],
      ["drops the table that a later one makes again", { "0002_drop.sql": "DROP TABLE IF EXISTS history;\n", "0003_history.sql": history }, ["0003_history.sql"]],
    ]) {
      const partial = pending(from, keep, code);
      assert.notEqual(partial.status, 0, `a migration goes that ${why}, ${because}`);
      assert.match(partial.stdout, /Keep this migration/, `${why}, ${because}: ${partial.stdout}${partial.stderr}`);
    }
    const apart = pending({ "0002_drop.sql": unused, "0003_history.sql": history }, ["0003_history.sql"], code, `node .github/scripts/removed-migrations.cjs BOTH ${stopped} migrations`);
    assert.equal(apart.status, 0, `a drop has to stay that no later migration builds on, ${because}: ${apart.stdout}${apart.stderr}`);
  }
  const taken = pending({ "0002_drop.sql": unused }, [], more, `both=BOTH; node .github/scripts/removed-migrations.cjs $both "${stopped} $both" migrations`);
  assert.notEqual(taken.status, 0, "a drop goes that a deploy may have applied");
  assert.match(taken.stdout, /Keep this migration/, taken.stderr);
  const whole = pending({ "0002_history.sql": history, "0003_note.sql": trigger }, [], {});
  assert.equal(whole.status, 0, `a full revert is refused: ${whole.stdout}${whole.stderr}`);
  // CI asks this for a file that is edited in place too.
  git("reset", "-q", "--hard", clean);
  commit({ "migrations/0002_next.sql": column, ...reader("SELECT generation FROM things") });
  const added = commit(listed("0001_things.sql", "0002_next.sql"));
  commit({ "migrations/0002_next.sql": index });
  commit(listed("0001_things.sql", "0002_next.sql"));
  assert.notEqual(deploy({ [stopped]: ["success"] }, "", [], ci, added).status, 0, "CI lets an edit take out what the code needs");
  assert.notEqual(takeOut(column, more, "/statuses").status, 0, "a migration goes when the live release is unknown");
  git("reset", "-q", "--hard", clean);

  // Main reads the column again and nothing is deployed yet. A drop now breaks the code that the same deploy ships.
  commit({ "workers/a.rs": "SELECT live_col FROM things\n" });
  commit({ "migrations/0002_drop.sql": "ALTER TABLE things DROP COLUMN live_col;\n" });
  assert.notEqual(deploy({ [before]: ["success"] }).status, 0, "a deploy drops a column that its own code reads");
});

test("every job that checks out code does not keep the token unless it pushes", () => {
  for (const { file, text } of workflows) {
    for (const [name, block] of Object.entries(jobs(text))) {
      for (const step of steps(block)) {
        if (!/uses: actions\/checkout@/.test(step)) continue;
        if (/persist-credentials: true/.test(step)) {
          assert.ok(canWrite(block), `${file} ${name} keeps checkout credentials but never writes`);
        }
      }
    }
  }
});

const { spawnSync } = require("node:child_process");
const { mkdtempSync, rmSync, writeFileSync } = require("node:fs");
const { tmpdir } = require("node:os");

const REPO_ROOT = join(__dirname, "..", "..");
const PINNED_RUST = /^\d+\.\d+\.\d+(?:-[a-z0-9_]+-[a-z0-9_-]+)?$/;
const RUST_TOOLCHAIN_ACTION =
  /^(?:dtolnay\/rust-toolchain|actions-rs\/toolchain|actions-rust-lang\/setup-rust-toolchain|moonrepo\/setup-rust)(?:@|$)/i;
const SETUP_RUST_CHANNEL = "${{ steps.toolchain.outputs.channel }}";
const RUST_PIN_GUIDANCE =
  "pin Rust in rust-toolchain.toml and install via ./.github/actions/setup-rust, or pass an exact X.Y.Z version";

const actionsDir = join(__dirname, "..", "actions");
function findActions(current, prefix = "") {
  const found = [];
  for (const entry of readdirSync(current, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
    const full = join(current, entry.name);
    const rel = prefix ? `${prefix}/${entry.name}` : entry.name;
    if (entry.isDirectory()) found.push(...findActions(full, rel));
    else if (entry.name === "action.yml" || entry.name === "action.yaml") {
      found.push({ file: rel, text: readFileSync(full, "utf8") });
    }
  }
  return found;
}
const actions = findActions(actionsDir);

function shellCommands(script) {
  const normalized = script.replace(/\\\r?\n/g, " ");
  const commands = [];
  let current = [];
  let token = "";
  let inToken = false;
  let quote = null;
  const flushToken = () => {
    if (!inToken) return;
    current.push(token);
    token = "";
    inToken = false;
  };
  const flushCommand = () => {
    flushToken();
    if (current.length) {
      commands.push(current);
      current = [];
    }
  };
  for (let i = 0; i < normalized.length; i += 1) {
    const ch = normalized[i];
    if (quote === "'") {
      if (ch === "'") quote = null;
      else token += ch;
    } else if (quote === '"') {
      if (ch === "\\" && i + 1 < normalized.length && '"\\$`'.includes(normalized[i + 1])) token += normalized[++i];
      else if (ch === '"') quote = null;
      else token += ch;
    } else if (ch === "#" && !inToken) {
      while (i < normalized.length && normalized[i] !== "\n") i += 1;
      flushCommand();
    } else if (ch === "'" || ch === '"') {
      quote = ch;
      inToken = true;
    } else if (ch === "\\" && i + 1 < normalized.length) {
      token += normalized[++i];
      inToken = true;
    } else if (/\s/.test(ch)) {
      if (ch === "\n") flushCommand();
      else flushToken();
    } else if (ch === ">" && normalized[i + 1] === "&") {
      token += ">&";
      inToken = true;
      i += 1;
    } else if (";|&()".includes(ch)) {
      if ((ch === "&" || ch === "|") && normalized[i + 1] === ch) i += 1;
      flushCommand();
    } else {
      token += ch;
      inToken = true;
    }
  }
  flushCommand();
  return commands;
}

function stripRedirections(args) {
  const cleaned = [];
  for (let i = 0; i < args.length; i += 1) {
    if (/^\d*(?:>>?|<>|<)&?(?:\d+|-)?$/.test(args[i])) {
      if (!/[&]\S+$/.test(args[i]) && !args[i].endsWith(">&-")) i += 1;
      continue;
    }
    if (/^\d*(?:>>?|<)\S+$/.test(args[i])) continue;
    cleaned.push(args[i]);
  }
  return cleaned;
}

function positionalArgs(args, valueFlags) {
  const positionals = [];
  let afterDoubleDash = false;
  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i];
    if (!afterDoubleDash && arg === "--") {
      afterDoubleDash = true;
      continue;
    }
    if (!afterDoubleDash && arg.startsWith("-")) {
      if (valueFlags.has(arg) && !arg.includes("=")) i += 1;
      continue;
    }
    positionals.push(arg);
  }
  return positionals;
}

const SHELL_PREFIXES = new Set(["if", "then", "elif", "else", "do", "while", "until", "!", "exec", "time", "command"]);
const SHELL_ASSIGN_BUILTINS = new Set(["export", "declare", "typeset", "local", "readonly"]);
const INSTALL_FLAGS = new Set(["--profile", "-c", "--component", "-t", "--target"]);
const RUSTUP_SUBCOMMANDS = [
  { match: ["toolchain", "install"], flags: INSTALL_FLAGS, requireArg: true },
  { match: ["toolchain", "add"], flags: INSTALL_FLAGS, requireArg: true },
  { match: ["install"], flags: INSTALL_FLAGS, requireArg: true },
  { match: ["default"], flags: new Set(), allowNone: true },
  { match: ["update"], flags: new Set(), requireArg: true },
  { match: ["override", "set"], flags: new Set(["--path"]), requireArg: true },
  { match: ["run"], flags: new Set(), firstOnly: true },
];

function unpinnedRustInEnvText(text, found) {
  for (const line of text.split(/\r?\n|(?:\\r)?\\n/)) {
    if (!line.includes("RUSTUP_TOOLCHAIN")) continue;
    if (/^\s*RUSTUP_TOOLCHAIN<</.test(line)) {
      found.push("GITHUB_ENV RUSTUP_TOOLCHAIN<<");
      continue;
    }
    const exact = /^\s*RUSTUP_TOOLCHAIN=(.*)$/.exec(line);
    if (exact) {
      const val = exact[1].trim();
      if (!PINNED_RUST.test(val)) found.push(`GITHUB_ENV RUSTUP_TOOLCHAIN=${val}`);
      continue;
    }
    const matches = [...line.matchAll(/\bRUSTUP_TOOLCHAIN=([^\s'"`\\;]+)/g)];
    if (!matches.length) {
      found.push("GITHUB_ENV RUSTUP_TOOLCHAIN");
    } else {
      for (const match of matches) {
        if (!PINNED_RUST.test(match[1])) found.push(`GITHUB_ENV RUSTUP_TOOLCHAIN=${match[1]}`);
      }
    }
  }
}

function unpinnedRustInRun(script) {
  const found = [];
  const commands = shellCommands(script);
  const writesGithubEnv = commands.some((raw) => raw.some((tok) => /\bGITHUB_ENV\b/.test(tok)));
  for (const raw of commands) {
    let i = 0;
    while (i < raw.length) {
      if (SHELL_PREFIXES.has(raw[i])) {
        i += 1;
        continue;
      }
      if (raw[i] === "env") {
        i += 1;
        while (i < raw.length && raw[i].startsWith("-")) i += raw[i] === "-u" || raw[i] === "--unset" ? 2 : 1;
        continue;
      }
      const assign = /^([A-Za-z_]\w*)\+?=(.*)$/.exec(raw[i]);
      if (!assign) break;
      if (assign[1] === "RUSTUP_TOOLCHAIN" && !PINNED_RUST.test(assign[2])) found.push(`RUSTUP_TOOLCHAIN=${assign[2]}`);
      i += 1;
    }
    const tokens = stripRedirections(raw.slice(i));
    if (!tokens.length) continue;

    const cmd = tokens[0].split("/").pop();
    if (SHELL_ASSIGN_BUILTINS.has(cmd)) {
      let afterDoubleDash = false;
      for (const arg of tokens.slice(1)) {
        if (!afterDoubleDash && arg === "--") {
          afterDoubleDash = true;
          continue;
        }
        if (!afterDoubleDash && arg.startsWith("-")) continue;
        const assign = /^RUSTUP_TOOLCHAIN\+?=(.*)$/.exec(arg);
        if (assign && !PINNED_RUST.test(assign[1])) found.push(`${cmd} RUSTUP_TOOLCHAIN=${assign[1]}`);
      }
      continue;
    }

    if (writesGithubEnv) {
      if (cmd === "printf") {
        let idx = 1;
        while (idx < tokens.length && tokens[idx] === "-v") idx += 2;
        if (tokens[idx] === "--") idx += 1;
        const fmt = tokens[idx];
        if (fmt !== undefined) {
          let argIdx = idx + 1;
          do {
            const start = argIdx;
            const rendered = fmt.replace(/%%|%[-+ #0]*\d*(?:\.\d+)?[a-zA-Z]/g, (spec) =>
              spec === "%%" ? "%" : (tokens[argIdx++] ?? ""),
            );
            unpinnedRustInEnvText(rendered, found);
            if (argIdx === start) break;
          } while (argIdx < tokens.length);
        }
      } else {
        for (const tok of raw.slice(i)) {
          if (tok.includes("RUSTUP_TOOLCHAIN")) unpinnedRustInEnvText(tok, found);
        }
      }
    }

    for (let j = 0; j < tokens.length; j += 1) {
      const arg = tokens[j];
      if (arg === "--default-toolchain" || arg.startsWith("--default-toolchain=")) {
        const val = arg.includes("=") ? arg.slice("--default-toolchain=".length) : (tokens[j + 1] ?? "");
        if (val !== "none" && !PINNED_RUST.test(val)) found.push(`--default-toolchain ${val}`);
      }
    }

    if ((cmd === "cargo" || cmd === "rustc") && tokens[1]?.startsWith("+")) {
      const tc = tokens[1].slice(1);
      if (!PINNED_RUST.test(tc)) found.push(`${cmd} +${tc}`);
      continue;
    }
    if (cmd !== "rustup") continue;

    for (let j = 1; j < tokens.length; j += 1) {
      const arg = tokens[j];
      if (arg === "--toolchain" || arg.startsWith("--toolchain=")) {
        const val = arg.includes("=") ? arg.slice("--toolchain=".length) : (tokens[j + 1] ?? "");
        if (!PINNED_RUST.test(val)) found.push(`rustup --toolchain ${val}`);
      }
    }

    let k = 1;
    while (k < tokens.length && (tokens[k].startsWith("-") || tokens[k].startsWith("+"))) {
      if (tokens[k].startsWith("+") && !PINNED_RUST.test(tokens[k].slice(1))) found.push(`rustup ${tokens[k]}`);
      k += 1;
    }
    const rule = RUSTUP_SUBCOMMANDS.find(({ match }) => match.every((word, idx) => tokens[k + idx] === word));
    if (!rule) continue;
    const label = `rustup ${rule.match.join(" ")}`;
    const tcs = positionalArgs(tokens.slice(k + rule.match.length), rule.flags);
    if (rule.requireArg && !tcs.length) found.push(`${label} (missing toolchain)`);
    for (const tc of rule.firstOnly ? tcs.slice(0, 1) : tcs) {
      if (!(rule.allowNone && tc === "none") && !PINNED_RUST.test(tc)) found.push(`${label} ${tc}`);
    }
  }
  return found;
}

function unpinnedRustToolchains(text, { isAction = false, allowSetupRustChannel = false } = {}) {
  const doc = parse(text);
  const found = [];
  const checkEnv = (scope, env) => {
    if (env && typeof env === "object" && Object.hasOwn(env, "RUSTUP_TOOLCHAIN")) {
      const val = String(env.RUSTUP_TOOLCHAIN ?? "").trim();
      if (!PINNED_RUST.test(val)) found.push(`${scope}: RUSTUP_TOOLCHAIN=${val}`);
    }
  };
  checkEnv("workflow", doc.env);
  const scopes = isAction
    ? [["action", { steps: Array.isArray(doc.runs?.steps) ? doc.runs.steps : [] }]]
    : Object.entries(doc.jobs ?? {});
  for (const [scope, item] of scopes) {
    checkEnv(scope, item?.env);
    for (const step of item?.steps ?? []) {
      checkEnv(scope, step?.env);
      const uses = typeof step?.uses === "string" ? step.uses.trim() : "";
      const hasToolchainInput = Boolean(step?.with && Object.hasOwn(step.with, "toolchain"));
      if (RUST_TOOLCHAIN_ACTION.test(uses) || hasToolchainInput) {
        const tc = step?.with?.toolchain;
        const val = typeof tc === "string" ? tc.trim() : "";
        const allowChannel =
          allowSetupRustChannel instanceof Set ? allowSetupRustChannel.has(scope) : Boolean(allowSetupRustChannel);
        const ok = (allowChannel && val === SETUP_RUST_CHANNEL) || PINNED_RUST.test(val);
        if (!ok) found.push(`${scope}: toolchain=${val || "<missing>"}`);
      }
      if (typeof step?.run === "string") {
        for (const hit of unpinnedRustInRun(step.run)) found.push(`${scope}: ${hit}`);
      }
    }
  }
  return found;
}

function readRustToolchainChannel(rootDir) {
  return execFileSync(
    "python3",
    [
      "-I",
      "-c",
      'import sys, tomllib; print(tomllib.load(open(sys.argv[1], "rb"))["toolchain"]["channel"])',
      join(rootDir, "rust-toolchain.toml"),
    ],
    { encoding: "utf8" },
  ).trim();
}

test("rust-toolchain.toml pins an exact Rust release and setup-rust reads and enforces it", () => {
  const channel = readRustToolchainChannel(REPO_ROOT);
  assert.match(channel, /^\d+\.\d+\.\d+$/, `rust-toolchain.toml channel must be X.Y.Z, got ${channel}`);

  const setupAction = actions.find(({ file }) => file === "setup-rust/action.yml");
  assert.ok(setupAction, "missing .github/actions/setup-rust/action.yml");
  const parsed = parse(setupAction.text);
  const readStep = parsed.runs.steps.find((step) => step.id === "toolchain");
  const installStep = parsed.runs.steps.find((step) => RUST_TOOLCHAIN_ACTION.test(step.uses ?? ""));
  assert.ok(readStep?.run, "setup-rust must define a toolchain reader step");
  assert.ok(installStep, "setup-rust must invoke dtolnay/rust-toolchain");
  assert.match(installStep.uses, /@[0-9a-f]{40}$/, "setup-rust toolchain action must be SHA-pinned");
  assert.equal(installStep.with?.toolchain, SETUP_RUST_CHANNEL);

  const runReader = (cwd, workspace = cwd) => {
    const outDir = mkdtempSync(join(tmpdir(), "setup-rust-out-"));
    const outFile = join(outDir, "github-output");
    writeFileSync(outFile, "", "utf8");
    try {
      const res = spawnSync("bash", ["-c", readStep.run], {
        cwd,
        env: { ...process.env, GITHUB_OUTPUT: outFile, GITHUB_WORKSPACE: workspace },
        encoding: "utf8",
      });
      return { status: res.status, output: readFileSync(outFile, "utf8").trim(), stderr: res.stderr };
    } finally {
      rmSync(outDir, { recursive: true, force: true });
    }
  };

  const repoRes = runReader(REPO_ROOT);
  assert.equal(repoRes.status, 0, repoRes.stderr);
  assert.equal(repoRes.output, `channel=${channel}`);
  const subdirRes = runReader(join(REPO_ROOT, ".github"), REPO_ROOT);
  assert.equal(subdirRes.status, 0, subdirRes.stderr);
  assert.equal(subdirRes.output, `channel=${channel}`);

  const syntheticDir = mkdtempSync(join(tmpdir(), "setup-rust-toml-"));
  try {
    writeFileSync(join(syntheticDir, "rust-toolchain.toml"), '[toolchain]\nchannel = "1.89.0"\n', "utf8");
    const msrvRes = runReader(syntheticDir);
    assert.equal(msrvRes.status, 0, msrvRes.stderr);
    assert.equal(msrvRes.output, "channel=1.89.0");

    for (const bad of ['[toolchain]\nchannel = "stable"\n', '[toolchain]\nchannel = "1.101"\n']) {
      writeFileSync(join(syntheticDir, "rust-toolchain.toml"), bad, "utf8");
      const badRes = runReader(syntheticDir);
      assert.notEqual(badRes.status, 0, `expected setup-rust reader to reject ${bad}`);
    }
  } finally {
    rmSync(syntheticDir, { recursive: true, force: true });
  }
});

test("unpinned Rust installs in workflows and actions are reported across every written form", () => {
  const probeWorkflow = (step) =>
    unpinnedRustToolchains(ci.replace("\njobs:\n", `\njobs:\n  probe:\n    steps:\n      - ${step}\n`)).filter((line) =>
      line.startsWith("probe:"),
    );
  const probeAction = (step) =>
    unpinnedRustToolchains(`name: Probe\nruns:\n  using: composite\n  steps:\n    - ${step}\n`, { isAction: true });

  const sha = "dtolnay/rust-toolchain@683b588c487a69d01f6c6ddf40f036ff682cc2c8";
  const rejected = [
    "run: rustup toolchain install stable --profile minimal --no-self-update --component clippy",
    "run: rustup toolchain install --profile minimal --component rustfmt,clippy stable",
    "run: rustup toolchain install --profile=minimal --target=wasm32-unknown-unknown beta",
    "run: rustup toolchain install nightly --profile minimal",
    "run: rustup toolchain install 1.101 --profile minimal",
    'run: rustup toolchain install "$TOOLCHAIN" --profile minimal',
    "run: |\n          rustup toolchain install \\\n            stable --profile minimal",
    "run: /usr/local/cargo/bin/rustup toolchain install stable",
    "run: rustup default stable",
    "run: rustup default --force-non-host stable",
    "run: rustup default nightly",
    "run: rustup default 1.101",
    "run: rustup update",
    "run: rustup update stable",
    "run: rustup override set stable",
    "run: rustup component add --toolchain stable clippy",
    "run: rustup run stable cargo test",
    "run: if ! rustup toolchain install stable; then exit 1; fi",
    "run: cargo +stable clippy",
    "run: RUSTUP_TOOLCHAIN=stable cargo test",
    "run: export RUSTUP_TOOLCHAIN=stable; cargo test",
    "run: export FOO=1 RUSTUP_TOOLCHAIN=nightly",
    "run: declare -x RUSTUP_TOOLCHAIN=beta",
    'run: readonly RUSTUP_TOOLCHAIN="$TC"',
    'run: echo "RUSTUP_TOOLCHAIN=stable" >> "$GITHUB_ENV"',
    "run: printf 'RUSTUP_TOOLCHAIN=%s\\n' stable >> \"$GITHUB_ENV\"",
    "run: printf 'RUSTUP_TOOLCHAIN=%s\\n' \"$CH\" >> \"$GITHUB_ENV\"",
    "run: printf '%s=%s\\n' RUSTUP_TOOLCHAIN nightly >> \"$GITHUB_ENV\"",
    'run: echo "RUSTUP_TOOLCHAIN=stable" | tee -a "$GITHUB_ENV"',
    "run: |\n          cat <<'EOF' >> \"$GITHUB_ENV\"\n          RUSTUP_TOOLCHAIN=stable\n          EOF",
    "run: |\n          cat <<'EOF' >> \"$GITHUB_ENV\"\n          RUSTUP_TOOLCHAIN<<END\n          stable\n          END\n          EOF",
    "run: curl -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain stable",
    `uses: ${sha}\n        with:\n          toolchain: stable\n          components: rustfmt, clippy`,
    `uses: ${sha}\n        with:\n          toolchain: 1.101`,
    `uses: ${sha}\n        with:\n          toolchain: stable minus 1 release`,
    `uses: ${sha}\n        with:\n          toolchain: \${{ env.RUST_CHANNEL }}`,
    `uses: ${sha}`,
    `uses: actions-rust-lang/setup-rust-toolchain@${"0".repeat(40)}`,
    "run: cargo test\n        env:\n          RUSTUP_TOOLCHAIN: stable",
  ];
  for (const step of rejected) {
    assert.ok(probeWorkflow(step).length >= 1, `workflow should reject: ${step}`);
    assert.ok(probeAction(step.replace(/\n {8}/g, "\n      ")).length >= 1, `action should reject: ${step}`);
  }

  const accepted = [
    "uses: ./.github/actions/setup-rust",
    "uses: ./.github/actions/setup-rust\n        with:\n          components: rustfmt, clippy\n          targets: wasm32-unknown-unknown",
    `uses: ${sha}\n        with:\n          toolchain: 1.89.0`,
    "run: |\n          rustup toolchain install 1.89.0 --profile minimal --no-self-update 2>&1 >/dev/null\n          rustup default 1.89.0",
    "run: rustup default",
    "run: python3 -I .github/scripts/worker_rust_provenance.py rust",
    'run: echo "rustup default stable"',
    "run: |\n          # rustup toolchain install stable\n          cargo --version",
    'run: cargo test\n        env:\n          RUSTUP_TOOLCHAIN: "1.98.1"',
    "run: export RUSTUP_TOOLCHAIN=1.101.0; cargo test",
    'run: echo "RUSTUP_TOOLCHAIN=1.101.0" >> "$GITHUB_ENV"',
    "run: printf 'RUSTUP_TOOLCHAIN=%s\\n' 1.101.0 >> \"$GITHUB_ENV\"",
    'run: echo "RUSTUP_TOOLCHAIN=1.101.0" | tee -a "$GITHUB_ENV"',
  ];
  for (const step of accepted) {
    assert.deepEqual(probeWorkflow(step), [], `workflow should accept: ${step}`);
    assert.deepEqual(probeAction(step.replace(/\n {8}/g, "\n      ")), [], `action should accept: ${step}`);
  }
});

test("release.yml resolves a pinned Rust toolchain without loading local actions from the released commit", () => {
  const channel = readRustToolchainChannel(REPO_ROOT);
  const releaseWorkflow = workflows.find(({ file }) => file === "release.yml");
  assert.ok(releaseWorkflow, "missing .github/workflows/release.yml");
  const parsed = parse(releaseWorkflow.text);

  for (const [jobName, job] of Object.entries(parsed.jobs)) {
    const checksOutReleaseRef = (job.steps ?? []).some(
      (step) =>
        (/^actions\/checkout@/.test(step.uses ?? "") &&
          /\bneeds\.(?:resolve_commit|preflight)\.outputs\.ref\b/.test(String(step.with?.ref ?? ""))) ||
        (step.id === "checkout_release" &&
          /\bneeds\.(?:resolve_commit|preflight)\.outputs\.ref\b/.test(String(step.env?.RELEASE_SHA ?? ""))),
    );
    if (!checksOutReleaseRef) continue;
    for (const step of job.steps ?? []) {
      const uses = typeof step?.uses === "string" ? step.uses.trim() : "";
      assert.ok(
        !uses.startsWith("./"),
        `${jobName} checks out a release commit and must not invoke local action ${uses}`,
      );
    }
  }

  const resolveJob = parsed.jobs.resolve_commit;
  const preflightJob = parsed.jobs.preflight;

  const resolveCheckout = resolveJob.steps.find((step) => /^actions\/checkout@/.test(step.uses ?? ""));
  assert.match(String(resolveCheckout?.with?.["sparse-checkout"] ?? ""), /rust-toolchain\.toml/);
  const resolveReader = resolveJob.steps.find((step) => step.id === "toolchain");
  assert.ok(resolveReader?.run, "resolve_commit must read fallback rust-toolchain.toml");
  assert.equal(resolveJob.outputs?.rust_toolchain, SETUP_RUST_CHANNEL);
  assert.equal(preflightJob.outputs?.rust_toolchain, "${{ needs.resolve_commit.outputs.rust_toolchain }}");

  const runStep = (script, cwd, extraEnv = {}) => {
    const outDir = mkdtempSync(join(tmpdir(), "release-rust-out-"));
    const outFile = join(outDir, "github-output");
    writeFileSync(outFile, "", "utf8");
    try {
      const res = spawnSync("bash", ["-c", script], {
        cwd,
        env: { ...process.env, GITHUB_OUTPUT: outFile, GITHUB_WORKSPACE: cwd, ...extraEnv },
        encoding: "utf8",
      });
      return { status: res.status, output: readFileSync(outFile, "utf8").trim(), stderr: res.stderr };
    } finally {
      rmSync(outDir, { recursive: true, force: true });
    }
  };

  const resolveRes = runStep(resolveReader.run, REPO_ROOT);
  assert.equal(resolveRes.status, 0, resolveRes.stderr);
  assert.equal(resolveRes.output, `channel=${channel}`);

  for (const jobName of ["quality", "test"]) {
    const job = parsed.jobs[jobName];
    const checkout = job.steps.find((step) => /^actions\/checkout@/.test(step.uses ?? ""));
    assert.equal(
      checkout?.with?.ref,
      undefined,
      `${jobName} must check out the workflow ref directly before validating an ancestor release commit`,
    );
    assert.equal(String(checkout?.with?.["fetch-depth"] ?? ""), "0", `${jobName} needs full history to verify ancestry`);
    assert.equal(String(checkout?.with?.["persist-credentials"] ?? ""), "false", `${jobName} must not persist credentials`);
    const checkoutRelease = job.steps.find((step) => step.id === "checkout_release");
    assert.ok(checkoutRelease?.run, `${jobName} must validate and detach to the released ancestor commit`);
    assert.equal(
      checkoutRelease.env?.RELEASE_SHA,
      "${{ needs.preflight.outputs.ref }}",
      `${jobName} must build the released commit`,
    );
    const reader = job.steps.find((step) => step.id === "toolchain");
    const install = job.steps.find((step) => RUST_TOOLCHAIN_ACTION.test(step.uses ?? ""));
    assert.ok(reader?.run, `${jobName} must resolve the Rust toolchain`);
    assert.equal(reader.env?.FALLBACK_TOOLCHAIN, "${{ needs.preflight.outputs.rust_toolchain }}");
    assert.ok(install, `${jobName} must install Rust with dtolnay/rust-toolchain`);
    assert.match(install.uses, /@[0-9a-f]{40}$/, `${jobName} Rust action must be SHA-pinned`);
    assert.equal(install.with?.toolchain, SETUP_RUST_CHANNEL);

    const syntheticDir = mkdtempSync(join(tmpdir(), `release-${jobName}-`));
    try {
      const git = (args) => {
        const res = spawnSync("git", args, {
          cwd: syntheticDir,
          env: {
            ...process.env,
            GIT_AUTHOR_NAME: "Test",
            GIT_AUTHOR_EMAIL: "test@example.com",
            GIT_COMMITTER_NAME: "Test",
            GIT_COMMITTER_EMAIL: "test@example.com",
          },
          encoding: "utf8",
        });
        assert.equal(res.status, 0, `git ${args.join(" ")} failed: ${res.stderr}`);
        return res.stdout.trim();
      };
      git(["init", "-b", "main"]);
      writeFileSync(join(syntheticDir, "README.md"), "older\n", "utf8");
      git(["add", "README.md"]);
      git(["commit", "-m", "older pre-pin commit"]);
      const ancestorSha = git(["rev-parse", "HEAD"]);

      git(["checkout", "-b", "unmerged"]);
      writeFileSync(join(syntheticDir, "unmerged.txt"), "side\n", "utf8");
      git(["add", "unmerged.txt"]);
      git(["commit", "-m", "unmerged branch commit"]);
      const unmergedSha = git(["rev-parse", "HEAD"]);

      git(["checkout", "main"]);
      writeFileSync(join(syntheticDir, "rust-toolchain.toml"), `[toolchain]\nchannel = "${channel}"\n`, "utf8");
      git(["add", "rust-toolchain.toml"]);
      git(["commit", "-m", "pin rust toolchain"]);
      const headSha = git(["rev-parse", "HEAD"]);

      // Same HEAD succeeds and stays on HEAD.
      const sameRes = runStep(checkoutRelease.run, syntheticDir, { RELEASE_SHA: headSha });
      assert.equal(sameRes.status, 0, sameRes.stderr);
      assert.equal(git(["rev-parse", "HEAD"]), headSha);

      // Unmerged commit and malformed refs are rejected before checkout.
      for (const badRef of [unmergedSha, "", "main", "--help", headSha.toUpperCase(), headSha.slice(0, 12)]) {
        const bad = runStep(checkoutRelease.run, syntheticDir, { RELEASE_SHA: badRef });
        assert.notEqual(bad.status, 0, `${jobName} must reject release ref ${JSON.stringify(badRef)}`);
        assert.equal(git(["rev-parse", "HEAD"]), headSha);
      }

      // Ancestor commit from before rust-toolchain.toml detaches cleanly and falls back to FALLBACK_TOOLCHAIN.
      const ancestorRes = runStep(checkoutRelease.run, syntheticDir, { RELEASE_SHA: ancestorSha });
      assert.equal(ancestorRes.status, 0, ancestorRes.stderr);
      assert.equal(git(["rev-parse", "HEAD"]), ancestorSha);
      const prePin = runStep(reader.run, syntheticDir, { FALLBACK_TOOLCHAIN: channel });
      assert.equal(prePin.status, 0, prePin.stderr);
      assert.equal(prePin.output, `channel=${channel}`);

      for (const badFallback of ["", "stable", "1.101"]) {
        const bad = runStep(reader.run, syntheticDir, { FALLBACK_TOOLCHAIN: badFallback });
        assert.notEqual(bad.status, 0, `${jobName} must reject fallback ${JSON.stringify(badFallback)}`);
      }

      writeFileSync(join(syntheticDir, "rust-toolchain.toml"), '[toolchain]\nchannel = "1.89.0"\n', "utf8");
      const postPin = runStep(reader.run, syntheticDir, { FALLBACK_TOOLCHAIN: channel });
      assert.equal(postPin.status, 0, postPin.stderr);
      assert.equal(postPin.output, "channel=1.89.0");

      for (const badToml of [
        "not toml = [",
        '[toolchain]\nchannel = "stable"\n',
        'channel = "1.101.0"\n',
        "[toolchain]\n",
        '[toolchain]\nchannel = "1.101"\n',
        "",
        '[toolchain]\nchannel = "1.101.0\\n"\n',
      ]) {
        writeFileSync(join(syntheticDir, "rust-toolchain.toml"), badToml, "utf8");
        const bad = runStep(reader.run, syntheticDir, { FALLBACK_TOOLCHAIN: channel });
        assert.notEqual(bad.status, 0, `${jobName} must reject ${JSON.stringify(badToml)}`);
      }
    } finally {
      rmSync(syntheticDir, { recursive: true, force: true });
    }
  }
});

for (const { file, text } of workflows) {
  test(`${file}: Rust toolchains are pinned`, () => {
    assert.deepEqual(
      unpinnedRustToolchains(text, {
        allowSetupRustChannel: file === "release.yml" ? new Set(["quality", "test"]) : false,
      }),
      [],
      RUST_PIN_GUIDANCE,
    );
  });
}

for (const { file, text } of actions) {
  test(`.github/actions/${file}: Rust toolchains are pinned`, () => {
    assert.deepEqual(
      unpinnedRustToolchains(text, { isAction: true, allowSetupRustChannel: file === "setup-rust/action.yml" }),
      [],
      RUST_PIN_GUIDANCE,
    );
  });
}
