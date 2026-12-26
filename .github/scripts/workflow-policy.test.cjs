const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const { readdirSync, readFileSync } = require("node:fs");
const { basename, join, matchesGlob, normalize } = require("node:path");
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
const OFF = /^(\$\{\{)?\s*false\s*(\}\})?$/i;
// The text of each `run` in a parsed workflow or action, after the directory it runs in and the `env` and matrix values it can
// use. A step that uses an action of this repository runs that action's text, which `action` reads. A job or step whose
// `if` is just `false` runs nothing. No other condition is judged.
const commandsOf = (value, action = () => ({}), around = [], outer = "") => {
  if (OFF.test(value.if)) return [];
  const settings = [...around, ...[value.env ?? [], value.strategy ?? []].flatMap(lines)];
  const dir = value["working-directory"] ?? value.defaults?.run?.["working-directory"] ?? outer;
  return Object.entries(value).flatMap(([key, part]) => {
    if (typeof part === "object") return commandsOf(part, action, settings, dir);
    if (key === "uses" && part.startsWith("./.github/actions/")) return commandsOf(action(normalize(part)), action, settings, dir);
    return key === "run" ? [[...settings, dir, part].join("\n")] : [];
  });
};
// "a/b/c" -> "a/b/c", "b/c", "c"
const endings = (path) => path.split("/").map((_, i, parts) => parts.slice(i).join("/"));
// "a/b/c" -> "a/b/c", "a/b", "a", ""
const upward = (path) => [...path.split("/").map((_, i, parts) => parts.slice(0, parts.length - i).join("/")), ""];

// The test scripts in `files` that none of `commands` starts. A command can also name a script or call a package script
// that names the test, and a Rust test can. Importing a Python test does not start it, so that does not count.
function neverRun(files, commands, read) {
  const code = (text) => text.replace(/^\s*(#(?!\[)|\/\/).*$/gm, "");
  const inFolder = Object.groupBy(files, (file) => upward(file)[1]);
  const sameName = Object.groupBy(files, (file) => basename(file));
  const folders = new Set(files.flatMap((file) => upward(file).slice(1)));
  const folderEndings = new Set([...folders].flatMap(endings));

  // The files that `text` names. `from` is the file it is in, if any.
  const namedIn = (text, from = "", within = []) => {
    const script = code(text)
      .replace(/\b(node --check|bash -n) [^&|;\n]*/g, "") // reads the script, and does not run it
      .replace(/\bcd [\w./-]+(?:\s*(?:&&|[;\n])\s*cd [\w.][\w./-]*)+/g, (chain) => `cd ${join(...chain.match(/(?<=\bcd )[\w./-]+/g))}`);
    const words = script
      .replace(/ discover ([^&|;\n]*)/g, (_, args) => ` ${/-s (\S+)/.exec(args)?.[1] ?? "."}/${/-p ["']?([^\s"']+)/.exec(args)?.[1] ?? "test*.py"} `)
      .replace(/ unittest (?:-\w+ )*((?:\w+\.)*test_\w+)/g, (_, name) => ` ${name.replaceAll(".", "/")}.py`)
      .split(/[^\w./*-]+/)
      .map((word) => normalize(word).replace(/^(\.{0,2}\/)+|\/$/g, ""));
    // Where the text can run: the root, beside `from`, in a directory it names, or in `a/b` after `cd a && cd b`.
    const named = new Set(words.flatMap((word) => endings(word).find((ending) => folderEndings.has(ending)) ?? []));
    const places = new Set(["", upward(from)[1] ?? ""]);
    for (const place of places) for (const name of named) if (folders.has(join(place, name))) places.add(join(place, name));

    // `pnpm --dir a test` runs the script `test` of the package.json nearest to a place.
    const packaged = [...script.matchAll(/\b(?:pnpm|npm|yarn)\b([^&|;\n]*)/g)].flatMap(([, args]) => [...places].flatMap((place) => {
      const manifest = upward(place).map((folder) => join(folder, "package.json")).find((file) => files.includes(file));
      const scripts = manifest ? JSON.parse(read(manifest)).scripts ?? {} : {};
      const called = args.split(/[\s"']+/).filter((name) => Object.hasOwn(scripts, name)).map((name) => scripts[name]);
      return called.filter((body) => !within.includes(body)).flatMap((body) => namedIn(body, manifest, [...within, body]));
    }));

    return packaged.concat(words.flatMap((word) => {
      if (/^[^*]+\/[^*]*\*[^/]*$/.test(word)) {
        return [...places].flatMap((place) => inFolder[join(place, upward(word)[1])] ?? []).filter((file) => matchesGlob(basename(file), basename(word)));
      }
      const same = sameName[basename(word)] ?? [];
      if (same.length < 2) return same;
      // Files share this name, so take the nearest one to each place. The word can start outside the repository.
      const nearest = (path) => [...places].flatMap((place) => upward(place).map((folder) => join(folder, path)).find((file) => same.includes(file)) ?? []);
      return endings(word).map(nearest).find((found) => found.length) ?? [];
    }));
  };

  const left = new Set(files.filter((file) => /\.(py|sh|[cm]?js)$/.test(file) && !file.startsWith("apps/web/"))); // Vitest finds its own
  let found = [
    ...commands.flatMap((text) => namedIn(text)),
    ...files.filter((file) => file.endsWith(".rs")).flatMap((file) => namedIn(read(file), file)),
  ];
  // A lint names its own test to leave it out, and starts nothing.
  const started = (file) => namedIn(read(file), file).filter((name) => ![`test_${basename(file)}`, `test-${basename(file)}`].includes(basename(name)));
  while (found.length) found = found.filter((file) => left.delete(file)).flatMap(started);
  return [...left].filter((file) => TEST_SCRIPT.test(file) && !NOT_TESTS.includes(file));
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
    "cd n && node --test tests/*.test.mjs",
    "python3 p/some_lint.py",
    "node --check o/test_syntax.mjs && bash -n o/test_syntax.sh; node --check o/p.mjs\nnode --test o/test_after.mjs",
  ];
  const text = { "i/run.sh": 'for t in i/more/test_*.sh; do bash "$t"; done', "i/more/test_a.sh": 'python3 "$here/b/test_b.py"' };
  Object.assign(text, { "i/more/b/test_b.py": "import test_imported", "k/package.json": '{"scripts":{"test":"npm run unit","unit":"node --test k.test.mjs","old":"node --test old.test.mjs"}}' });
  Object.assign(text, { "l/a_wasm.cjs": 'require("./b_wasm.cjs")', "m/tests/m.rs": 'Command::new("python3").arg("tests/test_rust.py")' });
  Object.assign(text, { "p/some_lint.py": 'LEAVE_OUT = {"p/test_some_lint.py"}\nHELPER = "p/test_helper.py"' });
  const run = ["a/test_path.py", "b/b.test.mjs", "c/test_named.py", "d/test_default.py", "e/test_module.py", "f/tests/test_relative.py"];
  run.push("g/test-import.sh", "h/test_absolute.py", "k/k.test.mjs", "l/b_wasm.cjs", "m/tests/test_rust.py", "n/tests/n.test.mjs", "o/test_after.mjs", "p/test_helper.py");
  const missed = ["a/test_commented_out.py", "i/more/b/test_imported.py", "c/test_other.py", "l/c_wasm.cjs", "k/old.test.mjs", "o/test_syntax.mjs", "o/test_syntax.sh", "p/test_some_lint.py"];
  assert.deepEqual(neverRun([...Object.keys(text), ...run, ...missed], commands, (file) => text[file] ?? ""), missed);
});

test("a job or step that is switched off starts no test", () => {
  const job = (condition, step) => `jobs:\n  a:\n    if: ${condition}\n    steps:\n      - run: python3 test_a.py\n        if: ${step}\n`;
  const missed = (text) => neverRun(["test_a.py"], commandsOf(parse(text)), () => "");
  for (const off of ["false", "${{ false }}", "'${{false}}'", '"false"', "False"]) {
    assert.deepEqual(missed(job(off, "always()")), ["test_a.py"], `job: ${off}`);
    assert.deepEqual(missed(job("always()", off)), ["test_a.py"], `step: ${off}`);
  }
  for (const on of ["true", "github.event.pull_request.draft == false", "${{ steps.a.outputs.hit == 'false' }}", "'!false'", "false || always()"]) {
    assert.deepEqual(missed(job(on, on)), [], on);
  }
});

test("an action starts a test only when a step uses it", () => {
  const action = (path) => (path === ".github/actions/a" ? parse("runs:\n  steps:\n    - run: python3 test_a.py\n") : {});
  const missed = (step) => neverRun(["test_a.py"], commandsOf(parse(`jobs:\n  a:\n    steps:\n      - uses: ${step}\n`), action), () => "");
  assert.deepEqual(missed("./.github/actions/a"), []);
  assert.deepEqual(missed("./.github/actions/b"), ["test_a.py"]);
  assert.deepEqual(missed("./.github/actions/a\n        if: false"), ["test_a.py"]);
});

// At #2734, a test in .github/scripts hid one of the same name in workers/api/tests/fixtures that no step ran.
test("starting a test does not start another one of the same name", () => {
  const files = ["a/tests/test_same.py", "a/tests/run.sh", "b/tests/test_same.py", "b/c/tests/test_same.py", "a/tests/m.rs"];
  const same = files.filter((file) => file.endsWith(".py"));
  const missed = (run, text = {}) => neverRun(files, [run].flat(), (file) => text[file] ?? "");
  for (const run of [
    "python3 a/tests/test_same.py",
    "cd a && python3 tests/test_same.py",
    "cd a/tests\npython3 -I ./test_same.py",
    "cd b && python3 ../a/tests/test_same.py",
    'python3 "$GITHUB_WORKSPACE/a/tests/test_same.py"',
    'docker run -v "$PWD/a:/src" image python3 /src/tests/test_same.py',
    "python3 -m unittest a.tests.test_same",
    "cd a && python3 -m unittest tests.test_same",
    "python3 -m unittest discover -s a/tests -p test_same.py",
    "python3 a/tests/test_*.py",
  ]) {
    assert.deepEqual(missed(run), same.slice(1), run);
  }
  assert.deepEqual(missed("bash a/tests/run.sh", { "a/tests/run.sh": 'python3 "$here/test_same.py"' }), same.slice(1));
  assert.deepEqual(missed([], { "a/tests/m.rs": '.arg("tests/test_same.py")' }), same.slice(1));
  for (const cd of ["cd b/c &&", "cd b && cd c &&", "cd b\ncd ./c\n", "cd a; cd ../b; cd c;"]) {
    assert.deepEqual(missed(`${cd} python3 tests/test_same.py`), [same[0], same[1]], cd);
  }
  assert.deepEqual(missed('for dir in a b/c; do python3 "$dir/tests/test_same.py"; done'), [same[1]]);
  assert.deepEqual(missed("python3 test_same.py"), same);

  const inJob = (text) => missed(commandsOf(parse(`jobs:\n  a:\n${text}`)));
  const step = "    steps:\n      - run: python3 tests/test_same.py\n";
  assert.deepEqual(inJob(`${step}        working-directory: a\n`), same.slice(1));
  assert.deepEqual(inJob(`    defaults: { run: { working-directory: b/c } }\n${step}        working-directory: a\n`), same.slice(1));
  assert.deepEqual(inJob(`    defaults: { run: { working-directory: ./a } }\n${step}`), same.slice(1));
  assert.deepEqual(inJob(`    env: { DIR: a }\n${step.replace("tests/", '"$DIR/tests/').replace(".py", '.py"')}`), same.slice(1));
  assert.deepEqual(inJob(`    strategy: { matrix: { dir: [a, b/c] } }\n${step.replace("tests/", "${{ matrix.dir }}/tests/")}`), [same[1]]);
});

test("CI runs every test script", () => {
  const files = execFileSync("git", ["ls-files"], { cwd: root, encoding: "utf8" }).trim().split("\n");
  // This file names tests below, and starts none.
  const read = (file) => (join(root, file) === __filename ? "" : readFileSync(join(root, file), "utf8"));
  const action = (path) => parse(read(join(path, "action.yml")));
  const commands = workflows.flatMap(({ text }) => commandsOf(parse(text), action));
  assert.deepEqual(
    neverRun(files, commands, read),
    [],
    "No CI step starts these tests, so they can never fail. Add a step to .github/workflows/ci.yml that runs each one.",
  );
  // #2043 and #2323 each merged a test without a step. #2900 merged one, and deleted the only script that ran another.
  const past = ["test_private_trial_setup_recovery.py", "test_offline_boundaries.py", "test_production_worker_state.py", "test_public_edge_ttfb.py"];
  // Each of these is also in the ignore list of the lint it tests.
  const lints = ["test_public_text_lint.py", "test_clean_room_lint.py", "test_check_fixture_licences.py"];
  for (const name of [...past, ...lints, "sidecar_put_wasm.cjs"]) {
    const without = commands.map((run) => run.replaceAll(name, ""));
    assert.deepEqual(neverRun(files, without, read).map((file) => basename(file)), [name]);
  }
  // Three tests share this name. Each one needs its own step.
  for (const file of files.filter((path) => basename(path) === "test_runtime_user.sh")) {
    assert.deepEqual(neverRun(files, commands.map((run) => run.replaceAll(file, "")), read), [file]);
  }
});
