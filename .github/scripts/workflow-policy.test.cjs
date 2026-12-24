const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const { readdirSync, readFileSync } = require("node:fs");
const { basename, join, matchesGlob } = require("node:path");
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
    assert.doesNotMatch(top, /secrets\./, "workflow-level env holds a secret");
    for (const [name, block] of Object.entries(jobs(text))) {
      if (/^ {4}uses: /m.test(block)) continue; // reusable workflow call passes secrets: explicitly
      const env = /^ {4}env:\n((?: {6}.*\n)*)/m.exec(header(block))?.[1] ?? "";
      assert.doesNotMatch(env, /secrets\./, `${name} puts a secret in job-level env`);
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

const root = join(__dirname, "..", "..");
const TEST_SCRIPT = /(^|\/)(test[-_][^/]*|[^/]*([._]test|_wasm))\.(py|sh|[cm]?js)$/;
// Named like a test, but no test.
const NOT_TESTS = [
  ".github/scripts/vendor/test_site_sweep/test_site_selftest.py", // creates a live test site, so a person starts it
  ".github/scripts/vendor/test_site_sweep/test_site_sweep.py", // is the sweep that deletes test sites
];
const commandsOf = (value) =>
  Object.entries(value ?? {}).flatMap(([key, part]) => (typeof part === "object" ? commandsOf(part) : key === "run" ? [part] : []));

// The test scripts in `files` that none of `commands` starts. A command can also name a script or a package script that
// names the test, and a Rust test can. Importing a Python test does not start it, so that does not count.
function neverRun(files, commands, read) {
  const code = (text) => text.replace(/^\s*(#(?!\[)|\/\/).*$/gm, "");
  let left = files.filter((file) => /\.(py|sh|[cm]?js)$/.test(file) && !file.startsWith("apps/web/")); // Vitest finds its own
  let text = [...commands, ...files.filter((file) => /\.rs$|(^|\/)package\.json$/.test(file)).map(read)]
    .map(code)
    .join("\n")
    .replace(/ discover ([^&|;\n]*)/g, (_, args) => ` ${/-s (\S+)/.exec(args)?.[1] ?? "."}/${/-p ["']?([^\s"']+)/.exec(args)?.[1] ?? "test*.py"} `)
    .replace(/ unittest (?:-\w+ )*(?:\w+\.)*(test_\w+)/g, " $1.py");
  while (text) {
    const words = text.split(/[^\w./*-]+/).map((word) => word.replace(/^(\.{0,2}\/)+/, ""));
    const names = new Set(words.map((word) => basename(word)));
    const globs = words.filter((word) => /^[^*]+\/[^*]*\*[^/]*$/.test(word));
    const started = left.filter((file) => names.has(basename(file)) || globs.some((glob) => matchesGlob(file, glob)));
    left = left.filter((file) => !started.includes(file));
    text = started.map((file) => code(read(file))).join("\n");
  }
  return left.filter((file) => TEST_SCRIPT.test(file));
}

test("every way CI starts a test script is recognised", () => {
  const commands = [
    "python3 -I a/test_path.py\n# python3 a/test_commented_out.py",
    "node --test b/*.test.mjs",
    "python3 -B -m unittest discover -s c -p test_named.py\npython3 -m unittest discover -s d",
    "python3 -m unittest e.test_module",
    "cd f && python3 tests/test_relative.py",
    'docker run -v "$PWD:/src" image bash /src/g/test-import.sh',
    'python3 "$GITHUB_WORKSPACE/h/test_absolute.py"\nbash i/run.sh\npnpm --dir k test',
    "timeout 45s node --test l/a_wasm.cjs",
  ];
  const text = { "i/run.sh": 'for t in i/more/test_*.sh; do bash "$t"; done', "i/more/test_a.sh": 'python3 "$here/b/test_b.py"' };
  Object.assign(text, { "i/more/b/test_b.py": "import test_imported", "k/package.json": '{"scripts":{"test":"node --test k.test.mjs"}}' });
  Object.assign(text, { "l/a_wasm.cjs": 'require("./b_wasm.cjs")', "m/tests/m.rs": 'Command::new("python3").arg("tests/test_rust.py")' });
  const run = ["a/test_path.py", "b/b.test.mjs", "c/test_named.py", "d/test_default.py", "e/test_module.py", "f/tests/test_relative.py"];
  run.push("g/test-import.sh", "h/test_absolute.py", "k/k.test.mjs", "l/b_wasm.cjs", "m/tests/test_rust.py");
  const missed = ["a/test_commented_out.py", "i/more/b/test_imported.py", "c/test_other.py", "l/c_wasm.cjs"];
  assert.deepEqual(neverRun([...Object.keys(text), ...run, ...missed], commands, (file) => text[file] ?? ""), missed);
});

test("CI runs every test script", () => {
  const tracked = execFileSync("git", ["ls-files"], { cwd: root, encoding: "utf8" }).trim().split("\n");
  const files = tracked.filter((file) => !NOT_TESTS.includes(file));
  // This file names tests below, and starts none.
  const read = (file) => (join(root, file) === __filename ? "" : readFileSync(join(root, file), "utf8"));
  const actions = files.filter((file) => /^\.github\/actions\/.*\.ya?ml$/.test(file)).map(read);
  const commands = [...workflows.map(({ text }) => text), ...actions].flatMap((text) => commandsOf(parse(text)));
  assert.deepEqual(
    neverRun(files, commands, read),
    [],
    "No CI step starts these tests, so they can never fail. Add a step to .github/workflows/ci.yml that runs each one.",
  );
  // #2043 and #2323 each merged a test without a step. #2900 merged one, and deleted the only script that ran another.
  const past = ["test_private_trial_setup_recovery.py", "test_offline_boundaries.py", "test_production_worker_state.py", "test_public_edge_ttfb.py"];
  for (const name of [...past, "sidecar_put_wasm.cjs"]) {
    const without = commands.map((run) => run.replaceAll(name, ""));
    assert.deepEqual(neverRun(files, without, read).map((file) => basename(file)), [name]);
  }
});
