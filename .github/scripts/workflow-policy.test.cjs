const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const { readdirSync, readFileSync } = require("node:fs");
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
