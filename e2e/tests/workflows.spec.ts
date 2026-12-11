import { test, expect } from '@playwright/test';
import { readFileSync, readdirSync, mkdtempSync, rmSync, writeFileSync, mkdirSync, existsSync, symlinkSync, chmodSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import config from '../playwright.config.js';

const workflowDir = new URL('../../.github/workflows/', import.meta.url);

function runShell(script: string, env: Record<string, string> = {}, cwd?: string) {
  const scratch = mkdtempSync(join(process.env.PAPERCLIP_RUN_SCRATCH_DIR || tmpdir(), 'workflow-test-'));
  const outputFile = join(scratch, 'github-output');
  const summaryFile = join(scratch, 'github-step-summary');
  try {
    const result = spawnSync('/bin/bash', ['--noprofile', '--norc', '-e', '-o', 'pipefail', '-c', script], {
      encoding: 'utf8',
      timeout: 5_000,
      ...(cwd ? { cwd } : {}),
      env: { PATH: process.env.PATH, GITHUB_OUTPUT: outputFile, GITHUB_STEP_SUMMARY: summaryFile, ...env },
    });
    expect(result.error).toBeUndefined();
    expect(result.signal).toBeNull();
    let output = result.stdout + result.stderr;
    try { output += readFileSync(outputFile, 'utf8'); } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error;
    }
    return { status: result.status, output };
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
}

const ciWorkflow = readFileSync(new URL('ci.yml', workflowDir), 'utf8');
const aggregate = ciWorkflow.split('  check:\n')[1]?.match(/        run: \|\n((?:          [^\n]*\n)+)/)?.[1];

test.describe('Check aggregate', () => {
  for (const result of ['success', 'failure', 'cancelled', 'skipped']) {
    test(`e2e-lint ${result} ${result === 'success' ? 'passes' : 'fails'} the aggregate`, () => {
      expect(aggregate).toBeDefined();
      const needs = JSON.stringify({
        changes: { result: 'success', outputs: { typecheck: 'true', build: 'true', test: 'true' } },
        lint: { result: 'success' },
        'e2e-lint': { result },
      }, null, 2);
      const script = aggregate!.replace(/^ {10}/gm, '');
      const actual = runShell(script, { RESULTS: needs });
      expect(actual.status).toBe(result === 'success' ? 0 : 1);
    });
  }
});

test('credential-bearing contexts do not record raw traces or screenshots', () => {
  expect(config.use?.trace).toBe('off');
  expect(config.use?.screenshot).toBe('off');
});

test('every workflow Action ref is a full commit SHA', () => {
  for (const name of readdirSync(fileURLToPath(workflowDir)).filter(name => name.endsWith('.yml'))) {
    const workflow = readFileSync(new URL(name, workflowDir), 'utf8');
    for (const match of workflow.matchAll(/uses:\s+[^\s@]+@([^\s#]+)/g)) {
      expect(match[1], `${name}: ${match[0]}`).toMatch(/^[a-f0-9]{40}$/);
    }
  }
});

test.describe('credential scope (static pins)', () => {
  test('no context-level extraHTTPHeaders in the Playwright config', () => {
    const configSource = readFileSync(new URL('../playwright.config.ts', import.meta.url), 'utf8');
    expect(configSource).not.toContain('extraHTTPHeaders:');
    expect(configSource).not.toContain('setExtraHTTPHeaders(');
  });

  test('browser auth is origin-scoped through a context route', () => {
    const accounts = readFileSync(new URL('../helpers/accounts.ts', import.meta.url), 'utf8');
    expect(accounts).toContain('isStagingOrigin');
    expect(accounts).toContain('context.route');
    expect(accounts).not.toContain('extraHTTPHeaders:');
    expect(accounts).not.toContain('setExtraHTTPHeaders(');
  });

  test('credentialed API calls never follow redirects (maxRedirects: 0)', () => {
    const accounts = readFileSync(new URL('../helpers/accounts.ts', import.meta.url), 'utf8');
    expect(accounts).toContain('maxRedirects: 0');
    expect(accounts).toContain('export async function apiGet');
    expect(accounts).toContain('export async function apiPost');
    expect(accounts).toContain('export async function apiOptions');
    expect(accounts).toContain('unexpected redirect');
  });

  const RAW_API_CALL = /\b(?:request|page\.request|context\.request)\.(?:get|post|put|patch|delete|head|fetch)\s*\(/;
  test('live specs use the no-follow API wrapper, not raw credentialed calls', () => {
    for (const name of [
      'health.spec.ts',
      'ingest-play-meter.spec.ts',
      'signup.spec.ts',
      'signup-arrival.spec.ts',
      'login-magic-link.spec.ts',
      'player-queue-order.spec.ts',
      'demo-audio-contract.spec.ts',
      'demo-media-sessionless.spec.ts',
      'served-routes.spec.ts',
      'build-identity.spec.ts',
      'zz-build-identity-final.spec.ts',
      'api-worker-anonymous.spec.ts',
      'provider-430-control.spec.ts',
    ]) {
      const source = readFileSync(new URL(`../tests/${name}`, import.meta.url), 'utf8');
      expect(source, `${name} must not carry credentials on a raw request call`).not.toMatch(
        RAW_API_CALL,
      );
    }
    for (const name of [
      'health.spec.ts',
      'ingest-play-meter.spec.ts',
      'player-queue-order.spec.ts',
      'demo-media-sessionless.spec.ts',
      'api-worker-anonymous.spec.ts',
      'served-routes.spec.ts',
    ]) {
      const source = readFileSync(new URL(`../tests/${name}`, import.meta.url), 'utf8');
      expect(source, `${name} must use the no-follow wrapper`).toContain('apiGet(');
    }
    for (const name of ['build-identity.spec.ts', 'zz-build-identity-final.spec.ts']) {
      const source = readFileSync(new URL(`../tests/${name}`, import.meta.url), 'utf8');
      expect(source, `${name} must route through the shared live helper`).toContain(
        'assertServingBuildMatchesPromotion(',
      );
    }
  });

  test('anonymous denial probe stays credential-free and no-follow', () => {
    const accounts = readFileSync(new URL('../helpers/accounts.ts', import.meta.url), 'utf8');
    expect(accounts).toContain('export async function anonymousGet');
    const health = readFileSync(new URL(`../tests/health.spec.ts`, import.meta.url), 'utf8');
    expect(health, 'health.spec.ts must probe anonymously via anonymousGet').toContain(
      'anonymousGet(',
    );
    expect(health, 'health.spec.ts must assert the Access wall for the anonymous probe').toContain(
      'assertAccessWall(',
    );
    expect(health, 'anonymous probe must use an isolated request context').toContain(
      'playwrightRequest.newContext(',
    );
  });

  test('no-follow pin catches nested-paren and fetch mutants', () => {
    const nestedStreamCall =
      "await request.get(`${baseURL}${API.stream(trackId as string)}`, " +
      "{ headers: { ...headers, Range: 'bytes=0-8' }, timeout: 30_000 })";
    const fetchCall = 'await request.fetch(libraryUrl, { headers })';
    const pageScoped = 'await page.request.get(`${baseURL}/api/usage`, { headers })';
    expect(nestedStreamCall).toMatch(RAW_API_CALL);
    expect(fetchCall).toMatch(RAW_API_CALL);
    expect(pageScoped).toMatch(RAW_API_CALL);
    expect("await apiGet(request, url, headers, 'range')").not.toMatch(RAW_API_CALL);
  });
});

test.describe('public UI signup coverage (static pin)', () => {
  test('dedicated UI-signup case submits the form with no account-seam mint', () => {
    const spec = readFileSync(new URL('../tests/signup.spec.ts', import.meta.url), 'utf8');
    const marker = "test('public UI signup succeeds even when the test-account seam is configured'";
    const start = spec.indexOf(marker);
    expect(start, 'dedicated public UI signup case is missing').toBeGreaterThan(-1);
    const rest = spec.slice(start + marker.length);
    const nextTest = rest.search(/\ntest(?:\(|\.describe)/);
    const dedicated = nextTest === -1 ? spec.slice(start) : spec.slice(start, start + marker.length + nextTest);
    expect(dedicated).toContain('applyAccountToPage(page, null, baseURL)');
    expect(dedicated).toContain('submitPublicUiSignup(page, baseURL, testInfo.retry)');
    expect(dedicated).not.toContain('tryMintTestAccount');

    const accounts = readFileSync(new URL('../helpers/accounts.ts', import.meta.url), 'utf8');
    const helperStart = accounts.indexOf('export async function submitPublicUiSignup');
    expect(helperStart, 'shared public UI signup helper is missing').toBeGreaterThan(-1);
    const helperRest = accounts.slice(helperStart + 'export async function submitPublicUiSignup'.length);
    const nextExport = helperRest.search(/\nexport /);
    const helper = nextExport === -1 ? accounts.slice(helperStart) : accounts.slice(helperStart, helperStart + 'export async function submitPublicUiSignup'.length + nextExport);
    expect(helper).toContain('stagedSignupFixture(retry)');
    expect(helper).toContain('`${baseURL}/signup`');
    expect(helper).toContain('TESTIDS.signupEmail');
    expect(helper).toContain('TESTIDS.signupSubmit');
    expect(helper).toContain('TESTIDS.signupError');
    expect(helper).toContain('magic_code');
    expect(helper).not.toContain('TESTIDS.byopHost');
    expect(helper).not.toContain("'/onboarding/byop'");
    expect(helper).not.toContain('tryMintTestAccount');
    expect(helper).not.toContain('API.testAccounts');
    expect(helper).not.toContain('qaAuthHeader');
  });

  test('billing-arrival case reaches billing with no account-seam mint', () => {
    const spec = readFileSync(new URL('../tests/signup-arrival.spec.ts', import.meta.url), 'utf8');
    const marker = "test('public UI signup with virtual authenticator reaches billing'";
    const start = spec.indexOf(marker);
    expect(start, 'billing-arrival case is missing').toBeGreaterThan(-1);
    const rest = spec.slice(start + marker.length);
    const nextTest = rest.search(/\ntest(?:\(|\.describe)/);
    const dedicated = nextTest === -1 ? spec.slice(start) : spec.slice(start, start + marker.length + nextTest);
    expect(dedicated).toContain('applyAccountToPage(page, null, baseURL)');
    expect(dedicated).toContain('submitPublicUiSignupToBilling(page, request, baseURL, testInfo.retry)');
    expect(dedicated).toContain("'/account/billing'");
    expect(dedicated).toContain('page.url()');
    expect(dedicated).toContain("toContainText('Billing'");
    expect(dedicated).toContain("page.getByText('to see your billing.', { exact: false })).toHaveCount(0)");
    expect(dedicated).toContain("page.getByRole('link', { name: 'See plans', exact: true })).toBeVisible()");
    expect(dedicated).not.toContain('tryMintTestAccount');
    expect(dedicated).not.toContain('API.testAccounts');
    expect(spec).toContain('STAGING_BASE_URL');
    expect(dedicated).toContain('QA_AUTH_TOKEN');
    expect(dedicated).toContain('annotateSignupPath');
  });

  test('billing-arrival helper completes the form via the code seam and virtual authenticator', () => {
    const accounts = readFileSync(new URL('../helpers/accounts.ts', import.meta.url), 'utf8');
    const helperStart = accounts.indexOf('export async function submitPublicUiSignupToBilling');
    expect(helperStart, 'billing-arrival helper is missing').toBeGreaterThan(-1);
    const helperRest = accounts.slice(helperStart + 'export async function submitPublicUiSignupToBilling'.length);
    const nextExport = helperRest.search(/\nexport /);
    const helper = nextExport === -1 ? accounts.slice(helperStart) : accounts.slice(helperStart, helperStart + 'export async function submitPublicUiSignupToBilling'.length + nextExport);
    expect(helper).toContain('`${baseURL}/signup`');
    expect(helper).toContain('TESTIDS.signupEmail');
    expect(helper).toContain('TESTIDS.signupSubmit');
    expect(helper).toContain('magic_code');
    expect(helper).toContain('retrieveStagedSignupCode');
    expect(helper).toContain('enableVirtualAuthenticator');
    expect(helper).toContain("'/account/billing'");
    expect(helper).toContain('page.url()');
    expect(helper).toContain("toContainText('Billing'");
    expect(helper).toContain("page.getByText('to see your billing.', { exact: false })).toHaveCount(0)");
    expect(helper).toContain("page.getByRole('link', { name: 'See plans', exact: true })");
    expect(helper).toContain('authenticated billing action not visible after public UI signup');
    expect(helper).not.toContain('tryMintTestAccount');
    expect(helper).not.toContain('API.testAccounts');
    expect(helper).toContain('no values logged');
    expect(helper).not.toContain('${email}');
    expect(helper).not.toContain('${code}');

    const seamStart = accounts.indexOf('export async function retrieveStagedSignupCode');
    expect(seamStart, 'staged code-seam reader is missing').toBeGreaterThan(-1);
    const seamRest = accounts.slice(seamStart + 'export async function retrieveStagedSignupCode'.length);
    const seamNext = seamRest.search(/\nexport /);
    const seam = seamNext === -1 ? accounts.slice(seamStart) : accounts.slice(seamStart, seamStart + 'export async function retrieveStagedSignupCode'.length + seamNext);
    expect(seam).toContain('QA_AUTH_TOKEN');
    expect(seam).toContain('API.testCodes');
    expect(seam).toContain('qaAuthHeader');
    expect(seam).toContain('magic_token');
    expect(seam).toContain('HTTP ${status}');
    expect(seam).toContain('no values logged');
    expect(seam).not.toContain('${email}');
    expect(seam).not.toContain('tryMintTestAccount');
    expect(seam).not.toContain('API.testAccounts');

    const vaStart = accounts.indexOf('export async function enableVirtualAuthenticator');
    expect(vaStart, 'virtual-authenticator helper is missing').toBeGreaterThan(-1);
    const vaRest = accounts.slice(vaStart + 'export async function enableVirtualAuthenticator'.length);
    const vaNext = vaRest.search(/\nexport /);
    const va = vaNext === -1 ? accounts.slice(vaStart) : accounts.slice(vaStart, vaStart + 'export async function enableVirtualAuthenticator'.length + vaNext);
    expect(va).toContain('WebAuthn.enable');
    expect(va).toContain('WebAuthn.addVirtualAuthenticator');
    expect(va).toContain('hasResidentKey');
    expect(va).toContain('hasUserVerification');
    expect(va).toContain('isUserVerified');
    expect(va).toContain('newCDPSession');
    expect(va).toContain('no values logged');

    const contract = readFileSync(new URL('../helpers/contract.ts', import.meta.url), 'utf8');
    expect(contract).toContain("testCodes: '/api/test-codes'");
    expect(contract).toContain("testAccounts: '/api/test-accounts'");
  });
});

test.describe('returning-user login coverage (static pin)', () => {
  test('login live case mints the returning account and redeems via the code seam', () => {
    const spec = readFileSync(new URL('../tests/login-magic-link.spec.ts', import.meta.url), 'utf8');
    const marker = "test('returning user signs in with an emailed magic link and lands on the library'";
    const start = spec.indexOf(marker);
    expect(start, 'returning-user login case is missing').toBeGreaterThan(-1);
    const rest = spec.slice(start + marker.length);
    const nextTest = rest.search(/\ntest(?:\(|\.describe)/);
    const live = nextTest === -1 ? spec.slice(start) : spec.slice(start, start + marker.length + nextTest);
    expect(live).toContain('tryMintTestAccount(request, baseURL)');
    expect(live).toContain('retrieveStagedSignupCode(request, baseURL');
    expect(live).toContain('applyAccountToPage(page, null, baseURL)');
    expect(live).toContain('`${baseURL}/login`');
    expect(live).toContain('input[name="email"]');
    expect(live).toContain('check your inbox');
    expect(live).toContain('`${baseURL}/auth/magic?token=');
    expect(live).toContain('sign in with this link');
    expect(live).toContain("'/library'");
    expect(spec).toContain('STAGING_BASE_URL');
    expect(live).toContain('requireSeamToken(');
    expect(spec).toContain('QA_AUTH_TOKEN');
    expect(live).not.toContain('API.testAccounts');
    expect(live).not.toContain('API.testCodes');
    expect(live).not.toContain('qaAuthHeader');
    expect(live).not.toContain('${email}');
    expect(live).not.toContain('${code}');
    expect(live).not.toContain('${minted');
  });

  test('login generic states are asserted at runtime with no seam mint', () => {
    const spec = readFileSync(new URL('../tests/login-magic-link.spec.ts', import.meta.url), 'utf8');
    const sentMarker = "test('login shows the same generic sent state for an unknown address'";
    const sentStart = spec.indexOf(sentMarker);
    expect(sentStart, 'login unknown-address case is missing').toBeGreaterThan(-1);
    const sentRest = spec.slice(sentStart + sentMarker.length);
    const sentNext = sentRest.search(/\ntest(?:\(|\.describe)/);
    const sent = sentNext === -1 ? spec.slice(sentStart) : spec.slice(sentStart, sentStart + sentMarker.length + sentNext);
    expect(sent).toContain("uniqueTestEmail('e2e-unknown')");
    expect(sent).toContain('check your inbox');
    expect(sent).toContain('applyAccountToPage(page, null, baseURL)');
    expect(sent).not.toContain('tryMintTestAccount');
    expect(sent).not.toContain('retrieveStagedSignupCode');
    expect(sent).not.toContain('QA_AUTH_TOKEN');

    const errMarker = "test('login surfaces a generic error when the magic-link request fails'";
    const errStart = spec.indexOf(errMarker);
    expect(errStart, 'login error-state case is missing').toBeGreaterThan(-1);
    const errRest = spec.slice(errStart + errMarker.length);
    const errNext = errRest.search(/\ntest(?:\(|\.describe)/);
    const err = errNext === -1 ? spec.slice(errStart) : spec.slice(errStart, errStart + errMarker.length + errNext);
    expect(err).toContain("page.route('**/v1/auth/magic/start'");
    expect(err).toContain('something went wrong');
    expect(err).not.toContain('tryMintTestAccount');
    expect(err).not.toContain('retrieveStagedSignupCode');
    expect(err).not.toContain('QA_AUTH_TOKEN');
  });
});

function jobSection(workflow: string, job: string): string {
  const marker = `\n  ${job}:\n`;
  const start = workflow.indexOf(marker);
  expect(start, `job ${job} not found`).toBeGreaterThan(-1);
  const bodyStart = start + marker.length;
  const next = /\n  [A-Za-z0-9_-]+:\n/.exec(workflow.slice(bodyStart));
  return workflow.slice(bodyStart, next ? bodyStart + next.index : undefined);
}

test.describe('locked-dependency ci builds (static pin)', () => {
  const stripFullLineComments = (text: string): string =>
    text.replace(/^[ \t]*#.*$/gm, '');
  const ciCode = stripFullLineComments(ciWorkflow);
  const readme = readFileSync(new URL('../../docs/internals/15_testing.md', import.meta.url), 'utf8');

  const stripTrailingComment = (line: string): string => {
    type Context = { quote?: "'" | '"' | 'ansi-c'; end?: ')' | '`'; depth: number; wordStart: boolean };
    const contexts: Context[] = [{ depth: 0, wordStart: true }];
    for (let index = 0; index < line.length; index += 1) {
      const char = line[index]!;
      const context = contexts[contexts.length - 1]!;
      if (context.quote === "'") {
        if (char === "'") context.quote = undefined;
        continue;
      }
      if (context.quote === 'ansi-c') {
        if (char === '\\') index += 1;
        else if (char === "'") context.quote = undefined;
        continue;
      }
      if (context.quote !== '"' && char === '$' && line[index + 1] === "'") {
        context.quote = 'ansi-c';
        context.wordStart = false;
        index += 1;
        continue;
      }
      if (char === '\\') {
        index += 1;
        context.wordStart = false;
        continue;
      }
      // Substitutions have their own quotes: the inner double quotes in
      // `echo "$(echo "step #2")"` must not close the outer quoted string.
      if (char === '$' && line[index + 1] === '(') {
        context.wordStart = false;
        contexts.push({ end: ')', depth: 1, wordStart: true });
        index += 1;
        continue;
      }
      if (char === '`') {
        if (context.end === '`' && !context.quote) contexts.pop();
        else {
          context.wordStart = false;
          contexts.push({ end: '`', depth: 0, wordStart: true });
        }
        continue;
      }
      if (context.quote === '"') {
        if (char === '"') context.quote = undefined;
        continue;
      }
      if (char === "'" || char === '"') {
        context.quote = char;
        context.wordStart = false;
      } else if (char === '(' && context.end === ')') {
        context.depth += 1;
        context.wordStart = true;
      } else if (char === ')' && context.end === ')') {
        context.depth -= 1;
        if (context.depth === 0) contexts.pop();
        else context.wordStart = true;
      } else if (char === '#' && context.wordStart) {
        return line.slice(0, index);
      } else {
        // A shell comment starts a word, not an escaped space or `step#2`.
        context.wordStart = /[\s;&|()]/.test(char);
      }
    }
    return line;
  };
  const jobCargoSteps = (workflow: string, job: string, verb: string): string[] => {
    const section = jobSection(stripFullLineComments(workflow), job).replace(/\\\r?\n\s*/g, ' ');
    // Cargo's global arguments (including rustup's +toolchain selector)
    // can also sit between the binary and verb.
    const cargoVerb = new RegExp(`\\bcargo(?:\\s+\\S+)*?\\s+${verb}\\b`);
    const stripRunPrefix = (invocation: string): string =>
      invocation.replace(/^\s*(?:-\s*)?run:\s*/, '').trim();
    const literalEcho = /^echo(?:\s+(?:'[^']*'|"[^"$`\\]*"|[\w./=-]+))+\s*$/;
    return section
      .split('\n')
      .map(stripTrailingComment)
      .filter((line) => !literalEcho.test(stripRunPrefix(line)))
      .flatMap((line) => line.split(/\s*(?:&&|\|\||;|&|\|)\s*/))
      .filter((invocation) => !literalEcho.test(stripRunPrefix(invocation)))
      .filter((invocation) => cargoVerb.test(invocation));
  };
  // `--frozen` is cargo's alias for `--locked --offline` (cargo --help).
  const hasLockedFlag = (command: string): boolean =>
    /(?:^|\s)--(?:locked|frozen)(?:\s|$)/.test(command);

  const LOCKED_JOBS = [
    { job: 'api', crate: 'api' },
    { job: 'rust-mb', crate: 'mb' },
    { job: 'rust-ingest', crate: 'ingest' },
    { job: 'rust-repair', crate: 'repair' },
  ] as const;

  const assertJobLocked = (workflow: string, job: string, crate: string) => {
    for (const verb of ['test', 'clippy', 'check']) {
      const steps = jobCargoSteps(workflow, job, verb);
      expect(steps.length, `${job} must keep a cargo ${verb} step`).toBeGreaterThan(0);
      for (const step of steps) {
        expect(step, `${job} cargo ${verb} step must target workers/${crate}`).toContain(
          `workers/${crate}/Cargo.toml`,
        );
        expect(
          hasLockedFlag(step),
          `${job} cargo ${verb} step lost its --locked flag: ${step.trim()}`,
        ).toBe(true);
      }
    }
    expect(
      jobCargoSteps(workflow, job, 'fmt').map((step) => step.trim()),
      `${job} formatting stays unchanged`,
    ).toEqual([`- run: cargo fmt --manifest-path workers/${crate}/Cargo.toml -- --check`]);
  };

  const assertReadmeLockedWorkers = (prose: string) => {
    const testSection = prose.split('## Locked builds in Actions\n')[1]!.split('\n## ')[0]!;
    expect(testSection).toContain('the workspace and api/mb/ingest/repair lockfiles');
    expect(testSection).toContain('Those four Worker jobs also pass --locked to every test/clippy/check');
    expect(testSection).toContain('including wasm32 checks and clippy');
    expect(testSection).toContain('Formatting checks are unchanged.');
    expect(testSection).toContain('The workspace rust-test job separately pins one --locked probe:');
    expect(testSection).toContain('nntune-core --no-default-features.');
    expect(testSection).not.toContain('only the api job passes --locked');
    expect(testSection).not.toContain('jobs resolve without --locked');
    for (const { crate } of LOCKED_JOBS) {
      expect(testSection).toContain(
        `cargo test --locked --manifest-path workers/${crate}/Cargo.toml --all-targets`,
      );
    }
  };

  for (const { job, crate } of LOCKED_JOBS) {
    test(`${job} passes --locked to every test/clippy/check, leaving fmt unchanged`, () => {
      assertJobLocked(ciCode, job, crate);
    });
  }

  test('testing doc documents all four locked Workers and the workspace distinction', () => {
    assertReadmeLockedWorkers(readme);
  });

  test('mutants dropping any compiling flag or hiding an unlocked sibling trip the pins', () => {
    const replaceCommand = (command: string, replacement: string, workflow = ciCode): string => {
      const target = `run: ${command}`;
      const lines = workflow.split('\n');
      const matchesTarget = (line: string) => line.trim().replace(/^- /, '') === target;
      expect(lines.filter(matchesTarget), `unique mutation target: ${command}`).toHaveLength(1);
      expect(replacement).not.toBe(command);
      return lines
        .map((line) => matchesTarget(line) ? line.replace(target, () => `run: ${replacement}`) : line)
        .join('\n');
    };
    const wrappers: Array<(command: string) => string> = [
      (command) => `timeout 600 ${command}`,
      (command) => `(${command})`,
      (command) => `env ${command}`,
      (command) => `RUSTFLAGS="-C target-feature=+simd128" ${command}`,
      (command) => `{ ${command}; }`,
      (command) => `! ${command}`,
      (command) => `echo "$(${command})"`,
      (command) => `echo "\`${command}\`"`,
      (command) => command.replace(/^cargo /, 'cargo +stable '),
      (command) => command.replace(/^cargo /, 'cargo --offline '),
      (command) => command.replace(/^cargo /, 'cargo -q '),
      (command) => command.replace(/^cargo /, 'cargo --config net.offline=true '),
      (command) => `echo "step #2" && ${command}`,
      (command) => `echo 'step #2' && ${command}`,
      (command) => `echo \`echo "step #2"\` && ${command}`,
      (command) => `echo "$(echo 'step #2')" && ${command}`,
      (command) => `echo "\`echo 'step #2'\`" && ${command}`,
      (command) => `echo "$(echo "step #2")" && ${command}`,
      (command) => `echo "\`echo "step #2"\`" && ${command}`,
      (command) => `echo "$( (echo "step #2") )" && ${command}`,
      (command) => `${String.raw`echo "step \" #2"`} && ${command}`,
      (command) => `${String.raw`echo 'step \ #2'`} && ${command}`,
      (command) => `${String.raw`echo step \#2`} && ${command}`,
      (command) => `${String.raw`echo step\ #2`} && ${command}`,
      (command) => `${String.raw`echo $'step \' #2'`} && ${command}`,
      (command) => `echo step#2 && ${command}`,
      (command) => `echo "note; stage" && ${command}`,
      (command) => `echo 'note; stage' && ${command}`,
      (command) => `${command} # --locked`,
      (command) => `echo "step #2" && ${command} # --locked`,
      (command) => `${command};# --locked`,
      (command) => `echo "step #2" && ${command} # "unterminated --locked`,
    ];
    for (const { job, crate } of LOCKED_JOBS) {
      assertJobLocked(ciCode, job, crate);
      const manifest = `--manifest-path workers/${crate}/Cargo.toml`;
      const allTargets = `cargo test --locked ${manifest} --all-targets`;
      const testCommand = jobCargoSteps(ciCode, job, 'test')
        .map((step) => step.trim().replace(/^(?:- )?run: /, ''))
        .find((command) => command === allTargets || command.startsWith(`${allTargets} -- `))!;
      const lockedCommand = `cargo test --locked ${manifest} --lib`;
      const unlockedCommand = `cargo test ${manifest} --doc`;
      const typedDoctests = `cargo test --locked ${manifest} --doc 'postgres::'`;
      const wasmCheck = `cargo check --locked ${manifest} --target wasm32-unknown-unknown`;
      const singleTestWorkflow =
        crate === 'api' ? replaceCommand(typedDoctests, 'echo omit doctests in this control') : ciCode;
      const assertLocked = (workflow: string) => assertJobLocked(workflow, job, crate);

      const compilingCommands = [
        testCommand,
        ...(crate === 'api' ? [typedDoctests] : []),
        `cargo clippy --locked ${manifest} --all-targets -- -D warnings`,
        wasmCheck,
        ...(crate === 'mb' ? [`${wasmCheck} --features snapshot-spike`] : []),
        ...(crate === 'repair'
          ? [`cargo clippy --locked ${manifest} --target wasm32-unknown-unknown -- -D warnings`]
          : []),
      ];
      for (const command of compilingCommands) {
        for (const replacement of [
          command.replace(' --locked', ''),
          `${command.replace(' --locked', '')} # --locked`,
          command.replace('--locked', '--frozen-lockfile'),
        ]) {
          const mutant = replaceCommand(command, replacement);
          expect(() => assertLocked(mutant), replacement).toThrow();
        }
        const frozen = command.replace('--locked', '--frozen');
        expect(() => assertLocked(replaceCommand(command, frozen)), frozen).not.toThrow();
      }

      for (const separator of ['&&', '||', ';', '&', '|', '|&']) {
        for (const commands of [
          [lockedCommand, unlockedCommand],
          [unlockedCommand, lockedCommand],
        ]) {
          const chain = commands.join(` ${separator} `) + (separator === '&' ? ' & wait' : '');
          const mutant = replaceCommand(testCommand, chain);
          expect(() => assertLocked(mutant), chain).toThrow();
        }
      }
      for (const wrap of wrappers) {
        for (const locked of [false, true]) {
          const command = `cargo test ${locked ? '--locked ' : ''}${manifest} --doc`;
          const sibling = replaceCommand(testCommand, `${lockedCommand} && ${wrap(command)}`);
          if (locked) {
            expect(() => assertLocked(sibling), wrap(command)).not.toThrow();
          } else {
            expect(() => assertLocked(sibling), wrap(command)).toThrow();
          }
        }
      }
      for (const quote of ["'", '"']) {
        const echoSibling = `${lockedCommand} && echo ${quote}${unlockedCommand}${quote}`;
        expect(() => assertLocked(replaceCommand(testCommand, echoSibling))).not.toThrow();
        for (const separator of [';', '&&', '||', '&', '|', '|&']) {
          for (const locked of [false, true]) {
            const echoOnly = `echo ${quote}note${separator} cargo test ${locked ? '--locked ' : ''}${manifest}${quote}`;
            const mutant = replaceCommand(testCommand, echoOnly, singleTestWorkflow);
            expect(
              () => assertLocked(mutant),
              `literal echo is not a ${job} test step: ${echoOnly}`,
            ).toThrow();
          }
        }
      }
      for (const verb of ['test', 'clippy', 'check', 'fmt']) {
        const commented = ciCode.replace(
          new RegExp(`^([ \\t]*)(?:- )?run: cargo ${verb}[^\\n]*workers/${crate}/Cargo\\.toml[^\\n]*$`, 'gm'),
          '$1# removed compiling/formatting step',
        );
        expect(commented, `${job} ${verb} comment mutation must change the workflow`).not.toBe(ciCode);
        expect(() => assertLocked(commented), `${job} must keep a real ${verb} step`).toThrow();
      }
      const fmtCommand = `cargo fmt ${manifest} -- --check`;
      const lockedFmt = replaceCommand(fmtCommand, `cargo fmt --locked ${manifest} -- --check`);
      expect(() => assertLocked(lockedFmt), `${job} fmt must not gain --locked`).toThrow();
    }
  });

  test('testing doc policy drift trips the same four-Worker contract guard', () => {
    assertReadmeLockedWorkers(readme);
    for (const [original, replacement] of [
      ['api/mb/ingest/repair lockfiles', 'api lockfile'],
      ['Those four Worker jobs also pass --locked to every test/clippy/check', 'only the api job passes --locked to test/clippy/check'],
      ['including wasm32 checks and clippy', 'excluding wasm32 checks and clippy'],
      ['Formatting checks are unchanged.', 'Formatting checks now pass --locked.'],
      ['The workspace rust-test job separately pins one --locked probe:', 'The workspace rust-test job locks every invocation:'],
      ['nntune-core --no-default-features.', 'nntune-core --all-features.'],
      ...LOCKED_JOBS.map(({ crate }) => [
        `cargo test --locked --manifest-path workers/${crate}/Cargo.toml --all-targets`,
        `cargo test --manifest-path workers/${crate}/Cargo.toml --all-targets`,
      ]),
    ]) {
      expect(readme.split(original!), `unique prose mutation target: ${original}`).toHaveLength(2);
      const mutant = readme.replace(original!, replacement!);
      expect(() => assertReadmeLockedWorkers(mutant), replacement).toThrow();
    }
    const stalePolicy = readme.replace(
      'Formatting checks are unchanged.',
      'Formatting checks are unchanged. Worker jobs resolve without --locked.',
    );
    expect(() => assertReadmeLockedWorkers(stalePolicy)).toThrow();
  });
});

test.describe('deployed-build identity wiring (static pin)', () => {
  test('contract carries the build identity path', () => {
    const contract = readFileSync(new URL('../helpers/contract.ts', import.meta.url), 'utf8');
    expect(contract).toContain("build: '/api/build'");
  });

  test('build-identity helper exposes the promotion/verdict contract', () => {
    const helper = readFileSync(
      new URL('../helpers/build-identity.ts', import.meta.url),
      'utf8',
    );
    expect(helper).toContain('export function expectedPromotionSha');
    expect(helper).toContain('export function extractDeployedSha');
    expect(helper).toContain('export function assertDeployedBuildMatchesPromotion');
    expect(helper).toContain('EXPECTED_BUILD_SHA');
    expect(helper).not.toContain('child_process');
    expect(helper).not.toContain('spawnSync');
    expect(helper).not.toContain('execSync');
    expect(helper).not.toContain('process.env.STAGING_BASE_URL');
    expect(helper).not.toContain('stagingBaseUrl(');
  });

  test('build-identity legs compare the serving build with the promotion SHA via the shared live helper', () => {
    const helper = readFileSync(
      new URL('../helpers/build-identity-live.ts', import.meta.url),
      'utf8',
    );
    expect(helper).toContain('export async function assertServingBuildMatchesPromotion');
    expect(helper).toContain('API.build');
    expect(helper).toContain('expectedPromotionSha(');
    expect(helper).toContain('extractDeployedSha(');
    expect(helper).toContain('assertDeployedBuildMatchesPromotion(');
    expect(helper).toContain('assertNoAccessWall(');
    expect(helper).toContain('apiGet(');
    expect(helper).toContain('accessHeaders(');
    expect(helper).not.toContain('rev-parse');
    expect(helper).not.toContain('child_process');

    const opener = readFileSync(
      new URL('../tests/build-identity.spec.ts', import.meta.url),
      'utf8',
    );
    expect(opener).toContain(
      'deployed build matches the promotion SHA (exact-head staging evidence)',
    );
    expect(opener).toContain("'unknown'");
    expect(opener).toContain('STAGING_BASE_URL not configured (pre-deploy)');
    expect(opener).not.toMatch(/^test\.skip\(\s*\n?\s*!process\.env\.STAGING_BASE_URL/m);

    const closer = readFileSync(
      new URL('../tests/zz-build-identity-final.spec.ts', import.meta.url),
      'utf8',
    );
    expect(closer).toContain(
      'deployed build still matches the promotion SHA at journey end (superseded-deploy guard)',
    );
    expect(closer).toContain('superseded by a newer deploy');
    expect(closer).toContain('STAGING_BASE_URL not configured (pre-deploy)');
    expect(closer).not.toMatch(/^test\.skip\(\s*\n?\s*!process\.env\.STAGING_BASE_URL/m);
  });

  test('closing identity check runs last under the serial config', () => {
    // Playwright runs test files alphabetically with a single worker and no
    // parallelism, so the `zz-` prefix sorts the closing read after every
    // other spec.
    const configSource = readFileSync(
      new URL('../playwright.config.ts', import.meta.url),
      'utf8',
    );
    expect(configSource).toMatch(/workers:\s*1/);
    expect(configSource).toMatch(/fullyParallel:\s*false/);
    const specs = readdirSync(fileURLToPath(new URL('../tests/', import.meta.url))).filter(
      (name) => name.endsWith('.spec.ts'),
    );
    expect(specs).toContain('zz-build-identity-final.spec.ts');
    for (const name of specs) {
      expect(
        name <= 'zz-build-identity-final.spec.ts',
        `${name} must sort before the closing identity check`,
      ).toBe(true);
    }
  });

  test('synthetic smoke stays health-only (monitoring cannot mint same-build evidence)', () => {
    const pkg = JSON.parse(
      readFileSync(new URL('../package.json', import.meta.url), 'utf8'),
    ) as { scripts: Record<string, string> };
    expect(pkg.scripts['e2e:smoke']).toContain('tests/health.spec.ts');
    expect(pkg.scripts['e2e:smoke']).not.toContain('build-identity');
    expect(pkg.scripts['test:unit']).toContain('tests/build-identity.spec.ts');
    expect(pkg.scripts['test:unit']).toContain('tests/zz-build-identity-final.spec.ts');
    expect(pkg.scripts['test:unit']).not.toContain('two-track-fixture');
    expect(pkg.scripts['test:unit']).toContain('tests/provider-budget.spec.ts');
  });
});

const gateScript = new URL('../scripts/enforce-journey-evidence.mjs', import.meta.url);
const gateScriptSource = readFileSync(gateScript, 'utf8');

function runGateScript(
  junitXml: string | null,
  env: Record<string, string | undefined> = {},
): { status: number | null; output: string; summary: string } {
  const probe = mkdtempSync(join(process.env.PAPERCLIP_RUN_SCRATCH_DIR || tmpdir(), 'journey-gate-'));
  try {
    mkdirSync(join(probe, 'test-results'), { recursive: true });
    if (junitXml !== null) writeFileSync(join(probe, 'test-results', 'junit.xml'), junitXml);
    const summaryFile = join(probe, 'summary.md');
    const result = spawnSync(process.execPath, [fileURLToPath(gateScript)], {
      encoding: 'utf8',
      timeout: 10_000,
      cwd: probe,
      env: {
        PATH: process.env.PATH,
        JUNIT_PATH: 'test-results/junit.xml',
        MAX_ALLOWED_SKIPS: '10',
        REQUIRE_QA_AUTH_TOKEN: 'false',
        GITHUB_STEP_SUMMARY: summaryFile,
        ...env,
      },
    });
    expect(result.error).toBeUndefined();
    expect(result.signal).toBeNull();
    let summary = '';
    try {
      summary = readFileSync(summaryFile, 'utf8');
    } catch {
      summary = '';
    }
    return { status: result.status, output: result.stdout + result.stderr, summary };
  } finally {
    rmSync(probe, { recursive: true, force: true });
  }
}

const PARKED_QUEUE =
  '<testcase classname="player-queue-order.spec.ts" name="player queue advances in library-selection order"><skipped message="parked (user NZB ingest retired)"/></testcase>';
const FIXME_MBIDS =
  '<testcase classname="ingest-play-meter.spec.ts" name="ingested track carries recording_mbids"><skipped message="fixme"/></testcase>';
const PASSING = (file: string, name: string) =>
  `<testcase classname="${file}" name="${name}"/>`;

function suiteXml(testcases: string): string {
  const tests = (testcases.match(/<testcase\b/g) ?? []).length;
  const skipped = (testcases.match(/<skipped[\s>/]/g) ?? []).length;
  const failures = (testcases.match(/<failure[\s>/]/g) ?? []).length;
  return (
    '<?xml version="1.0" encoding="UTF-8"?>\n<testsuites>\n' +
    `<testsuite name="staging" tests="${tests}" failures="${failures}" errors="0" skipped="${skipped}">\n` +
    testcases +
    '\n</testsuite>\n</testsuites>\n'
  );
}

const CATALOGUE_FRESH_CASES = [
  'catalogue aliases return the same library for each fresh account',
  'catalogue collections expose member-scoped array contracts for a fresh account',
  'Library renders the real API state for a fresh account',
  'admin-published rich catalogue is shared by two fresh accounts',
] as const;
const M1_NAMED_CASES = [
  ['ingest-play-meter.spec.ts', 'ingested track carries recording_mbids'],
  ['ingest-play-meter.spec.ts', 'NZB fixture ingests and appears in the library'],
  ['ingest-play-meter.spec.ts', 'ingested library persists across reload without re-import'],
  ['ingest-play-meter.spec.ts', 'streaming answers byte Ranges with 206 + Content-Range'],
  ['ingest-play-meter.spec.ts', 'usage meter increases after streaming and shows plan metadata'],
  ['ingest-play-meter.spec.ts', 'ingested audio actually plays in the browser'],
  ['ingest-play-meter.spec.ts', 'player UI seek moves the active audio position and playback continues'],
  ['ingest-play-meter.spec.ts', 'Media Session metadata reflects the playing ingested track'],
  ['player-queue-order.spec.ts', 'NZB fixture ingests and appears in the library'],
  ['player-queue-order.spec.ts', 'player queue advances in library-selection order'],
  ['ingest-play-meter.spec.ts', 'over-limit staging account is refused with a plan-limit status'],
] as const;
const CONFIGURED_JOURNEY_ENV = {
  REQUIRE_QA_AUTH_TOKEN: 'true',
  QA_AUTH_TOKEN: 'dummy-qa-token',
  MAX_ALLOWED_SKIPS: '12',
};
const cataloguePassingCases = () => CATALOGUE_FRESH_CASES.map((name) =>
  PASSING('catalogue.spec.ts', name),
).join('');
const parkedM1Cases = () => M1_NAMED_CASES.map(([file, name]) =>
  PASSING(file, `journey › ${name}`).replace('/>', '><skipped/></testcase>'),
).join('');

test.describe('journey evidence gate (all-skipped must fail)', () => {
  test('configured full journey reports catalogue passes and named M1 skips honestly', () => {
    const result = runGateScript(suiteXml(cataloguePassingCases() + parkedM1Cases()), {
      ...CONFIGURED_JOURNEY_ENV, SHARED_CATALOGUE_PUBLISHED: 'true',
    });
    expect(result.status).toBe(0);
    expect(result.summary).toContain('| 15 | 4 | 11 | 0 |');
    for (const name of CATALOGUE_FRESH_CASES) {
      expect(result.summary).toContain(`catalogue.spec.ts: ${name} | passed |`);
    }
    for (const [file, name] of M1_NAMED_CASES) {
      expect(result.summary).toContain(`${file}: ${name} | skipped |`);
    }
    expect(result.summary).toContain('do not establish populated-library isolation');
    expect(result.summary).toContain('skips, never playback or metering proof');
  });

  test('parked populated catalogue uses its skip budget without granting acceptance', () => {
    const name = CATALOGUE_FRESH_CASES[3];
    const cases = cataloguePassingCases().replace(PASSING('catalogue.spec.ts', name),
      PASSING('catalogue.spec.ts', name).replace('/>', '><skipped/></testcase>'));
    const xml = suiteXml(cases + parkedM1Cases());
    const result = runGateScript(xml, CONFIGURED_JOURNEY_ENV);
    expect(result.status).toBe(0);
    expect(result.summary).toContain('| 15 | 3 | 12 | 0 |');
    expect(result.summary).toContain(`${name} | skipped |`);
    expect(result.summary).not.toContain(`${name} | passed |`);
    expect(result.summary).toContain('PARKED: shared catalogue requires an admin-consumer publish');
    expect(result.summary).toContain('SHARED_CATALOGUE_PUBLISHED=true');
    expect(result.summary).toContain('A park is not acceptance.');
    const overBudget = runGateScript(xml, { ...CONFIGURED_JOURNEY_ENV, MAX_ALLOWED_SKIPS: '11' });
    expect(overBudget.status).not.toBe(0);
    expect(overBudget.output).toContain('above the allow-list budget of 11');
    const published = runGateScript(xml, { ...CONFIGURED_JOURNEY_ENV, SHARED_CATALOGUE_PUBLISHED: 'true' });
    expect(published.status).not.toBe(0);
    expect(published.summary).toContain(`${name} | skipped |`);
    expect(published.output).toContain('outside the allow-list');
  });

  for (const published of ['false', 'true']) {
    test(`passing empty controls cannot replace a missing populated catalogue leg (published=${published})`, () => {
      const name = CATALOGUE_FRESH_CASES[3];
      const cases = cataloguePassingCases().replace(PASSING('catalogue.spec.ts', name), '');
      const result = runGateScript(suiteXml(cases + parkedM1Cases()), {
        ...CONFIGURED_JOURNEY_ENV, SHARED_CATALOGUE_PUBLISHED: published,
      });
      expect(result.status).not.toBe(0);
      expect(result.summary).toContain(`${name} | missing |`);
      expect(result.output).toContain('required named journey evidence is incomplete');
    });
  }

  test('configured full journey rejects a missing catalogue case', () => {
    const cases = cataloguePassingCases().replace(PASSING('catalogue.spec.ts', CATALOGUE_FRESH_CASES[0]), '');
    const result = runGateScript(suiteXml(cases + parkedM1Cases()), CONFIGURED_JOURNEY_ENV);
    expect(result.status).not.toBe(0);
    expect(result.summary).toContain(`${CATALOGUE_FRESH_CASES[0]} | missing |`);
    expect(result.output).toContain('required named journey evidence is incomplete');
  });

  test('configured full journey rejects a skipped catalogue case', () => {
    const cases = cataloguePassingCases().replace('/>', '><skipped/></testcase>');
    const result = runGateScript(suiteXml(cases + parkedM1Cases()), {
      ...CONFIGURED_JOURNEY_ENV, MAX_ALLOWED_SKIPS: '12',
    });
    expect(result.status).not.toBe(0);
    expect(result.summary).toContain(`${CATALOGUE_FRESH_CASES[0]} | skipped |`);
    expect(result.output).toContain('outside the allow-list');
  });

  test('configured full journey rejects duplicate catalogue evidence', () => {
    const cases = cataloguePassingCases() + PASSING('catalogue.spec.ts', CATALOGUE_FRESH_CASES[0]);
    const result = runGateScript(suiteXml(cases + parkedM1Cases()), CONFIGURED_JOURNEY_ENV);
    expect(result.status).not.toBe(0);
    expect(result.summary).toContain(`${CATALOGUE_FRESH_CASES[0]} | duplicate |`);
  });

  test('another spec cannot satisfy required catalogue evidence', () => {
    const cases = cataloguePassingCases().replace('classname="catalogue.spec.ts"', 'classname="other.spec.ts"');
    const result = runGateScript(suiteXml(cases + parkedM1Cases()), CONFIGURED_JOURNEY_ENV);
    expect(result.status).not.toBe(0);
    expect(result.summary).toContain(`${CATALOGUE_FRESH_CASES[0]} | missing |`);
  });

  test('omitting a parked M1 leg is not complete named evidence', () => {
    const cases = parkedM1Cases().replace(/<testcase\b[^>]*>[\s\S]*?<\/testcase>/, '');
    const result = runGateScript(suiteXml(cataloguePassingCases() + cases), CONFIGURED_JOURNEY_ENV);
    expect(result.status).not.toBe(0);
    expect(result.summary).toContain('ingested track carries recording_mbids | missing |');
  });
  test('all-skipped evidence fails and reports empty counts', () => {
    const xml = suiteXml(
      PASSING('a.spec.ts', 'journey one').replace('/>', '><skipped message="seam unconfigured"/></testcase>') +
        PASSING('b.spec.ts', 'journey two').replace('/>', '><skipped message="seam unconfigured"/></testcase>'),
    );
    const result = runGateScript(xml);
    expect(result.status).not.toBe(0);
    expect(result.output).toContain('every journey skipped');
    expect(result.summary).toContain('| 2 | 0 | 2 | 0 |');
  });

  test('zero test cases fail as zero journeys ran', () => {
    const xml = suiteXml('');
    const result = runGateScript(xml);
    expect(result.status).not.toBe(0);
    expect(result.output).toContain('zero journeys ran');
  });

  test('only the recording_mbids fixme passes within budget with counts', () => {
    const xml = suiteXml(
      PASSING('signup.spec.ts', 'signup creates an account') +
        PASSING('player-queue-order.spec.ts', 'player queue advances in library-selection order') +
        FIXME_MBIDS,
    );
    const result = runGateScript(xml);
    expect(result.status).toBe(0);
    expect(result.summary).toContain('| 3 | 2 | 1 | 0 |');
    expect(result.summary).toContain('PASS');
  });

  test('a parked queue-order skip passes within budget', () => {
    const xml = suiteXml(PASSING('health.spec.ts', 'passing journey') + PARKED_QUEUE);
    const result = runGateScript(xml);
    expect(result.status).toBe(0);
    expect(result.summary).toContain('| 2 | 1 | 1 | 0 |');
    expect(result.summary).toContain('PASS');
  });

  const REAL_NZB_SKIP_CASES: Array<[string, string]> = [
    ['ingest-play-meter.spec.ts', 'NZB fixture ingests and appears in the library'],
    ['ingest-play-meter.spec.ts', 'ingested library persists across reload without re-import'],
    ['ingest-play-meter.spec.ts', 'streaming answers byte Ranges with 206 + Content-Range'],
    ['ingest-play-meter.spec.ts', 'usage meter increases after streaming and shows plan metadata'],
    ['ingest-play-meter.spec.ts', 'ingested audio actually plays in the browser'],
    [
      'ingest-play-meter.spec.ts',
      'player UI seek moves the active audio position and playback continues',
    ],
    ['ingest-play-meter.spec.ts', 'Media Session metadata reflects the playing ingested track'],
    ['ingest-play-meter.spec.ts', 'over-limit staging account is refused with a plan-limit status'],
    ['player-queue-order.spec.ts', 'player queue advances in library-selection order'],
    ['player-queue-order.spec.ts', 'NZB fixture ingests and appears in the library'],
  ];

  function realNzbXml(): string {
    return suiteXml(
      PASSING('signup.spec.ts', 'signup creates an account') +
        FIXME_MBIDS +
        REAL_NZB_SKIP_CASES.map(
          ([file, name]) =>
            `<testcase classname="${file}" name="${name}"><skipped message="real-NZB RAR set"/></testcase>`,
        ).join(''),
    );
  }

  const PARKED_SKIP_CASES: Array<[string, string]> = [...REAL_NZB_SKIP_CASES];

  function parkedSkipsXml(): string {
    const parked = PARKED_SKIP_CASES.map(
      ([file, name]) =>
        `<testcase classname="${file}" name="${name}"><skipped message="parked (user NZB ingest retired)"/></testcase>`,
    ).join('');
    const [dupFile, dupName] = PARKED_SKIP_CASES[0]!;
    return (
      parked +
      `<testcase classname="${dupFile}" name="${dupName}"><skipped message="parked (user NZB ingest retired)"/></testcase>`
    );
  }

  test('real-NZB mode passes the fixme plus the fixed RAR-set skips', () => {
    const result = runGateScript(realNzbXml(), { REAL_NZB_MODE: 'true' });
    expect(result.status).toBe(0);
    expect(result.summary).toContain('| 12 | 1 | 11 | 0 |');
    expect(result.summary).toContain('real-NZB mode');
    expect(result.summary).toContain('PASS');
  });

  test('the same RAR-set skips fail in standard mode at a ten-skip budget', () => {
    const result = runGateScript(realNzbXml());
    expect(result.status).not.toBe(0);
    expect(result.output).toContain('above the allow-list budget');
  });

  test('standard mode passes the legacy parked-leg evidence at a budget of 11', () => {
    const result = runGateScript(realNzbXml(), { MAX_ALLOWED_SKIPS: '11' });
    expect(result.status).toBe(0);
    expect(result.summary).toContain('| 12 | 1 | 11 | 0 |');
    expect(result.summary).toContain('standard mode');
    expect(result.summary).toContain('PASS');
  });

  test('real-NZB mode still fails an unknown skip', () => {
    const xml = suiteXml(
      PASSING('health.spec.ts', 'GET /api/health reports ok:true') +
        FIXME_MBIDS +
        '<testcase classname="scoped-credentials.spec.ts" name="lifecycle mints a session"><skipped message="no token"/></testcase>',
    );
    const result = runGateScript(xml, { REAL_NZB_MODE: 'true' });
    expect(result.status).not.toBe(0);
    expect(result.output).toContain('outside the allow-list');
    expect(result.output).toContain('scoped-credentials.spec.ts lifecycle mints a session');
  });

  test('real-NZB mode still fails a failure without leaking failure text', () => {
    const marker = 'SENTINEL-FAILURE-VALUE-REAL-NZB';
    const xml = suiteXml(
      PASSING('health.spec.ts', 'GET /api/health reports ok:true') +
        `<testcase classname="ingest-play-meter.spec.ts" name="NZB fixture ingests and appears in the library"><failure message="boom">${marker} in failure text</failure></testcase>`,
    );
    const result = runGateScript(xml, { REAL_NZB_MODE: 'true' });
    expect(result.status).not.toBe(0);
    expect(result.output).toContain('failing test(s)');
    expect(result.output).not.toContain(marker);
    expect(result.summary).not.toContain(marker);
  });

  test('a duplicated RAR-set allowance fails even in real-NZB mode', () => {
    const [file, name] = REAL_NZB_SKIP_CASES[REAL_NZB_SKIP_CASES.length - 1]!;
    const dup =
      `<testcase classname="${file}" name="${name}"><skipped message="real-NZB RAR set"/></testcase>` +
      `<testcase classname="${file}" name="${name}"><skipped message="real-NZB RAR set"/></testcase>`;
    const xml = suiteXml(PASSING('health.spec.ts', 'GET /api/health reports ok:true') + dup);
    const result = runGateScript(xml, { REAL_NZB_MODE: 'true' });
    expect(result.status).not.toBe(0);
    expect(result.output).toContain('outside the allow-list');
  });

  test('the script default budget is twelve when MAX_ALLOWED_SKIPS is unset', () => {
    const sharedSkip = PASSING('catalogue.spec.ts', CATALOGUE_FRESH_CASES[3])
      .replace('/>', '><skipped/></testcase>');
    const xml = suiteXml(PASSING('health.spec.ts', 'passing journey') + parkedM1Cases() + sharedSkip);
    const atDefault = runGateScript(xml, { MAX_ALLOWED_SKIPS: undefined });
    expect(atDefault.status).toBe(0);
    const atEleven = runGateScript(xml, { MAX_ALLOWED_SKIPS: '11' });
    expect(atEleven.status).not.toBe(0);
    expect(atEleven.output).toContain('above the allow-list budget of 11');
  });

  test('skips above the budget still fail', () => {
    const xml = suiteXml(
      PASSING('health.spec.ts', 'GET /api/health reports ok:true') + FIXME_MBIDS + parkedSkipsXml(),
    );
    const result = runGateScript(xml);
    expect(result.status).not.toBe(0);
    expect(result.output).toContain('above the allow-list budget');
  });

  test('a skip outside the allow-list fails and names the test', () => {
    const xml = suiteXml(
      PASSING('health.spec.ts', 'GET /api/health reports ok:true') +
        '<testcase classname="scoped-credentials.spec.ts" name="lifecycle mints a session"><skipped message="no token"/></testcase>',
    );
    const result = runGateScript(xml);
    expect(result.status).not.toBe(0);
    expect(result.output).toContain('outside the allow-list');
    expect(result.output).toContain('scoped-credentials.spec.ts lifecycle mints a session');
  });

  test('failures fail the gate without leaking failure text', () => {
    const marker = 'SENTINEL-FAILURE-VALUE-GATE';
    const xml = suiteXml(
      PASSING('health.spec.ts', 'GET /api/health reports ok:true') +
        `<testcase classname="ingest.spec.ts" name="NZB ingests"><failure message="boom">${marker} in failure text</failure></testcase>`,
    );
    const result = runGateScript(xml);
    expect(result.status).not.toBe(0);
    expect(result.output).toContain('failing test(s)');
    expect(result.output).not.toContain(marker);
    expect(result.summary).not.toContain(marker);
  });

  test('absent junit evidence on a configured run fails closed', () => {
    const result = runGateScript(null, { JUNIT_PATH: 'test-results/absent.xml' });
    expect(result.status).not.toBe(0);
    expect(result.output).toContain('no junit evidence');
  });

  test('missing seam token fails a token-required run, passes otherwise', () => {
    const xml = suiteXml(PASSING('health.spec.ts', 'GET /api/health reports ok:true'));
    const required = runGateScript(xml, { REQUIRE_QA_AUTH_TOKEN: 'true', QA_AUTH_TOKEN: '' });
    expect(required.status).not.toBe(0);
    expect(required.output).toContain('QA_AUTH_TOKEN is not set');
    expect(required.summary).toContain('| 1 | 1 | 0 | 0 |');
    expect(required.summary).toContain('seam token: missing');
    const provided = runGateScript(xml, {
      REQUIRE_QA_AUTH_TOKEN: 'true',
      QA_AUTH_TOKEN: 'dummy-qa-token',
    });
    expect(provided.status).not.toBe(0);
    expect(provided.output).toContain('required named journey evidence is incomplete');
    const notRequired = runGateScript(xml, { REQUIRE_QA_AUTH_TOKEN: 'false', QA_AUTH_TOKEN: '' });
    expect(notRequired.status).toBe(0);
  });

  test('allow-list reasons name the owning specs', () => {
    expect(gateScriptSource).toContain('ingest-play-meter');
    expect(gateScriptSource).toContain('REAL_NZB_ALLOWED_SKIPS');
    expect(gateScriptSource).toContain('REAL_NZB_MODE');
    expect(gateScriptSource).toContain('player-queue-order');
    expect(gateScriptSource).not.toContain('two-track-fixture');
    expect(gateScriptSource).toContain('reason');
  });

  const REPORTER_GREEN =
    '<?xml version="1.0" encoding="UTF-8"?>\n' +
    '<testsuites id="" name="" tests="4" failures="0" skipped="1" errors="0" time="0.27">\n' +
    '<testsuite name="ingest-play-meter.spec.ts" timestamp="2026-10-19T03:09:03.424Z" hostname="" tests="2" failures="0" skipped="1" time="0.002" errors="0">\n' +
    '<testcase name="ingest play meter browser › passing journey" classname="ingest-play-meter.spec.ts" time="0.002">\n' +
    '<properties>\n<property name="serial" value="">\n</property>\n</properties>\n' +
    '</testcase>\n' +
    '<testcase name="ingest play meter browser › ingested track carries recording_mbids" classname="ingest-play-meter.spec.ts">\n' +
    '<properties>\n<property name="serial" value="">\n</property>\n<property name="fixme" value="">\n</property>\n</properties>\n' +
    '<skipped>\n</skipped>\n' +
    '</testcase>\n' +
    '</testsuite>\n' +
    '<testsuite name="player-queue-order.spec.ts" timestamp="2026-10-19T03:09:03.424Z" hostname="" tests="2" failures="0" skipped="0" time="0" errors="0">\n' +
    '<testcase name="queue order › passing journey" classname="player-queue-order.spec.ts" time="0.001">\n' +
    '<properties>\n<property name="serial" value="">\n</property>\n</properties>\n' +
    '</testcase>\n' +
    '<testcase name="player queue follows library-selection order › player queue advances in library-selection order" classname="player-queue-order.spec.ts" time="0.001">\n' +
    '<properties>\n<property name="serial" value="">\n</property>\n</properties>\n' +
    '</testcase>\n' +
    '</testsuite>\n' +
    '</testsuites>\n';

  const REPORTER_THROWN_ERROR_MARKER = 'SENTINEL-THROWN-VALUE-GATE';
  const REPORTER_THROWN_ERROR =
    '<?xml version="1.0" encoding="UTF-8"?>\n' +
    '<testsuites id="" name="" tests="3" failures="0" skipped="1" errors="1" time="0.28">\n' +
    '<testsuite name="ingest-play-meter.spec.ts" timestamp="2026-10-19T03:09:03.424Z" hostname="" tests="3" failures="0" skipped="1" time="0.002" errors="1">\n' +
    '<testcase name="ingest play meter browser › passing journey" classname="ingest-play-meter.spec.ts" time="0.002">\n' +
    '</testcase>\n' +
    '<testcase name="ingest play meter browser › ingested track carries recording_mbids" classname="ingest-play-meter.spec.ts">\n' +
    '<properties>\n<property name="fixme" value="">\n</property>\n</properties>\n' +
    '<skipped>\n</skipped>\n' +
    '</testcase>\n' +
    `<testcase name="thrown error journey" classname="ingest-play-meter.spec.ts" time="0">\n` +
    '<system-out>\n<![CDATA[\n[[ATTACHMENT|../../test-results/sample-thrown-error-journey/error-context.md]]\n]]>\n</system-out>\n' +
    `<error message="boom" type="Error">\n<![CDATA[thrown error journey ${REPORTER_THROWN_ERROR_MARKER} in error text]]>\n</error>\n` +
    '</testcase>\n' +
    '</testsuite>\n' +
    '</testsuites>\n';

  test('reporter-shaped green evidence with root counts and paired skips passes', () => {
    const result = runGateScript(REPORTER_GREEN);
    expect(result.status).toBe(0);
    expect(result.summary).toContain('| 4 | 3 | 1 | 0 |');
    expect(result.summary).toContain('PASS');
  });

  test('a thrown Error (errors=1, failures=0) fails without leaking error text', () => {
    const result = runGateScript(REPORTER_THROWN_ERROR);
    expect(result.status).not.toBe(0);
    expect(result.output).toContain('failing test(s)');
    expect(result.output).not.toContain(REPORTER_THROWN_ERROR_MARKER);
    expect(result.summary).not.toContain(REPORTER_THROWN_ERROR_MARKER);
    expect(result.summary).toContain('| 3 | 2 | 1 | 1 |');
  });

  test('a same-titled skip from another file fails outside the allow-list', () => {
    const xml = suiteXml(
      PASSING('health.spec.ts', 'GET /api/health reports ok:true') +
        FIXME_MBIDS.replace('ingest-play-meter.spec.ts', 'other.spec.ts'),
    );
    const result = runGateScript(xml);
    expect(result.status).not.toBe(0);
    expect(result.output).toContain('outside the allow-list');
  });

  test('one allow-list entry cannot cover two skips', () => {
    const xml = suiteXml(
      PASSING('health.spec.ts', 'GET /api/health reports ok:true') +
        FIXME_MBIDS +
        FIXME_MBIDS,
    );
    const result = runGateScript(xml, { MAX_ALLOWED_SKIPS: '2' });
    expect(result.status).not.toBe(0);
    expect(result.output).toContain('outside the allow-list');
  });

  test('unattributed skips fail closed when the count exceeds listed cases', () => {
    const listed = suiteXml(
      PASSING('health.spec.ts', 'GET /api/health reports ok:true') +
        FIXME_MBIDS,
    );
    const xml = listed.replace('tests="2"', 'tests="3"').replace('skipped="1"', 'skipped="2"');
    const result = runGateScript(xml, { MAX_ALLOWED_SKIPS: '5' });
    expect(result.status).not.toBe(0);
    expect(result.output).toContain('could not be identified');
  });

  test('non-numeric counts fail closed as unparseable', () => {
    const xml = suiteXml(FIXME_MBIDS).replace('skipped="1"', 'skipped="x"');
    const result = runGateScript(xml);
    expect(result.status).not.toBe(0);
    expect(result.output).toContain('could not parse');
  });

});

test.describe('staging real-NZB leg retired (static pin)', () => {
  test('provider 430 control constrains itself to one connection with fail-fast 502', () => {
    const control = readFileSync(
      new URL('./provider-430-control.spec.ts', import.meta.url),
      'utf8',
    );
    expect(control).toContain('test.describe.configure({ retries: 0 })');
    expect(control).toMatch(/finally[\s\S]*socket\.destroy\(\)/);
    expect(control).toContain('failing fast with no retry');
    expect(control).toContain('peakConnections');
    expect(control).toContain('bytesFetched');
  });

  test('ci carries the tracked-NZB guard and gates Check on it', () => {
    const guard = jobSection(ciWorkflow, 'public-text');
    expect(guard).toContain("grep -i '\\.nzb$'");
    expect(guard).not.toContain("git ls-files '*.nzb'");
    expect(jobSection(ciWorkflow, 'check')).toMatch(/^    needs:\n      \[\n(?:        [\w-]+,\n)*        public-text,\n/m);
  });
});

const mbImportDockerfile = readFileSync(
  new URL('../../containers/mb-import/Dockerfile', import.meta.url),
  'utf8',
);

function mbImportBaseDigest(dockerfile: string): { tag: string; digest: string } {
  const matches = [
    ...dockerfile.matchAll(
      /^\s*FROM\s+postgres:([^\s@]+)@(sha256:[0-9a-f]{64})\s+AS\s+base\b/gim,
    ),
  ];
  expect(matches, 'mb-import Dockerfile must carry exactly one postgres AS base FROM').toHaveLength(1);
  return { tag: matches[0]![1]!, digest: matches[0]![2]! };
}

function mbImportServiceDigest(mbImportSection: string): { tag: string; digest: string } {
  const matches = [
    ...mbImportSection.matchAll(
      /^\s*image:\s*postgres:([^\s@]+)@(sha256:[0-9a-f]{64})\b/gim,
    ),
  ];
  expect(matches, 'mb-import job must carry exactly one postgres service image').toHaveLength(1);
  return { tag: matches[0]![1]!, digest: matches[0]![2]! };
}

function assertMbImportPostgresParity(ciWorkflowText: string, dockerfileText: string): void {
  const service = mbImportServiceDigest(jobSection(ciWorkflowText, 'mb-import'));
  const base = mbImportBaseDigest(dockerfileText);
  expect(
    service.tag,
    `mb-import postgres tag drift: CI services ${service.tag} vs Dockerfile FROM ${base.tag} (re-pin both deliberately)`,
  ).toBe(base.tag);
  expect(
    service.digest,
    `mb-import postgres digest drift: CI services ${service.digest} vs Dockerfile FROM ${base.digest} (re-pin both deliberately)`,
  ).toBe(base.digest);
}

test.describe('mb-import postgres parity (static pin)', () => {
  test('CI service image digest equals the shipped Dockerfile base digest', () => {
    assertMbImportPostgresParity(ciWorkflow, mbImportDockerfile);
  });

  test('single-side digest or tag mutants fail the pin', () => {
    const base = mbImportBaseDigest(mbImportDockerfile);
    const flippedLast = base.digest.endsWith('0') ? '1' : '0';
    const mutantDigest = base.digest.slice(0, -1) + flippedLast;
    const mutantTag = `${base.tag}-mutant`;
    const ciImageLine = `image: postgres:${base.tag}@${base.digest}`;
    const dockerFromLine = `FROM postgres:${base.tag}@${base.digest} AS base`;
    expect(ciWorkflow, 'CI fixture line for the mutant is missing').toContain(ciImageLine);
    expect(mbImportDockerfile, 'Dockerfile fixture line for the mutant is missing').toContain(
      dockerFromLine,
    );
    const ciDigestMutant = ciWorkflow.replace(
      ciImageLine,
      `image: postgres:${base.tag}@${mutantDigest}`,
    );
    const dockerDigestMutant = mbImportDockerfile.replace(
      dockerFromLine,
      `FROM postgres:${base.tag}@${mutantDigest} AS base`,
    );
    const ciTagMutant = ciWorkflow.replace(
      ciImageLine,
      `image: postgres:${mutantTag}@${base.digest}`,
    );
    const dockerTagMutant = mbImportDockerfile.replace(
      dockerFromLine,
      `FROM postgres:${mutantTag}@${base.digest} AS base`,
    );
    for (const [name, ci, docker] of [
      ['CI digest', ciDigestMutant, mbImportDockerfile],
      ['Dockerfile digest', ciWorkflow, dockerDigestMutant],
      ['CI tag', ciTagMutant, mbImportDockerfile],
      ['Dockerfile tag', ciWorkflow, dockerTagMutant],
    ] as const) {
      expect(() => assertMbImportPostgresParity(ci, docker), `${name} mutant must fail the pin`).toThrow();
    }
  });
});

const [gitleaksInstall = ''] = readFileSync(new URL('../scripts/gitleaks_history.sh', workflowDir), 'utf8')
  .split('# Scan the full history', 1);

function stepSection(workflow: string, stepName: string): string {
  const marker = `- name: ${stepName}\n`;
  const start = workflow.indexOf(marker);
  expect(start, `step ${stepName} not found`).toBeGreaterThan(-1);
  const bodyStart = start + marker.length;
  const next = /\n      - /.exec(workflow.slice(bodyStart));
  return workflow.slice(bodyStart, next ? bodyStart + next.index : undefined);
}

function assertCargoDenyDownloadBounded(section: string): void {
  expect(section).toContain('curl -fsSL --connect-timeout 10 --max-time 30 --retry 3 \\');
  expect(section).toContain('| (cd /tmp && sha256sum -c -)');
}

function assertGitleaksDownloadBounded(section: string): void {
  expect(section).toContain(
    'curl -sSfL --connect-timeout 10 --max-time 30 --retry 3 -o "$archive" \\',
  );
  expect(section).toContain('| sha256sum --check -');
}

test.describe('bounded CI downloads (static pin)', () => {
  test('cargo-deny download fails HTTP errors and stays within 10/30/3', () => {
    assertCargoDenyDownloadBounded(
      stepSection(ciWorkflow, 'Install pinned cargo-deny 0.20.2'),
    );
  });

  test('gitleaks download stays within 10/30/3', () => {
    assertGitleaksDownloadBounded(gitleaksInstall);
  });

  test('cargo-deny flag-removal and value mutants fail the pin', () => {
    const section = stepSection(ciWorkflow, 'Install pinned cargo-deny 0.20.2');
    const mutants = [
      section.replace(
        'curl -fsSL --connect-timeout 10 --max-time 30 --retry 3 \\\n            -o "/tmp/${asset}" "${base}/${asset}"',
        'curl -sSL --retry 3 -o "/tmp/${asset}" "${base}/${asset}"',
      ),
      section.replace('curl -fsSL ', 'curl -sSL '),
      section.replace(' --connect-timeout 10', ''),
      section.replace(' --max-time 30', ''),
      section.replace(' --retry 3', ''),
      section.replace('--connect-timeout 10', '--connect-timeout 5'),
      section.replace('--max-time 30', '--max-time 60'),
      section.replace('--retry 3', '--retry 5'),
      section.replace('| (cd /tmp && sha256sum -c -)', '| cat'),
    ];
    for (const mutant of mutants) {
      expect(mutant, 'mutant must differ from the pinned section').not.toBe(section);
      expect(() => assertCargoDenyDownloadBounded(mutant), 'mutant must violate the pin').toThrow();
    }
  });

  test('gitleaks flag-removal and value mutants fail the pin', () => {
    const section = gitleaksInstall;
    const mutants = [
      section.replace(
        'curl -sSfL --connect-timeout 10 --max-time 30 --retry 3 -o "$archive" \\',
        'curl -sSfL -o "$archive" \\',
      ),
      section.replace(' --connect-timeout 10', ''),
      section.replace(' --max-time 30', ''),
      section.replace(' --retry 3', ''),
      section.replace('--connect-timeout 10', '--connect-timeout 5'),
      section.replace('--max-time 30', '--max-time 60'),
      section.replace('--retry 3', '--retry 5'),
      section.replace('| sha256sum --check -', '| cat'),
    ];
    for (const mutant of mutants) {
      expect(mutant, 'mutant must differ from the pinned section').not.toBe(section);
      expect(() => assertGitleaksDownloadBounded(mutant), 'mutant must violate the pin').toThrow();
    }
  });
});

const burstScriptPath = fileURLToPath(
  new URL('../../workers/ingest/scripts/search_rate_limit_burst.sh', import.meta.url),
);
const burstScript = readFileSync(burstScriptPath, 'utf8');

function assertBurstProbeStatic(source: string): void {
  expect(source).toContain('set -euo pipefail');
  expect(source).toContain(
    "curl -s --connect-timeout 10 -m 30 -o /dev/null -D - -w '%{http_code}\\n' \\",
  );
  expect(source).toContain('for i in $(seq 1 11);');
  expect(source).toContain('-H "authorization: Bearer $INGEST_GRANT"');
  expect(source).not.toContain('--retry');
}

interface BurstRun {
  status: number | null;
  output: string;
  attempts: number;
  invocations: string[];
}

function runBurstProbe(scriptPath: string, stubEnv: Record<string, string>): BurstRun {
  const probe = mkdtempSync(
    join(process.env.PAPERCLIP_RUN_SCRATCH_DIR || tmpdir(), 'burst-pin-'),
  );
  try {
    // STUB_FAIL_AT makes attempt N a
    // transport failure (exit 7, like a refused connection).
    writeFileSync(
      join(probe, 'curl'),
      `#!/bin/bash
n=$(cat "$STUB_COUNT" 2>/dev/null || echo 0)
n=$((n + 1))
echo "$n" > "$STUB_COUNT"
printf '%s\\n' "$*" >> "$STUB_RECORD"
if [ "$STUB_FAIL_AT" = "$n" ]; then exit 7; fi
if [ "$n" -ge 11 ]; then code="$STUB_FINAL_CODE"; else code=202; fi
if [ "$code" = "429" ]; then printf 'retry-after: 2\\n'; fi
printf '%s\\n' "$code"
`,
    );
    chmodSync(join(probe, 'curl'), 0o755);
    const result = spawnSync('/bin/bash', [scriptPath], {
      encoding: 'utf8',
      timeout: 10_000,
      cwd: probe,
      env: {
        PATH: `${probe}:${process.env.PATH}`,
        INGEST_URL: 'http://stub.invalid',
        INGEST_GRANT: 'v1.stub.stub',
        STUB_RECORD: join(probe, 'curl-args.log'),
        STUB_COUNT: join(probe, 'curl-count'),
        STUB_FINAL_CODE: '429',
        STUB_FAIL_AT: '0',
        ...stubEnv,
      },
    });
    expect(result.error).toBeUndefined();
    expect(result.signal).toBeNull();
    const output = result.stdout + result.stderr;
    let invocations: string[] = [];
    try {
      invocations = readFileSync(join(probe, 'curl-args.log'), 'utf8')
        .split('\n')
        .filter((line) => line.length > 0);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error;
    }
    const attempts = output.match(/^attempt \d\d: /gm)?.length ?? 0;
    return { status: result.status, output, attempts, invocations };
  } finally {
    rmSync(probe, { recursive: true, force: true });
  }
}

function assertBurstExecutedContract(run: BurstRun, finalCode: string): void {
  expect(run.status).toBe(0);
  expect(run.attempts).toBe(11);
  expect(run.invocations).toHaveLength(11);
  for (const args of run.invocations) {
    expect(args).toContain('--connect-timeout 10');
    expect(args).toContain('-m 30');
    expect(args).not.toContain('--retry');
  }
  expect(run.output).toContain(finalCode);
}

test.describe('burst probe bounds (static + executed pin)', () => {
  test('probe runs strict with bounded single-attempt requests', () => {
    assertBurstProbeStatic(burstScript);
  });

  test('final 429 completes 11 requests and exits 0', () => {
    const run = runBurstProbe(burstScriptPath, { STUB_FINAL_CODE: '429' });
    assertBurstExecutedContract(run, '429');
    expect(run.output).toContain('retry-after');
  });

  test('final 503 stays observable and exits 0', () => {
    const run = runBurstProbe(burstScriptPath, { STUB_FINAL_CODE: '503' });
    assertBurstExecutedContract(run, '503');
  });

  test('transport failure aborts on the first attempt', () => {
    const run = runBurstProbe(burstScriptPath, { STUB_FAIL_AT: '1' });
    expect(run.status).not.toBe(0);
    expect(run.attempts).toBe(1);
    expect(run.invocations).toHaveLength(1);
  });

  test('flag-removal, value, and retry mutants fail the static pin', () => {
    const mutants = [
      burstScript.replace('set -euo pipefail', 'set -u'),
      burstScript.replace(' --connect-timeout 10', ''),
      burstScript.replace(' -m 30', ''),
      burstScript.replace(' -m 30', ' -m 30 --retry 3'),
      burstScript.replace('--connect-timeout 10', '--connect-timeout 5'),
      burstScript.replace('-m 30', '-m 60'),
      burstScript.replace('seq 1 11', 'seq 1 5'),
    ];
    for (const mutant of mutants) {
      expect(mutant, 'mutant must differ from the pinned script').not.toBe(burstScript);
      expect(() => assertBurstProbeStatic(mutant), 'mutant must violate the pin').toThrow();
    }
  });

  test('base probe fails open, proving the executed fixture distinguishes it', () => {
    const base = burstScript
      .replace('set -euo pipefail', 'set -u')
      .replace(' --connect-timeout 10 -m 30', '');
    expect(base).not.toBe(burstScript);
    expect(() => assertBurstProbeStatic(base), 'base text must violate the static pin').toThrow();
    const probe = mkdtempSync(
      join(process.env.PAPERCLIP_RUN_SCRATCH_DIR || tmpdir(), 'burst-base-'),
    );
    try {
      const mutantPath = join(probe, 'burst-base.sh');
      writeFileSync(mutantPath, base);
      const failOpen = runBurstProbe(mutantPath, { STUB_FAIL_AT: '1' });
      expect(failOpen.status).toBe(0);
      expect(failOpen.invocations).toHaveLength(11);
      expect(failOpen.invocations[0]).not.toContain('--connect-timeout');
      expect(
        () => assertBurstExecutedContract(failOpen, '429'),
        'base run must violate the executed contract',
      ).toThrow();
    } finally {
      rmSync(probe, { recursive: true, force: true });
    }
  });

  test('ingest README documents the local-only probe', () => {
    const readme = readFileSync(
      new URL('../../workers/ingest/README.md', import.meta.url),
      'utf8',
    );
    expect(readme).toContain('scripts/search_rate_limit_burst.sh');
    expect(readme).toContain('never point this script at');
    expect(readme).toContain('production');
  });
});

test.describe('staging-only QA seam flag (static pin)', () => {
  test('production deploy config never arms or stages the QA seams', () => {
    const prod = readFileSync(
      new URL('../../.github/workflows/deploy-production.yml', import.meta.url),
      'utf8',
    );
    expect(prod).not.toContain('QA_CODE_SEAM');
    expect(prod).not.toContain('QA_AUTH_TOKEN');
  });
});

