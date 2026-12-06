import { test, expect } from '@playwright/test';
import { readFileSync, readdirSync, mkdtempSync, rmSync, writeFileSync, mkdirSync, existsSync, symlinkSync, chmodSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import config from '../playwright.config.js';

const workflowDir = new URL('../../.github/workflows/', import.meta.url);
const stagingWorkflow = readFileSync(new URL('e2e-staging.yml', workflowDir), 'utf8');

// Execute the exact checked-in shell blocks, not a copy of their logic. Only
// dummy inputs enter the child; no ambient credentials or network requests.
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
    // Failing preflights intentionally never create a configured output.
    try { output += readFileSync(outputFile, 'utf8'); } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error;
    }
    return { status: result.status, output };
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
}

const preflights = [...stagingWorkflow.matchAll(
  /      - name: Check staging configuration\n([\s\S]*?)        run: \|\n((?:          [^\n]*\n)+)/g,
)];

const dummyPair = {
  CF_ACCESS_CLIENT_ID: 'dummy-client-id',
  CF_ACCESS_CLIENT_SECRET: 'dummy-client-secret',
};

test('ordinary staging shares one configuration preflight', () => {
  expect(preflights).toHaveLength(1);
  expect(preflights[0]![1]).toContain("POST_DEPLOY: ${{ inputs.post_deploy && 'true' || 'false' }}");
});

for (const [index, postDeploy] of ['false', 'true'].entries()) {
  const preflight = preflights[0]!;
  const script = `export POST_DEPLOY=${postDeploy}\n${preflight[2]!.replace(/^ {10}/gm, '')}`;
  test.describe(index === 0 ? 'synthetic preflight' : 'journey preflight', () => {
    test('binds both Access secrets into the preflight environment', () => {
      expect(preflight[1]).toContain('CF_ACCESS_CLIENT_ID: ${{ secrets.CF_ACCESS_CLIENT_ID }}');
      expect(preflight[1]).toContain('CF_ACCESS_CLIENT_SECRET: ${{ secrets.CF_ACCESS_CLIENT_SECRET }}');
    });

    if (index === 0) {
      test('unconfigured staging skips offline', () => {
        const result = runShell(script);
        expect(result.status).toBe(0);
        expect(result.output).toContain('configured=false');
        expect(result.output).not.toContain('configured=true');
      });
    } else {
      // The journey runs only on the post-deploy call, whose green result
      // staging-evidence accepts for promotion: a missing URL must fail, not
      // skip every step and pass.
      test('unconfigured staging fails closed instead of skipping', () => {
        const result = runShell(script, dummyPair);
        expect(result.status).not.toBe(0);
        expect(result.output).toContain('STAGING_BASE_URL');
        expect(result.output).not.toContain('configured=');
      });
    }

    for (const [name, pair] of [
      ['both missing', {}],
      ['ID only', { CF_ACCESS_CLIENT_ID: dummyPair.CF_ACCESS_CLIENT_ID }],
      ['secret only', { CF_ACCESS_CLIENT_SECRET: dummyPair.CF_ACCESS_CLIENT_SECRET }],
    ] as const) {
      test(`configured staging rejects ${name} with names-only output`, () => {
        const result = runShell(script, { STAGING_BASE_URL: 'https://staging.example', ...pair });
        expect(result.status).not.toBe(0);
        expect(result.output).toContain('CF_ACCESS_CLIENT_ID');
        expect(result.output).toContain('CF_ACCESS_CLIENT_SECRET');
        expect(result.output).not.toContain('configured=true');
        expect(result.output).not.toContain(dummyPair.CF_ACCESS_CLIENT_ID);
        expect(result.output).not.toContain(dummyPair.CF_ACCESS_CLIENT_SECRET);
      });
    }

    test('configured staging with complete dummy pair proceeds', () => {
      const result = runShell(script, { STAGING_BASE_URL: 'https://staging.example', ...dummyPair });
      expect(result.status).toBe(0);
      expect(result.output).toContain('configured=true');
      expect(result.output).not.toContain(dummyPair.CF_ACCESS_CLIENT_ID);
      expect(result.output).not.toContain(dummyPair.CF_ACCESS_CLIENT_SECRET);
    });
  });
}

const ciWorkflow = readFileSync(new URL('ci.yml', workflowDir), 'utf8');
const aggregate = ciWorkflow.split('  ci-ok:\n')[1]?.match(/      - run: \|\n((?:          [^\n]*\n)+)/)?.[1];

test.describe('ci-ok aggregate', () => {
  for (const result of ['success', 'failure', 'cancelled', 'skipped']) {
    test(`e2e-lint ${result} ${result === 'success' ? 'passes' : 'fails'} the aggregate`, () => {
      expect(aggregate).toBeDefined();
      const needs = JSON.stringify({
        'ci-commits': { result: 'success' },
        early: { result: 'success' },
        'public-pr-security': { result: 'success' },
        'e2e-lint': { result },
      }, null, 2);
      const script = aggregate!.replace(/^ {10}/gm, '');
      const actual = runShell(script, {
        NEEDS_JSON: needs,
        CI_EVENT_NAME: 'pull_request',
        CI_COVERAGE_COMPLETE: 'true',
        CI_SKIP: '[]',
      });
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
    // Usage patterns only (colons/parens): explanatory comments may name the
    // APIs to document why they are banned.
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

  // Raw API-context calls follow a staging 302 to another origin WITH the
  // Access pair + bearer (Playwright follows up to 20 redirects by default).
  // Live specs must go through apiGet/apiPost; helpers.spec.ts may use the
  // raw fixture inside its own no-follow proof (it asserts the wrapper, not
  // staging). The pin bans every method (get/post/put/patch/delete/head/fetch
  // on request/page.request/context.request) without a headers condition: the
  // old /request\.(get|post)\([^)]*headers/ stopped at the first ')' so a URL
  // containing a nested call (every API.stream() stream URL) never matched,
  // and request.fetch bypassed it entirely.
  const RAW_API_CALL = /\b(?:request|page\.request|context\.request)\.(?:get|post|put|patch|delete|head|fetch)\s*\(/;
  test('live specs use the no-follow API wrapper, not raw credentialed calls', () => {
    // Raw request.get/post with headers would follow a staging 302 to another
    // origin WITH the Access pair + bearer. Live specs must go through
    // apiGet/apiPost; helpers.spec.ts may use the raw fixture inside its own
    // no-follow proof (it asserts the wrapper, not staging).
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
      // The provider 430 control speaks raw NNTP over TLS (no HTTP at all),
      // so it can never carry credentials on a raw request call — pin that.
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
      'demo-audio-contract.spec.ts',
      'demo-media-sessionless.spec.ts',
      'api-worker-anonymous.spec.ts',
      'served-routes.spec.ts',
    ]) {
      const source = readFileSync(new URL(`../tests/${name}`, import.meta.url), 'utf8');
      expect(source, `${name} must use the no-follow wrapper`).toContain('apiGet(');
    }
    // The build-identity opening + closing legs reach the no-follow wrapper
    // through the shared live helper (pinned in the deployed-build identity
    // section below), never raw: the ban above still applies to both files.
    for (const name of ['build-identity.spec.ts', 'zz-build-identity-final.spec.ts']) {
      const source = readFileSync(new URL(`../tests/${name}`, import.meta.url), 'utf8');
      expect(source, `${name} must route through the shared live helper`).toContain(
        'assertServingBuildMatchesPromotion(',
      );
    }
  });

  test('anonymous denial probe stays credential-free and no-follow', () => {
    // The anonymous app-shell check must go through anonymousGet (no headers
    // parameter, maxRedirects: 0) and the inverse wall assertion. Pin both
    // so it cannot silently regress to a credentialed apiGet (which would
    // prove the with-token side again) or to a raw call.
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
    // Regression proof for the pin above: the reviewer's bypass mutants must
    // match (fail the pin), while the approved wrapper call must not.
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
  // Isolate the dedicated case and the shared form helper by slicing from
  // their markers to the next top-level test/export (or EOF), so a mint call
  // added to either segment (the bypass this coverage exists to prevent)
  // fails here even though other tests in the file legitimately mint.
  test('dedicated UI-signup case submits the form with no account-seam mint', () => {
    const spec = readFileSync(new URL('../tests/signup.spec.ts', import.meta.url), 'utf8');
    const marker = "test('public UI signup succeeds even when the test-account seam is configured'";
    const start = spec.indexOf(marker);
    expect(start, 'dedicated public UI signup case is missing').toBeGreaterThan(-1);
    const rest = spec.slice(start + marker.length);
    const nextTest = rest.search(/\ntest(?:\(|\.describe)/);
    const dedicated = nextTest === -1 ? spec.slice(start) : spec.slice(start, start + marker.length + nextTest);
    // Null identity = Access pair only: the page starts unauthenticated, so
    // the form is the only account-creation path even with QA_AUTH_TOKEN set.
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
    // The real page is two-step: the helper asserts the emailed-code step
    // (magic_code form), never billing arrival — asserting billing
    // without the code-retrieval seam reds every configured run.
    expect(helper).toContain('magic_code');
    expect(helper).not.toContain('TESTIDS.byopHost');
    expect(helper).not.toContain("'/onboarding/byop'");
    expect(helper).not.toContain('tryMintTestAccount');
    expect(helper).not.toContain('API.testAccounts');
    expect(helper).not.toContain('qaAuthHeader');
  });

  // Billing-arrival leg: the new spec proves the real form reaches
  // `/account/billing` via the virtual authenticator + the staging-only code seam.
  // These pins keep it honest offline: still no mint, still skip-green
  // pre-deploy, still names-only diagnostics — while the arrival assertion
  // lives in the NEW helper (the shared helper above must keep asserting the
  // `magic_code` step only, never billing).
  test('billing-arrival case reaches billing with no account-seam mint', () => {
    const spec = readFileSync(new URL('../tests/signup-arrival.spec.ts', import.meta.url), 'utf8');
    const marker = "test('public UI signup with virtual authenticator reaches billing'";
    const start = spec.indexOf(marker);
    expect(start, 'billing-arrival case is missing').toBeGreaterThan(-1);
    const rest = spec.slice(start + marker.length);
    const nextTest = rest.search(/\ntest(?:\(|\.describe)/);
    const dedicated = nextTest === -1 ? spec.slice(start) : spec.slice(start, start + marker.length + nextTest);
    // Null identity = Access pair only: the page starts unauthenticated, so
    // the form is the only account-creation path even with QA_AUTH_TOKEN set.
    expect(dedicated).toContain('applyAccountToPage(page, null, baseURL)');
    expect(dedicated).toContain('submitPublicUiSignupToBilling(page, request, baseURL, testInfo.retry)');
    // Arrival asserted at the spec level too (landed URL + billing heading).
    expect(dedicated).toContain("'/account/billing'");
    expect(dedicated).toContain('page.url()');
    expect(dedicated).toContain("toContainText('Billing'");
    expect(dedicated).toContain("page.getByText('to see your billing.', { exact: false })).toHaveCount(0)");
    expect(dedicated).toContain("page.getByRole('link', { name: 'See plans', exact: true })).toBeVisible()");
    // Never the mint seam: arrival must come from the public form.
    expect(dedicated).not.toContain('tryMintTestAccount');
    expect(dedicated).not.toContain('API.testAccounts');
    // Skip-green pre-deploy (file-level + in-test guards); QA_AUTH_TOKEN
    // guard skips locally and fails closed on CI.
    expect(spec).toContain('STAGING_BASE_URL');
    expect(dedicated).toContain('QA_AUTH_TOKEN');
    // Provenance label without account data.
    expect(dedicated).toContain('annotateSignupPath');
  });

  test('billing-arrival helper completes the form via the code seam and virtual authenticator', () => {
    const accounts = readFileSync(new URL('../helpers/accounts.ts', import.meta.url), 'utf8');
    const helperStart = accounts.indexOf('export async function submitPublicUiSignupToBilling');
    expect(helperStart, 'billing-arrival helper is missing').toBeGreaterThan(-1);
    const helperRest = accounts.slice(helperStart + 'export async function submitPublicUiSignupToBilling'.length);
    const nextExport = helperRest.search(/\nexport /);
    const helper = nextExport === -1 ? accounts.slice(helperStart) : accounts.slice(helperStart, helperStart + 'export async function submitPublicUiSignupToBilling'.length + nextExport);
    // Real form, both steps: email submit then the emailed-code field.
    expect(helper).toContain('`${baseURL}/signup`');
    expect(helper).toContain('TESTIDS.signupEmail');
    expect(helper).toContain('TESTIDS.signupSubmit');
    expect(helper).toContain('magic_code');
    // Code comes from the staging-only seam (never minted, never fabricated).
    // The seam path itself (`API.testCodes`) is pinned on the seam reader
    // below plus the contract — this helper reaches it via the reader.
    expect(helper).toContain('retrieveStagedSignupCode');
    // Passkey finish runs against a virtual authenticator, not hardware
    // (the CDP call lives in `enableVirtualAuthenticator`, pinned below).
    expect(helper).toContain('enableVirtualAuthenticator');
    // Billing arrival asserted here (unlike the shared helper above).
    expect(helper).toContain("'/account/billing'");
    expect(helper).toContain('page.url()');
    expect(helper).toContain("toContainText('Billing'");
    expect(helper).toContain("page.getByText('to see your billing.', { exact: false })).toHaveCount(0)");
    expect(helper).toContain("page.getByRole('link', { name: 'See plans', exact: true })");
    expect(helper).toContain('authenticated billing action not visible after public UI signup');
    // Never the mint seam in the arrival path.
    expect(helper).not.toContain('tryMintTestAccount');
    expect(helper).not.toContain('API.testAccounts');
    // Names-only diagnostics: neither the mailbox nor the code value may be
    // interpolated into an error.
    expect(helper).toContain('no values logged');
    expect(helper).not.toContain('${email}');
    expect(helper).not.toContain('${code}');

    // The seam reader itself: token-gated, fail-closed, names-only.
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

    // The virtual authenticator: CDP WebAuthn domain, resident-key plus
    // user-verification capable and pre-verified, matching the signup page's
    // `required` ceremony. Failures stay names-only.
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

    // The contract carries the seam path so a rename fails by name.
    const contract = readFileSync(new URL('../helpers/contract.ts', import.meta.url), 'utf8');
    expect(contract).toContain("testCodes: '/api/test-codes'");
    expect(contract).toContain("testAccounts: '/api/test-accounts'");
  });
});

test.describe('returning-user login coverage (static pin)', () => {
  // The login spec proves a minted (existing) account signs in through the
  // real `/login` form, redeeming the staged code on the `/auth/magic`
  // confirm page. These pins keep it honest offline: still seam-backed
  // where a seam is needed, still skip-green pre-deploy, still names-only
  // diagnostics — while the generic sent/error states stay asserted at
  // runtime in the spec, not as source text here.
  test('login live case mints the returning account and redeems via the code seam', () => {
    const spec = readFileSync(new URL('../tests/login-magic-link.spec.ts', import.meta.url), 'utf8');
    const marker = "test('returning user signs in with an emailed magic link and lands on the library'";
    const start = spec.indexOf(marker);
    expect(start, 'returning-user login case is missing').toBeGreaterThan(-1);
    const rest = spec.slice(start + marker.length);
    const nextTest = rest.search(/\ntest(?:\(|\.describe)/);
    const live = nextTest === -1 ? spec.slice(start) : spec.slice(start, start + marker.length + nextTest);
    // The returning account comes from the mint seam; the code from the
    // retrieval seam through the shared reader (never fabricated, never a
    // raw endpoint call).
    expect(live).toContain('tryMintTestAccount(request, baseURL)');
    expect(live).toContain('retrieveStagedSignupCode(request, baseURL');
    // Null identity = Access pair only: the page starts unauthenticated, so
    // the form is the only sign-in path even with QA_AUTH_TOKEN set.
    expect(live).toContain('applyAccountToPage(page, null, baseURL)');
    // Real form plus the explicit-confirm landing: email submit, generic
    // sent state, confirm redeem, library arrival as the session proof (a
    // failed finish stays on `/auth/magic`).
    expect(live).toContain('`${baseURL}/login`');
    expect(live).toContain('input[name="email"]');
    expect(live).toContain('check your inbox');
    expect(live).toContain('`${baseURL}/auth/magic?token=');
    expect(live).toContain('sign in with this link');
    expect(live).toContain("'/library'");
    // Skip-green pre-deploy (file-level + in-test guards); the seam-token
    // guard skips locally and fails closed on CI.
    expect(spec).toContain('STAGING_BASE_URL');
    expect(live).toContain('requireSeamToken(');
    expect(spec).toContain('QA_AUTH_TOKEN');
    // Never raw endpoint or header access in the spec: both seams stay
    // behind their helpers (which carry the fail-closed + names-only
    // contract pinned above).
    expect(live).not.toContain('API.testAccounts');
    expect(live).not.toContain('API.testCodes');
    expect(live).not.toContain('qaAuthHeader');
    // Names-only diagnostics: neither the mailbox nor the code value may be
    // interpolated into an error or assertion message.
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
    // Never-registered mailbox, same sent copy: a distinct answer here
    // would be an enumeration oracle. No seam is needed — the API answers
    // the same shape for unknown addresses.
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
    // Forced backend failure is a local route stub, never a staging outage
    // and never a seam call — the error state renders with no token.
    expect(err).toContain("page.route('**/v1/auth/magic/start'");
    expect(err).toContain('something went wrong');
    expect(err).not.toContain('tryMintTestAccount');
    expect(err).not.toContain('retrieveStagedSignupCode');
    expect(err).not.toContain('QA_AUTH_TOKEN');
  });
});

// Execute the exact checked-in sanitize blocks: Playwright 1.55 writes
// test-results/**/error-context.md (ARIA snapshots rendering filled input
// values) and the junit reporter embeds failure
// messages (e.g. toHaveValue Received strings) carrying the same filled
// secrets. CI uses the junit reporter only and uploads test-results/ alone;
// the sanitize step deletes error-context.md plus the whole
// playwright-report/ dir, then scrubs secret values from test-results/.
const sanitizeSections = [...stagingWorkflow.matchAll(
  /      - name: Sanitize failure artifacts([\s\S]*?)run: \|\n((?:          [^\n]*\n)+)/g,
)];
const sanitizeBlocks = sanitizeSections.map((m) => m[2]!);

function listFilesRecursive(dir: string): string[] {
  const out: string[] = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) out.push(...listFilesRecursive(full));
    else out.push(full);
  }
  return out;
}

// Scan a file for a marker in plain text AND inside base64 blobs (the html
// report embeds its payload as a base64 zip): decode every long base64 run
// and check the decoded bytes too.
function fileContainsMarker(file: string, marker: string): boolean {
  const raw = readFileSync(file, 'utf8');
  if (raw.includes(marker)) return true;
  for (const match of raw.matchAll(/[A-Za-z0-9+/]{200,}={0,2}/g)) {
    try {
      const decoded = Buffer.from(match[0], 'base64').toString('utf8');
      if (decoded.includes(marker)) return true;
    } catch {
      // Not decodable — ignore this run.
    }
  }
  return false;
}

test.describe('failure-artifact sanitization', () => {
  test('shared staging job sanitizes before uploading', () => {
    expect(sanitizeSections).toHaveLength(1);
    for (const section of sanitizeSections) {
      // The scrub needs the secret VALUES, so each sanitize step must bind
      // them (names only in source; values come from GitHub secrets).
      for (const name of [
        'CF_ACCESS_CLIENT_ID',
        'CF_ACCESS_CLIENT_SECRET',
        'QA_AUTH_TOKEN',
        'SYNTHETIC_NNTP_HOST',
        'SYNTHETIC_NNTP_USER',
        'SYNTHETIC_NNTP_PASS',
      ]) {
        expect(section[1], `sanitize step env binds ${name}`).toContain(name);
      }
    }
    for (const block of sanitizeBlocks) {
      const script = block.replace(/^ {10}/gm, '');
      expect(script).toContain('error-context.md');
      // Whole-dir removal: the old `playwright-report/data`-only strip left
      // index.html (with its embedded base64 zip) behind.
      expect(script).toContain('rm -rf playwright-report');
      expect(script).not.toContain('playwright-report/data');
      // junit.xml embeds failure messages (toHaveValue Received strings) that
      // can carry filled secrets: the block must scrub test-results/.
      expect(script).toContain('***REDACTED***');
      expect(script).toContain('SYNTHETIC_NNTP_PASS');
    }
    // Each sanitize precedes its job's upload: nothing uploads raw first.
    for (const artifact of ['e2e-synthetic-report', 'e2e-journey-report']) {
      const uploadAt = stagingWorkflow.indexOf(artifact);
      const sanitizeAt = stagingWorkflow.lastIndexOf('Sanitize failure artifacts', uploadAt);
      expect(sanitizeAt, `${artifact} uploads before any sanitize`).toBeGreaterThan(-1);
    }
  });

  test('uploads are junit-only (no playwright-report)', () => {
    // The failure artifact uploads test-results/ only. The html report (index.html with
    // its embedded base64 zip of step fill values) must never be an upload
    // path — the sanitize step may still NAME playwright-report/ to delete it.
    const uploadPaths = [...stagingWorkflow.matchAll(/path: \|\n((?:            [^\n]*\n)+)/g)];
    expect(uploadPaths).toHaveLength(1);
    for (const upload of uploadPaths) {
      expect(upload[1]).toContain('e2e/test-results/');
      expect(upload[1]).not.toContain('playwright-report');
    }
  });

  test('CI reporter is junit-only (html embeds fill values)', () => {
    const configSource = readFileSync(new URL('../playwright.config.ts', import.meta.url), 'utf8');
    expect(configSource).toContain('junit');
    expect(configSource).toContain('test-results/junit.xml');
    expect(configSource).not.toContain("'html'");
    expect(configSource).not.toContain('"html"');
  });

  // Real-browser proof: run a genuinely failing Playwright test that fills a
  // marker password under the CI reporter config (junit, no html,
  // trace/screenshot off). The junit reporter embeds the failure message
  // (toHaveValue Received string), so junit.xml DOES carry the marker before
  // sanitize. Apply the exact checked-in sanitize block with the marker bound
  // as SYNTHETIC_NNTP_PASS (as CI binds the real secret) and assert the
  // marker is absent from every file left under the upload path, including
  // base64-decoded payloads.
  test('real failing fill leaves no marker after the checked-in sanitize', async () => {
    test.setTimeout(120_000);
    const script = sanitizeBlocks[0]!.replace(/^ {10}/gm, '');
    const marker = 'MARKER-NNTP-PASS-9f8e7d6c5b4a';
    // Probe lives under e2e/ so `import '@playwright/test'` in the generated
    // spec resolves via e2e/node_modules (a system-temp dir has no ancestors
    // with the package). Removed in `finally`.
    const e2eDir = fileURLToPath(new URL('..', import.meta.url));
    const probe = mkdtempSync(join(e2eDir, '.real-sanitize-'));
    try {
      writeFileSync(
        join(probe, 'marker.spec.ts'),
        `import { test, expect } from '@playwright/test';\n` +
          `test('fills marker password then fails', async ({ page }) => {\n` +
          `  await page.setContent('<input data-testid="byop-pass" type="password" />');\n` +
          `  await page.getByTestId('byop-pass').fill('${marker}');\n` +
          // Fail on a page assertion so the failure snapshots the filled page.
          `  await expect(page.getByTestId('byop-pass')).toHaveValue('definitely-not-the-marker');\n` +
          `});\n`,
      );
      writeFileSync(
        join(probe, 'playwright.config.ts'),
        `import { defineConfig } from '@playwright/test';\n` +
          `export default defineConfig({\n` +
          `  testDir: '.',\n` +
          `  testMatch: 'marker.spec.ts',\n` +
          `  timeout: 30_000,\n` +
          `  retries: 0,\n` +
          `  reporter: [['list'], ['junit', { outputFile: 'test-results/junit.xml' }]],\n` +
          `  use: { trace: 'off', screenshot: 'off' },\n` +
          `  outputDir: 'test-results',\n` +
          `});\n`,
      );
      const cli = join(e2eDir, 'node_modules', '@playwright', 'test', 'cli.js');
      const run = spawnSync(process.execPath, [cli, 'test', `--config=${join(probe, 'playwright.config.ts')}`], {
        encoding: 'utf8',
        timeout: 90_000,
        cwd: probe,
        env: { ...process.env, CI: '1' },
      });
      const probeOutput = `${run.stdout}\n${run.stderr}`;
      // Minimal containers (no system browser libs) cannot launch Chromium;
      // CI installs --with-deps so the probe runs for real there. Skip here
      // rather than failing the suite on environment, never on assertion.
      if (/cannot open shared object|browser has been closed|browserType\.launch|executable doesn't exist/i.test(probeOutput)) {
        test.skip(true, 'Chromium system libraries unavailable in this container — probe runs in CI with --with-deps.');
        return;
      }
      // The probe must actually fail (otherwise it proved nothing).
      expect(run.status, `probe run output:\n${probeOutput}`).not.toBe(0);
      // The failing run must have produced the leak-prone snapshot with the
      // marker (otherwise the sanitize assertion is vacuous).
      const errorContexts = listFilesRecursive(probe).filter((f) => f.endsWith('error-context.md'));
      expect(errorContexts.length).toBeGreaterThan(0);
      expect(errorContexts.some((f) => readFileSync(f, 'utf8').includes(marker))).toBe(true);
      // junit.xml embeds the failure message (Received string), so it DOES
      // carry the marker before sanitize — this is the leak the scrub fixes.
      const junitBefore = listFilesRecursive(probe).filter((f) => f.endsWith('.xml'));
      expect(junitBefore.length).toBeGreaterThan(0);
      expect(junitBefore.some((f) => readFileSync(f, 'utf8').includes(marker))).toBe(true);

      // CI binds the real secret to the sanitize step; the probe binds the
      // marker the same way so the exact checked-in scrub removes it.
      const sanitized = runShell(script, { SYNTHETIC_NNTP_PASS: marker }, probe);
      expect(sanitized.status).toBe(0);
      expect(listFilesRecursive(probe).filter((f) => f.endsWith('error-context.md'))).toHaveLength(0);
      expect(existsSync(join(probe, 'playwright-report'))).toBe(false);
      // Marker absent from every remaining file under the upload path,
      // including inside base64 payloads.
      for (const file of listFilesRecursive(join(probe, 'test-results'))) {
        expect(fileContainsMarker(file, marker), file).toBe(false);
      }
      // Non-credential evidence survives sanitization.
      expect(existsSync(join(probe, 'test-results', 'junit.xml'))).toBe(true);
    } finally {
      rmSync(probe, { recursive: true, force: true });
    }
  });
});

// Fail-closed publication gate (acceptance contract for the Builder):
// Today both upload steps run on `failure() && configured` alone and the
// sanitize blocks swallow cleanup failures (`|| true`, stderr discarded)
// and per-file read errors (`except OSError: continue`), so a sanitizer
// that failed, was skipped, or silently left a file unscrubbed still
// publishes. The contract pinned below:
//   1. Each sanitize step carries an `id:` and its job's upload step adds
//      `steps.<sanitize-id>.outcome == 'success'` to its existing
//      `failure() && steps.staging.outputs.configured == 'true'`
//      condition. Skipped / failed / cancelled sanitize => no upload.
//   2. The sanitize blocks exit nonzero (names-only reporting, never file
//      contents) on any read or write failure of a file under the upload
//      path, instead of leaving it eligible.
//   3. A sanitize run may only report success when no `error-context.md`
//      path remains under test-results/ and playwright-report/ is gone:
//      a cleanup that could not remove them must fail, not pass silently.
//   4. A legitimately absent test-results/ is handled explicitly: success
//      (nothing is eligible) with an output notice stating it was absent,
//      not a generic "sanitized" claim and not a crash/traceback.
//   5. Uploads stay junit-only test-results/ with 7-day retention.
// The tests execute the exact checked-in sanitize blocks (extracted
// above) against synthetic fixtures. Failure injection is deterministic
// and root-proof (no chmod): /proc/self/mem reads raise EIO and
// /proc/version writes raise EACCES even for root, and a non-empty
// directory named error-context.md cannot be removed by file deletion.
const uploadSections = [...stagingWorkflow.matchAll(
  /      - name: Upload failure artifacts\n        if: ([^\n]+)\n([\s\S]*?)retention-days: (\d+)/g,
)];

function evaluateUploadGate(
  condition: string,
  scenario: { jobFailed: boolean; configured: boolean; sanitizeOutcome: string },
): boolean {
  const expr = condition
    .replace(/failure\(\)/g, String(scenario.jobFailed))
    .replace(
      /steps\.staging\.outputs\.configured\s*==\s*'true'/g,
      String(scenario.configured),
    )
    .replace(
      /steps\.([A-Za-z0-9_-]+)\.outcome\s*==\s*'success'/g,
      String(scenario.sanitizeOutcome === 'success'),
    );
  // Anything the evaluator does not understand stays visible as a failure
  // here rather than being silently treated as either true or false.
  expect(expr, `unmodelled upload-gate syntax in: ${condition}`).toMatch(
    /^[\s()!&|truefals]+$/,
  );
  return Function(`"use strict"; return (${expr});`)() as boolean;
}

function makeProbe(): string {
  return mkdtempSync(
    join(process.env.PAPERCLIP_RUN_SCRATCH_DIR || tmpdir(), 'artifact-gate-'),
  );
}

const GATE_MARKER = 'SENTINEL-SECRET-VALUE-GATE';

test.describe('fail-closed artifact publication gate', () => {
  test('the failure upload requires a successful sanitizer outcome (evaluated)', () => {
    expect(uploadSections).toHaveLength(1);
    expect(sanitizeSections).toHaveLength(1);
    for (const [index, upload] of uploadSections.entries()) {
      const condition = upload[1]!;
      const sanitizeId = sanitizeSections[index]![1]!.match(/^\s+id:\s*(\S+)/m)?.[1];
      expect(
        sanitizeId,
        `sanitize step ${index} must carry an id so the upload can gate on its outcome`,
      ).toBeDefined();
      expect(condition).toContain('failure()');
      expect(condition).toContain(`steps.staging.outputs.configured == 'true'`);
      expect(condition).toContain(`steps.${sanitizeId!}.outcome == 'success'`);

      const base = { jobFailed: true, configured: true };
      expect(evaluateUploadGate(condition, { ...base, sanitizeOutcome: 'success' })).toBe(true);
      for (const outcome of ['failure', 'skipped', 'cancelled']) {
        expect(
          evaluateUploadGate(condition, { ...base, sanitizeOutcome: outcome }),
          `upload ${index} must not publish when sanitize outcome is ${outcome}`,
        ).toBe(false);
      }
      expect(evaluateUploadGate(condition, { jobFailed: false, configured: true, sanitizeOutcome: 'success' })).toBe(false);
      expect(evaluateUploadGate(condition, { jobFailed: true, configured: false, sanitizeOutcome: 'success' })).toBe(false);
    }
  });

  test('uploads keep junit-only path and 7-day retention', () => {
    expect(uploadSections).toHaveLength(1);
    for (const upload of uploadSections) {
      expect(upload[2]).toContain('e2e/test-results/');
      expect(upload[2]).not.toContain('playwright-report');
      expect(upload[2]).not.toContain('trace');
      expect(upload[2]).not.toContain('screenshot');
      expect(upload[3]).toBe('7');
    }
  });

  for (const block of sanitizeBlocks) {
    const script = block.replace(/^ {10}/gm, '');
    const job = 'staging';

    test(`${job} sanitizer: positive control publishes only scrubbed junit`, () => {
      const probe = makeProbe();
      try {
        mkdirSync(join(probe, 'test-results', 'case-1'), { recursive: true });
        mkdirSync(join(probe, 'playwright-report'), { recursive: true });
        writeFileSync(join(probe, 'test-results', 'junit.xml'), `<x>${GATE_MARKER}</x>`);
        writeFileSync(join(probe, 'test-results', 'case-1', 'error-context.md'), GATE_MARKER);
        writeFileSync(join(probe, 'playwright-report', 'index.html'), GATE_MARKER);
        const result = runShell(script, { SYNTHETIC_NNTP_PASS: GATE_MARKER }, probe);
        expect(result.status).toBe(0);
        expect(result.output).not.toContain(GATE_MARKER);
        expect(existsSync(join(probe, 'playwright-report'))).toBe(false);
        const remaining = listFilesRecursive(join(probe, 'test-results'));
        expect(remaining.some((f) => f.endsWith('error-context.md'))).toBe(false);
        for (const file of remaining) {
          expect(fileContainsMarker(file, GATE_MARKER), file).toBe(false);
        }
        expect(readFileSync(join(probe, 'test-results', 'junit.xml'), 'utf8')).toContain('***REDACTED***');
      } finally {
        rmSync(probe, { recursive: true, force: true });
      }
    });

    test(`${job} sanitizer: unreadable file fails closed without leaking contents`, () => {
      const probe = makeProbe();
      try {
        mkdirSync(join(probe, 'test-results'), { recursive: true });
        writeFileSync(join(probe, 'test-results', 'junit.xml'), `<x>${GATE_MARKER}</x>`);
        // Regular file whose reads deterministically raise EIO (root too).
        symlinkSync('/proc/self/mem', join(probe, 'test-results', 'unreadable.xml'));
        const result = runShell(script, { SYNTHETIC_NNTP_PASS: GATE_MARKER }, probe);
        expect(
          result.status,
          'a file the scrub could not read must fail the sanitizer, not stay upload-eligible',
        ).not.toBe(0);
        expect(result.output).not.toContain(GATE_MARKER);
      } finally {
        rmSync(probe, { recursive: true, force: true });
      }
    });

    test(`${job} sanitizer: unwritable file fails closed without leaking contents`, () => {
      const probe = makeProbe();
      try {
        mkdirSync(join(probe, 'test-results'), { recursive: true });
        // Readable regular file whose writes deterministically raise EACCES.
        symlinkSync('/proc/version', join(probe, 'test-results', 'junit.xml'));
        const result = runShell(script, { SYNTHETIC_NNTP_PASS: GATE_MARKER }, probe);
        expect(result.status).not.toBe(0);
        expect(result.output).not.toContain(GATE_MARKER);
      } finally {
        rmSync(probe, { recursive: true, force: true });
      }
    });

    test(`${job} sanitizer: undeletable error-context cannot report success`, () => {
      const probe = makeProbe();
      try {
        // A non-empty DIRECTORY named error-context.md: file deletion
        // (`find -delete`, unlink) fails deterministically even for root.
        // Success is acceptable only if the path is actually gone
        // afterwards (a recursive remove is a legitimate stronger cleanup).
        const ctxDir = join(probe, 'test-results', 'case-1', 'error-context.md');
        mkdirSync(ctxDir, { recursive: true });
        writeFileSync(join(ctxDir, 'inner.txt'), GATE_MARKER);
        writeFileSync(join(probe, 'test-results', 'junit.xml'), '<x>ok</x>');
        const result = runShell(script, { SYNTHETIC_NNTP_PASS: GATE_MARKER }, probe);
        if (result.status === 0) {
          expect(
            existsSync(ctxDir),
            'sanitizer reported success while error-context.md remains upload-eligible',
          ).toBe(false);
        }
        expect(result.output).not.toContain(GATE_MARKER);
      } finally {
        rmSync(probe, { recursive: true, force: true });
      }
    });

    test(`${job} sanitizer: absent test-results is explicit, not a generic success claim`, () => {
      const probe = makeProbe();
      try {
        const result = runShell(script, { SYNTHETIC_NNTP_PASS: GATE_MARKER }, probe);
        expect(result.status).toBe(0);
        expect(result.output).toMatch(
          /absent|missing|no test-results|nothing to (sanitize|upload)/i,
        );
        expect(result.output).not.toContain(GATE_MARKER);
        expect(existsSync(join(probe, 'test-results'))).toBe(false);
      } finally {
        rmSync(probe, { recursive: true, force: true });
      }
    });
  }
});

// Post-deploy sequencing contract: the full journey is promotion evidence,
// so it may run only after the same run's staging-web and staging-api jobs
// succeed. e2e-staging.yml must not race deploy.yml on push; instead
// deploy.yml calls it as a reusable workflow from a job that `needs` both,
// and the journey job additionally requires the caller-only
// `inputs.post_deploy`. Scheduled/manual runs stay synthetic monitoring.
const deployWorkflow = readFileSync(new URL('deploy.yml', workflowDir), 'utf8');
const mbStagingConfig = readFileSync(new URL('../../.github/scripts/staging_mb_config.py', import.meta.url), 'utf8');
const stagingWorkerDeployCommand = 'deploy --env staging --var BUILD_SHA:${{ github.sha }}';
const stagingS3SecretOption = "steps.private-s3.outcome == 'success' && format('--secrets-file {0}/private-staging-s3.json', runner.temp)";
const stagingStreamDeployCommand = stagingWorkerDeployCommand + ' ${{ ' + stagingS3SecretOption + " || '' }}";
const stagingApiDeployCommand = 'deploy --env staging --var BUILD_SHA:${{ needs.gate.outputs.staging_sha }} ${{ ' + stagingS3SecretOption
  + " || steps.trial-identity-secret.outcome == 'success' && format('--secrets-file {0}/trial-identity-runner.json', runner.temp)"
  + " || steps.music-source.outcome == 'success' && format('--secrets-file {0}/music-source.json', runner.temp) || '' }}";
const PRIVATE_TRIAL_CLEANUP_JOB = 'staging-private-trial-cleanup';

function jobSection(workflow: string, job: string): string {
  const marker = `\n  ${job}:\n`;
  const start = workflow.indexOf(marker);
  expect(start, `job ${job} not found`).toBeGreaterThan(-1);
  const bodyStart = start + marker.length;
  const next = /\n  [A-Za-z0-9_-]+:\n/.exec(workflow.slice(bodyStart));
  return workflow.slice(bodyStart, next ? bodyStart + next.index : undefined);
}

function jobIf(workflow: string, job: string): string | undefined {
  // Job-level keys sit at 4-space indent; step conditions are deeper.
  return jobSection(workflow, job).match(/^    if: (.+)$/m)?.[1];
}

function stagingStep(name: string): string {
  const step = stagingWorkflow.split(`\n      - name: ${name}\n`)[1];
  expect(step, `staging step ${name} not found`).toBeDefined();
  return step!.split(/\n      - /, 1)[0]!;
}

const cwvGateCommand = 'timeout --kill-after=5s 270s npm --prefix e2e run e2e:staging -- tests/cwv-staging.spec.ts --retries=0 --reporter=list --output="$RUNNER_TEMP/staging-cwv" || status=$?';
// A cold-load miss is a warning annotation, never a release blocker.
const expectCwvWarningOnly = (cwv: string) => {
  expect(cwv.split('\n').filter((line) => line.startsWith('        run:'))).toEqual(['        run: |']);
  expect(cwv).toContain(cwvGateCommand);
  expect(cwv).toContain('::warning title=CWV cold-load::');
  expect(cwv).toMatch(/^        continue-on-error: true$/m);
};

const stagingOnBlock = stagingWorkflow
  .split('\non:\n')[1]!
  .split('\npermissions:\n')[0]!;

test.describe('post-deploy sequencing (deploy → full journey)', () => {
  test('e2e-staging does not trigger on push (no deploy race)', () => {
    expect(stagingOnBlock).not.toMatch(/^  push:/m);
    expect(stagingOnBlock).toMatch(/^  workflow_call:/m);
    // Manual runs exist but define no inputs, so a dispatch cannot set
    // post_deploy and mint promotion evidence by hand.
    expect(stagingOnBlock).toContain('  workflow_dispatch:\n  schedule:');
    expect(stagingOnBlock).toContain('- cron: "17 */6 * * *"');
  });

  test('post_deploy is a required boolean workflow_call input', () => {
    const callBlock = stagingOnBlock
      .split('  workflow_call:\n')[1]!
      .split('\n  workflow_dispatch:')[0]!;
    expect(callBlock).toMatch(/ {6}post_deploy:\n(?:.*\n)*? {8}type: boolean\n {8}required: true/);
  });

  test('full journey runs only for the post-deploy call (evaluated)', () => {
    const condition = stagingStep('Run full journey').match(/^        if: (.+)$/m)?.[1];
    expect(condition, 'full journey needs a step-level gate').toBeDefined();
    expect(condition).not.toContain('always()');
    expect(condition).not.toContain('!cancelled()');
    expect(condition).toContain("steps.smoke.outcome == 'success'");

    const evaluate = (postDeploy: boolean | '', smokePassed = true): boolean => {
      const inner = condition!
        .replace(/^\$\{\{\s*/, '')
        .replace(/\s*\}\}$/, '');
      const expr = inner.replace(
        /inputs\.post_deploy/g,
        postDeploy === '' ? 'false' : String(postDeploy),
      ).replace(/success\(\)/g, 'true')
        .replace(/steps\.smoke\.outcome == 'success'/g, String(smokePassed));
      expect(expr, `unmodelled journey-gate syntax in: ${condition}`).toMatch(
        /^[\s()!&|truefals]+$/,
      );
      return Function(`"use strict"; return (${expr});`)() as boolean;
    };
    // workflow_call from deploy.yml passes post_deploy: true.
    expect(evaluate(true)).toBe(true);
    expect(evaluate(true, false)).toBe(false);
    // workflow_dispatch/schedule leave the input unset: monitoring only.
    expect(evaluate('')).toBe(false);
    expect(evaluate(false)).toBe(false);
  });

  test('post-deploy smoke and journey share one runner and block qualification on failure', () => {
    const jobs = stagingWorkflow.split('\njobs:\n')[1]!;
    expect([...jobs.matchAll(/^  ([\w-]+):/gm)].map((m) => m[1])).toEqual(['e2e', 'production-public-smoke']);
    expect(jobSection(stagingWorkflow, 'production-public-smoke')).toMatch(/^    if: github.event_name == 'schedule' && vars.PRODUCTION_PUBLIC_EDGE_OPEN == 'true'$/m);
    const job = jobSection(stagingWorkflow, 'e2e');
    expect(job).toContain("name: ${{ inputs.post_deploy && 'full journey (signup → library → meter → limits)' || 'synthetic smoke (health)' }}");
    expect(job).not.toMatch(/^    (if|needs):/m);
    // Only the cold-load CWV step is warning-only; no other step may continue on error.
    expect(job.match(/continue-on-error/g)).toHaveLength(1);
    expect(stagingStep('Enforce staging cold-load CWV')).toMatch(/^        continue-on-error: true$/m);

    expect(job.split('\n      - name: Run synthetic smoke\n')[0]!.match(/^        timeout-minutes: 10$/gm)).toHaveLength(4);
    expect(job).toMatch(/Run synthetic smoke[\s\S]*Run full journey[\s\S]*Enforce journey evidence gate[\s\S]*Enforce staging cold-load CWV[\s\S]*Record candidate admission receipt[\s\S]*Upload candidate admission receipt/);
    expect(stagingStep('Run synthetic smoke')).toContain("\n        if: success() && steps.staging.outputs.configured == 'true'\n");
    const cwv = stagingStep('Enforce staging cold-load CWV');
    expect(cwv).toContain("\n        if: ${{ success() && steps.journey-gate.outcome == 'success' }}\n");
    expectCwvWarningOnly(cwv);
    expect(stagingStep('Record candidate admission receipt')).toContain("\n        if: ${{ !cancelled() && github.event_name == 'push' && (steps.journey-gate.outcome == 'success' || steps.journey-gate.outcome == 'failure') }}\n");
    expect(stagingStep('Upload candidate admission receipt')).toContain("        if: ${{ success() && steps.journey-gate.outcome == 'success' && steps.receipt.outcome == 'success' }}\n");
  });

  test('post-deploy smoke only discards JUnit after a successful smoke', () => {
    const step = stagingStep('Run synthetic smoke');
    expect(step).toContain("POST_DEPLOY: ${{ inputs.post_deploy && 'true' || 'false' }}");
    const script = 'npm() { test "$*" = "run e2e:smoke"; return "$SMOKE_EXIT"; }\n'
      + step.split('        run: |\n')[1]!.replace(/^ {10}/gm, '');
    const probe = makeProbe();
    try {
      mkdirSync(join(probe, 'test-results'));
      const junit = join(probe, 'test-results', 'junit.xml');
      for (const [postDeploy, exitCode, keepJunit] of [
        ['true', 3, true],
        ['false', 0, true],
        ['true', 0, false],
      ] as const) {
        writeFileSync(junit, '<testsuite/>');
        const result = runShell(script, { POST_DEPLOY: postDeploy, SMOKE_EXIT: String(exitCode) }, probe);
        expect(result.status).toBe(exitCode);
        expect(existsSync(junit)).toBe(keepJunit);
      }
    } finally {
      rmSync(probe, { recursive: true, force: true });
    }
  });

  test('ordinary staging E2E installs only the default Chromium headless shell', () => {
    const staging = config.projects?.find((project) => project.name === 'staging');
    expect(staging).toBeDefined();
    const use = { ...config.use, ...staging?.use };
    expect(use.browserName ?? 'chromium').toBe('chromium');
    expect(use.channel).toBeUndefined();
    expect(use.headless).not.toBe(false);
    expect(use.launchOptions?.executablePath).toBeUndefined();

    expect(stagingWorkflow.match(/run: npm ci\n/g)).toHaveLength(1);
    expect(stagingWorkflow.match(/\n {10}npx playwright install --only-shell chromium\n/g)).toHaveLength(1);
    expect(stagingWorkflow).not.toContain('--with-deps');
    for (const workflow of [stagingWorkflow, deployWorkflow]) {
      expect(workflow).not.toContain('--with-deps');
      expect(workflow).not.toContain('playwright install-deps');
      expect(workflow).toMatch(/npx playwright install --only-shell chromium\n {10}node -e .*chromium\.launch\(\)/);
    }
  });

  test('Chromium setup fails if the prebuilt browser cannot launch (evaluated)', () => {
    const setup = (workflow: string, name: string) => {
      const step = workflow.split(`\n      - name: ${name}\n`)[1]?.split(/\n      - /, 1)[0];
      expect(step, `step ${name} not found`).toBeDefined();
      const body = step!.split('        run: |\n')[1]!.split('\n').filter((line) => line.startsWith('          '));
      return body.map((line) => line.slice(10)).join('\n');
    };
    const scripts = [setup(stagingWorkflow, 'Install Playwright Chromium headless shell'),
      setup(deployWorkflow, 'Install the private journey runner')];
    for (const script of scripts) {
      for (const status of [0, 1]) {
        const bin = mkdtempSync(join(process.env.PAPERCLIP_RUN_SCRATCH_DIR || tmpdir(), 'chromium-setup-'));
        try {
          writeFileSync(join(bin, 'npm'), '#!/bin/sh\nexit 0\n');
          writeFileSync(join(bin, 'npx'), `#!/bin/sh\necho "$*" >> '${bin}/npx.log'\n`);
          writeFileSync(join(bin, 'node'), `#!/bin/sh\nexit ${status}\n`);
          for (const tool of ['npm', 'npx', 'node']) chmodSync(join(bin, tool), 0o755);
          const result = runShell(script, { PATH: `${bin}:/usr/bin:/bin` });
          expect(result.status).toBe(status);
          expect(readFileSync(join(bin, 'npx.log'), 'utf8')).toBe('playwright install --only-shell chromium\n');
        } finally {
          rmSync(bin, { recursive: true, force: true });
        }
      }
    }
  });

  test('deploy qualifies a push or held release after staging deploys succeed', () => {
    // The ordinary journey follows a push and requires both deploys.
    expect(jobIf(deployWorkflow, 'staging-web')).toContain("github.event_name == 'push'");
    expect(jobIf(deployWorkflow, 'staging-web')).toContain("needs.gate.outputs.enabled == 'true'");

    const section = jobSection(deployWorkflow, 'post-deploy-e2e');
    // Both lanes: needing only staging-web let the journey run against the
    // previous api while the new one was still deploying.
    expect(section).toContain('needs: [gate, staging-web, staging-api]');
    expect(jobIf(deployWorkflow, 'staging-api')).toContain("github.event_name == 'push' && vars.RELEASE_STAGING_HOLD_SHA == ''");
    expect(section).toContain('uses: $/.github/workflows/e2e-staging.yml');
    expect(section).toMatch(/post_deploy: true/);

    const condition = jobIf(deployWorkflow, 'post-deploy-e2e');
    expect(condition, 'post-deploy-e2e must carry a job-level if').toBeDefined();
    // A skipped Stream is upstream through staging-web on ordinary pushes.
    // Override the implicit success() and require both direct deploy results.
    expect(condition).toContain('!cancelled()');

    const evaluate = (
      stagingWebResult: string,
      eventName: string,
      stagingApiResult = 'success',
      privateJourneyArmed = false,
      runCancelled = false,
      release = '', apiDeployed = false, apiSource = '',
    ): boolean => {
      const inner = condition!
        .replace(/^\$\{\{\s*/, '')
        .replace(/\s*\}\}$/, '');
      const expr = inner
        .replace(/cancelled\(\)/g, String(runCancelled))
        .replace(/github\.event_name\s*==\s*'push'/g, String(eventName === 'push'))
        .replace("needs.gate.outputs.release_sha != ''", String(release !== ''))
        .replace("needs.staging-api.outputs.deployed == 'true'", String(apiDeployed))
        .replace("needs.staging-api.outputs.source_sha == needs.gate.outputs.release_sha", String(apiSource === release))
        .replace(/needs\.staging-web\.result\s*==\s*'success'/g, String(stagingWebResult === 'success'))
        .replace(/needs\.staging-api\.result\s*==\s*'success'/g, String(stagingApiResult === 'success'))
        .replace(/vars\.PRIVATE_MUSIC_STAGING_JOURNEY\s*!=\s*'true'/g, String(!privateJourneyArmed));
      expect(expr, `unmodelled post-deploy syntax in: ${condition}`).toMatch(
        /^[\s()!&|truefals]+$/,
      );
      return Function(`"use strict"; return (${expr});`)() as boolean;
    };
    expect(evaluate('success', 'push')).toBe(true);
    expect(evaluate('success', 'push', 'success', false, true)).toBe(false);
    expect(evaluate('success', 'push', 'success', true)).toBe(false);
    for (const result of ['skipped', 'failure', 'cancelled']) {
      expect(
        evaluate(result, 'push'),
        `staging-web ${result} must not produce a full-journey run`,
      ).toBe(false);
      expect(
        evaluate('success', 'push', result),
        `staging-api ${result} must not produce a full-journey run`,
      ).toBe(false);
    }
    expect(evaluate('success', 'workflow_dispatch', 'success', false, false, 'release', true, 'release')).toBe(true);
    expect(evaluate('success', 'workflow_dispatch', 'success', false, false, 'release', false, 'release')).toBe(false);
    expect(evaluate('success', 'workflow_dispatch', 'success', false, false, 'release', true, 'other')).toBe(false);
    for (const event of ['pull_request', 'workflow_dispatch', 'schedule']) {
      expect(evaluate('success', event), `${event} must not run post-deploy E2E`).toBe(false);
    }
  });

  test('held release writers refuse partial reruns, a changed hold and missing API evidence', () => {
    const candidate = 'a'.repeat(40);
    const dispatch = 'b'.repeat(40);
    const other = 'c'.repeat(40);
    const releaseContext: Record<string, string | number | boolean> = {
      'github.event_name': 'workflow_dispatch',
      'github.repository': 'TogetherWeOwn/nntunev2',
      'github.ref': 'refs/heads/main',
      'github.ref_protected': true,
      'github.workflow_sha': dispatch,
      'github.sha': dispatch,
      'github.run_attempt': 1,
      'vars.RELEASE_STAGING_HOLD_SHA': candidate,
      'needs.gate.result': 'success',
      'needs.gate.outputs.enabled': 'true',
      'needs.gate.outputs.release_sha': candidate,
      'needs.gate.outputs.private_trial_prepare': '',
      'needs.gate.outputs.programmatic_ingest': '',
      'needs.gate.outputs.mb_staging': '',
      'needs.gate.outputs.private_trial_comparison': '',
      'needs.staging-web-build.result': 'success',
      'needs.staging-api.outputs.deployed': 'true',
      'needs.staging-api.outputs.source_sha': candidate,
      'inputs.private_trial_cleanup_scope_sha256': '',
      'inputs.private_trial_prepare_mode': 'off',
      'inputs.private_trial_prepare_ref': '',
    };
    const evaluate = (job: string, overrides: Record<string, string | number> = {}): boolean => {
      const context = { ...releaseContext, ...overrides };
      const condition = jobIf(deployWorkflow, job)!;
      // The separate identity-readback branch is off for a release-only dispatch.
      const expression = condition
        .replace(/^\$\{\{\s*|\s*\}\}$/g, '')
        .replace('cancelled()', 'false')
        .replace(`contains(fromJSON('["upload","all","app"]'), inputs.private_trial_identity_mode)`, 'false')
        .replace(/((?:github|vars|needs|inputs)\.[\w.-]+)(?:\s*(==|!=)\s*('[^']*'|\d+|(?:github|vars|needs|inputs)\.[\w.-]+))?/g,
          (_match, key: string, operator?: string, operand?: string) => {
            expect(context[key], `unmodelled ${job} context ${key}`).toBeDefined();
            if (operand === undefined) return String(context[key]);
            const right = operand.startsWith("'") ? operand.slice(1, -1) : context[operand] ?? Number(operand);
            return String(operator === '==' ? context[key] === right : context[key] !== right);
          });
      expect(expression, `unmodelled ${job} condition`).toMatch(/^[\s()!&|truefals]+$/);
      return Function(`"use strict"; return (${expression});`)() as boolean;
    };
    for (const job of ['staging-web-build', 'staging-web', 'staging-api']) {
      expect(evaluate(job)).toBe(true);
      expect(evaluate(job, { 'github.run_attempt': 2 })).toBe(false);
      for (const hold of ['', other]) {
        expect(evaluate(job, { 'vars.RELEASE_STAGING_HOLD_SHA': hold })).toBe(false);
      }
    }
    expect(evaluate('staging-web', { 'needs.staging-api.outputs.deployed': 'false' })).toBe(false);
    expect(evaluate('staging-web', { 'needs.staging-api.outputs.source_sha': other })).toBe(false);
  });

  test('staging writers and diagnostic dispatches queue once in their respective groups', () => {
    // Older pushes already admitted or queued use this workflow-level key.
    const olderWriterGroup = 'deploy-staging-main';
    const mainRef = 'refs/heads/main';
    const lanes = ['staging-web-build', 'staging-web', 'staging-api', 'staging-mb', 'staging-ingest', 'staging-stream', 'post-deploy-e2e', 'post-deploy-private-music'];
    const dispatchFormat = "format('{0}-gate-{1}', github.workflow, github.ref)";
    const identityModes = ['upload', 'all', 'app'];
    const identityWriter = `contains(fromJSON('${JSON.stringify(identityModes)}'), inputs.private_trial_identity_mode)`;
    const comparisonFormat = "format('private-staging-comparison-phase-{0}', github.run_id)";
    const lockPattern = /^concurrency:\n  group: \$\{\{ (.+) \}\}\n  cancel-in-progress: false\n  queue: max$/m;
    const assertDeployLock = (body: string) => {
      const header = body.split('\njobs:\n')[0]!;
      expect(header).toMatch(/^on:\n  push:\n    branches: \[main\]\n  workflow_dispatch:\n    inputs:\n      release_sha:\n        description: [^\n]+\n        type: string\n      private_trial_identity_mode:\n        description: [^\n]+\n        type: choice\n        options: \['off', upload, all, app\]\n        default: 'off'\n      private_trial_cleanup_scope_sha256:\n        description: [^\n]+\n        type: string\n        default: ''\n      private_trial_prepare_mode:\n        description: [^\n]+\n        type: choice\n        options: \['off', bootstrap, restore\]\n        default: 'off'\n      private_trial_prepare_ref:\n        description: [^\n]+\n        type: string\n        default: ''\n      programmatic_ingest_mode:\n        description: [^\n]+\n        type: choice\n        options: \['off', arm, disarm\]\n        default: 'off'\n      programmatic_ingest_ref:\n        description: [^\n]+\n        type: string\n        default: ''\n      mb_staging_mode:\n        description: [^\n]+\n        type: choice\n        options: \['off', arm, disarm\]\n        default: 'off'\n      mb_staging_ref:\n        description: [^\n]+\n        type: string\n        default: ''\n  workflow_call:\n/m);
      const lock = header.match(lockPattern);
      expect(lock, 'queued workflow-level lock').not.toBeNull();
      expect(lock![1], 'dispatch key must use the workflow and ref').toContain(dispatchFormat);
      const workflowName = header.match(/^name: ([\w-]+)$/m)?.[1];
      expect(workflowName).toBe('deploy');
      const groupFor = (event: string, hasScope: boolean, ref = mainRef, identity = 'off', prepare = false, programmatic = false, mb = false, comparison = false, release = false): string => {
        const expression = lock![1]!
          .replace('inputs.private_trial_comparison_phase', String(comparison))
          .replace(comparisonFormat, "'comparison'")
          .replace("github.event_name == 'push'", String(event === 'push'))
          .replace("inputs.release_sha != ''", String(release))
          .replace("inputs.private_trial_cleanup_scope_sha256 != ''", String(hasScope))
          .replace("inputs.private_trial_prepare_ref != ''", String(prepare))
          .replace("inputs.programmatic_ingest_ref != ''", String(programmatic))
          .replace("inputs.mb_staging_ref != ''", String(mb))
          .replace(identityWriter, String(identityModes.includes(identity)))
          .replace(dispatchFormat, "'diagnostic'");
        expect(expression, 'supported staging lock expression').toMatch(
          /^(?:true|false|'deploy-staging-main'|'diagnostic'|'comparison'|[\s()&|])+$/,
        );
        const selected = Function(`"use strict"; return (${expression});`)();
        return selected === 'diagnostic' ? `${workflowName}-gate-${ref}` : selected;
      };
      expect(groupFor('workflow_dispatch', false, mainRef, 'off', false, false, false, true)).toBe('comparison');
      expect(groupFor('workflow_dispatch', false, mainRef, 'off', false, false, false, false, true)).toBe(olderWriterGroup);
      expect(groupFor('push', false), 'next candidate waits for the older writer').toBe(olderWriterGroup);
      expect(groupFor('workflow_dispatch', true), 'scoped cleanup waits for writers').toBe(olderWriterGroup);
      expect(groupFor('workflow_dispatch', false, mainRef, 'off', true), 'preparation waits for writers').toBe(olderWriterGroup);
      expect(groupFor('workflow_dispatch', false, mainRef, 'off', false, true), 'Window 3 waits for writers').toBe(olderWriterGroup);
      expect(groupFor('workflow_dispatch', false, mainRef, 'off', false, false, true), 'MB waits for writers').toBe(olderWriterGroup);
      for (const mode of identityModes) {
        expect(groupFor('workflow_dispatch', false, mainRef, mode), mode).toBe(olderWriterGroup);
      }
      expect(groupFor('workflow_dispatch', false)).toBe('deploy-gate-refs/heads/main');
      expect(groupFor('workflow_dispatch', false, 'refs/heads/topic')).toBe('deploy-gate-refs/heads/topic');

      expect(jobIf(body, 'gate')).toBe("${{ github.event_name == 'push' || inputs.private_trial_cleanup_scope_sha256 == '' || inputs.private_trial_prepare_mode != 'off' || inputs.private_trial_prepare_ref != '' || inputs.programmatic_ingest_mode != 'off' || inputs.programmatic_ingest_ref != '' || inputs.mb_staging_mode != 'off' || inputs.mb_staging_ref != '' }}");
      for (const lane of lanes) {
        expect(jobIf(body, lane)).toContain("github.event_name == 'push'");
      }
      for (const name of ['gate', ...lanes, PRIVATE_TRIAL_CLEANUP_JOB]) {
        expect(jobSection(body, name), `${name} must not enter a nested queue`).not.toMatch(/^    concurrency:/m);
      }
      const cleanup = jobSection(body, PRIVATE_TRIAL_CLEANUP_JOB);
      expect(cleanup).toContain("github.event_name == 'workflow_dispatch' && github.repository == 'TogetherWeOwn/nntunev2' &&");
      expect(cleanup).toContain("github.ref == 'refs/heads/main' && github.ref_protected && github.workflow_sha == github.sha &&");
      expect(cleanup).toContain("github.run_attempt == 1 && vars.RELEASE_STAGING_HOLD_SHA == '' && inputs.release_sha == '' && inputs.private_trial_cleanup_scope_sha256 != ''");
      expect(cleanup).toContain("inputs.private_trial_prepare_mode == 'off' && inputs.private_trial_prepare_ref == ''");
      expect(cleanup).toContain("inputs.mb_staging_mode == 'off' && inputs.mb_staging_ref == ''");
    };
    assertDeployLock(deployWorkflow);
    const lock = deployWorkflow.match(lockPattern)![0];
    for (const mutant of [
      deployWorkflow.replace(lock, ''),
      deployWorkflow.replace(lock, lock.replace('\n  queue: max', '')),
      deployWorkflow.replace(lock, lock.replace('cancel-in-progress: false', 'cancel-in-progress: true')),
      deployWorkflow.replace(lock, lock.replace('github.ref)', 'github.run_id)')),
      deployWorkflow.replace(lock, lock.replace(dispatchFormat, "'diagnostic'")),
      deployWorkflow.replace(lock, lock.replace("github.event_name == 'push'", 'false')),
      deployWorkflow.replace(lock, lock.replace(" || inputs.release_sha != ''", '')),
      deployWorkflow.replace(lock, lock.replace(" || inputs.private_trial_cleanup_scope_sha256 != ''", '')),
      deployWorkflow.replace(lock, lock.replace(" || inputs.private_trial_prepare_ref != ''", '')),
      deployWorkflow.replace(lock, lock.replace(" || inputs.programmatic_ingest_ref != ''", '')),
      deployWorkflow.replace(lock, lock.replace(" || inputs.mb_staging_ref != ''", '')),
      deployWorkflow.replace(lock, lock.replace(` || ${identityWriter}`, '')),
      ...['gate', ...lanes, PRIVATE_TRIAL_CLEANUP_JOB].map(name =>
        deployWorkflow.replace(
          `\n  ${name}:\n`,
          `\n  ${name}:\n    concurrency:\n      group: deploy-staging-main\n`,
        ),
      ),
      deployWorkflow.replaceAll("default: 'off'", 'default: off'),
    ]) {
      expect(mutant, 'mutation must change the workflow').not.toBe(deployWorkflow);
      expect(() => assertDeployLock(mutant)).toThrow();
    }
  });

  test('the health monitor cannot queue ahead of post-deploy E2E', () => {
    const assertStagingQueue = (body: string) => {
      expect(body.split('\njobs:\n')[0]!).toMatch(
        /^concurrency:\n  group: \$\{\{ inputs\.post_deploy && 'e2e-staging-post-deploy' \|\| 'e2e-staging-queued' \}\}\n  cancel-in-progress: false\n  queue: max$/m,
      );
    };
    assertStagingQueue(stagingWorkflow);
    for (const mutant of [
      stagingWorkflow.replace('  queue: max\n', ''),
      stagingWorkflow.replace("inputs.post_deploy && 'e2e-staging-post-deploy' || ", ''),
    ]) {
      expect(mutant, 'mutation must change the workflow').not.toBe(stagingWorkflow);
      expect(() => assertStagingQueue(mutant)).toThrow();
    }
  });

  test('deploy.yml is the only reusable-workflow caller of e2e-staging', () => {
    for (const name of readdirSync(fileURLToPath(workflowDir)).filter(n => n.endsWith('.yml'))) {
      const workflow = readFileSync(new URL(name, workflowDir), 'utf8');
      const calls = [...workflow.matchAll(/uses: [.$]\/\.github\/workflows\/e2e-staging\.yml\b/g)].length;
      expect(calls, `${name} calls e2e-staging.yml`).toBe(name === 'deploy.yml' ? 1 : 0);
    }
  });

  test('caller passes exactly the secrets e2e-staging reads, explicitly', () => {
    expect(deployWorkflow).not.toContain('secrets: inherit');
    const fixtureStep = stagingWorkflow.indexOf('- name: Issue signup journey fixtures');
    const setupNode = stagingWorkflow.indexOf('- uses: actions/setup-node');
    expect(fixtureStep).toBeGreaterThan(-1);
    expect(fixtureStep).toBeLessThan(setupNode);
    expect(stagingWorkflow).toContain('environment: {name: staging, deployment: false}');
    const secretRefs = [...stagingWorkflow.matchAll(/secrets\.PLANETSCALE_MIGRATOR_URL_STAGING/g)];
    expect(secretRefs).toHaveLength(1);
    expect(secretRefs[0]!.index).toBeGreaterThan(fixtureStep);
    expect(secretRefs[0]!.index).toBeLessThan(setupNode);
    const used = [...new Set(
      [...stagingWorkflow.matchAll(/secrets\.([A-Z0-9_]+)/g)].map(m => m[1]!),
    )].sort();
    const declaredBlock = stagingOnBlock
      .split('    secrets:\n')[1]!
      .split('\n  workflow_dispatch:')[0]!;
    const declared = [...declaredBlock.matchAll(/^      ([A-Z0-9_]+):$/gm)]
      .map(m => m[1]!)
      .sort();
    const passedBlock = jobSection(deployWorkflow, 'post-deploy-e2e').split('    secrets:\n')[1]!;
    const passed = [...passedBlock.matchAll(/^      ([A-Z0-9_]+): \$\{\{ secrets\.([A-Z0-9_]+) \}\}$/gm)];
    expect(declared, 'workflow_call secret declarations').toEqual(used);
    expect(passed.map(m => m[1]!).sort(), 'secrets passed by deploy.yml').toEqual(used);
    for (const m of passed) expect(m[2], 'secret passed under its own name').toBe(m[1]);
    // Every declared secret stays optional so the pre-configuration
    // step-level skip (staging not configured yet) keeps working.
    for (const m of declaredBlock.matchAll(/required: (\w+)/g)) {
      expect(m[1]).toBe('false');
    }
  });

  test('least permissions and no production deploy path are preserved', () => {
    for (const workflow of [stagingWorkflow, deployWorkflow]) {
      expect(workflow).toContain('\npermissions:\n  contents: read\n');
    }
    expect(stagingWorkflow).not.toMatch(/:\s*write\b/);
    const section = jobSection(deployWorkflow, 'post-deploy-e2e');
    expect(section).toContain('    permissions:\n      contents: read\n');
    expect(section).not.toMatch(/:\s*write\b/);
    expect(stagingWorkflow).not.toContain('wrangler');
    expect(stagingWorkflow).not.toContain('--env production');
    expect(section).not.toContain('deploy --env');
  });
});

// Locked-dependency coverage builds (static pin): coverage.yml builds
// `--locked` for every standalone crate with a committed workers/<crate>/
// Cargo.lock plus the root workspace (covering stream), and fails closed on
// missing reports — but nothing stops a future edit from dropping a
// `--locked` flag or adding an uncovered standalone crate. These cases pin
// the mapping offline so such an edit reds test:unit.
// Commented-out steps are inactive: strip full-line `#` comments once at load
// so a commented-out llvm-cov command cannot satisfy the pins below.
const coverageWorkflow = readFileSync(new URL('coverage.yml', workflowDir), 'utf8').replace(
  /^[ \t]*#.*$/gm,
  '',
);

// Join backslash continuations so multi-line invocations read as one command.
const coverageCommands = coverageWorkflow
  .replace(/\\\n/g, '')
  .split('\n')
  .filter((line) => line.includes('cargo llvm-cov'));

// `for crate in ingest mb; do cargo llvm-cov --locked --manifest-path
// "workers/${crate}/Cargo.toml" ...` covers a set of crates with one generic
// locked step: resolve the loop word lists whose OWN body is such a step.
// The body scope matters: the summary loop below (`for crate in root api
// ingest mb repair`) never runs llvm-cov, so testing the whole file would
// wrongly credit its word list.
function loopCoveredCrates(): Set<string> {
  const covered = new Set<string>();
  for (const match of coverageWorkflow.matchAll(/for (\w+) in ([^;]+); do([\s\S]*?)done/g)) {
    const variable = match[1]!;
    const words = match[2]!.trim().split(/\s+/);
    const body = match[3]!;
    const generic = new RegExp(
      `cargo llvm-cov --locked --manifest-path\\s+"?workers/\\$\\{${variable}\\}/Cargo\\.toml"?`,
    );
    if (generic.test(body)) {
      for (const word of words) covered.add(word);
    }
  }
  return covered;
}

function crateHasLockedCoverageStep(crate: string, loopCovered: Set<string>): boolean {
  // Accept the manifest path quoted or unquoted: both are valid shell.
  const direct = new RegExp(
    `cargo llvm-cov --locked --manifest-path\\s+"?workers/${crate}/Cargo\\.toml"?`,
  );
  return direct.test(coverageWorkflow) || loopCovered.has(crate);
}

test.describe('locked-dependency coverage builds (static pin)', () => {
  test('every committed workers lockfile has a --locked llvm-cov step', () => {
    // Enumerated from the tree (not a hardcoded list) so a newly added
    // standalone crate with a committed Cargo.lock fails until coverage.yml
    // gains a locked step for it.
    const workersDir = fileURLToPath(new URL('../../workers/', import.meta.url));
    const lockCrates = readdirSync(workersDir, { withFileTypes: true })
      .filter((entry) => entry.isDirectory())
      .map((entry) => entry.name)
      .filter((name) => existsSync(join(workersDir, name, 'Cargo.lock')))
      .sort();
    expect(lockCrates.length).toBeGreaterThan(0);
    const loopCovered = loopCoveredCrates();
    for (const crate of lockCrates) {
      expect(
        crateHasLockedCoverageStep(crate, loopCovered),
        `workers/${crate}/Cargo.lock has no --locked llvm-cov step in coverage.yml`,
      ).toBe(true);
    }
  });

  test('no manifest-pinned llvm-cov step drops its --locked flag', () => {
    expect(coverageCommands.length).toBeGreaterThan(0);
    for (const command of coverageCommands) {
      if (command.includes('--manifest-path')) {
        expect(command, `llvm-cov step lost its --locked flag: ${command.trim()}`).toContain(
          '--locked',
        );
      }
    }
  });

  test('stream stays covered by the root workspace step while a member, locked step if extracted', () => {
    const rootManifest = readFileSync(new URL('../../Cargo.toml', import.meta.url), 'utf8');
    const members = rootManifest.match(/members = \[([^\]]*)\]/)?.[1] ?? '';
    // Compare complete member values: a substring match would let e.g.
    // `workers/stream-tools` select the workspace branch and bypass the
    // locked stream-step assertion.
    const memberValues = [...members.matchAll(/"([^"]+)"/g)].map((m) => m[1]);
    if (memberValues.includes('workers/stream')) {
      expect(
        coverageCommands.some(
          (command) =>
            command.includes('--workspace') &&
            !command.includes('--manifest-path') &&
            !/--exclude|--package|\s-p\s/.test(command),
        ),
        'root workspace llvm-cov step covering workers/stream is missing',
      ).toBe(true);
    } else {
      expect(
        crateHasLockedCoverageStep('stream', loopCoveredCrates()),
        'workers/stream left the root workspace without a --locked llvm-cov step',
      ).toBe(true);
    }
  });
});

test.describe('locked-dependency ci builds (static pin)', () => {
  // All four standalone Worker jobs pass --locked to every compiling
  // test/clippy/check invocation, including wasm32 checks and clippy, so
  // missing or stale committed lockfiles fail instead of silently
  // re-resolving. Pin each invocation independently and keep the README's
  // four-Worker scope distinct from the workspace's single locked probe.
  // `cargo fmt` takes no --locked flag; its commands stay unchanged.
  const stripFullLineComments = (text: string): string =>
    text.replace(/^[ \t]*#.*$/gm, '');
  const ciCode = stripFullLineComments(ciWorkflow);
  const readme = readFileSync(new URL('../../README.md', import.meta.url), 'utf8');

  // Cargo invocations for one verb inside one ci job: continuations joined,
  // trailing comments cut so `# --locked` cannot satisfy the locked pin,
  // then split on the full shell separator set (&&, ||, ;, bare & for
  // background, bare | for pipe, which also covers |& pipe-stderr) so each
  // chained `cargo` invocation is asserted on its own — one --locked token
  // must not credit a sibling invocation on the same run line. Search for
  // cargo anywhere in each segment: timeout/env, grouping, negation and
  // quoted assignments can all precede executed cargo. This is a conservative
  // static pin, not a shell parser. Only a whole literal echo is ignored;
  // never strip quoted strings wholesale, since double quotes can execute
  // $(cargo ...) and backticks. Ambiguous forms remain fail-closed.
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
    // can also sit between the binary and verb. Do not allowlist options:
    // an unfamiliar one must not hide a sibling invocation from this pin.
    const cargoVerb = new RegExp(`\\bcargo(?:\\s+\\S+)*?\\s+${verb}\\b`);
    const stripRunPrefix = (invocation: string): string =>
      invocation.replace(/^\s*(?:-\s*)?run:\s*/, '').trim();
    const literalEcho = /^echo(?:\s+(?:'[^']*'|"[^"$`\\]*"|[\w./=-]+))+\s*$/;
    return section
      .split('\n')
      .map(stripTrailingComment)
      // Exclude a whole literal echo before splitting quoted separators:
      // `echo "note; cargo test ..."` must not fabricate a Cargo step.
      .filter((line) => !literalEcho.test(stripRunPrefix(line)))
      // && / || precede their bare prefixes so each pair splits as one
      // separator. Splitting inside redirections such as 2>&1 is harmless:
      // the cargo segment keeps its flags and the fragments match no verb.
      .flatMap((line) => line.split(/\s*(?:&&|\|\||;|&|\|)\s*/))
      .filter((invocation) => !literalEcho.test(stripRunPrefix(invocation)))
      .filter((invocation) => cargoVerb.test(invocation));
  };
  // `--frozen` is cargo's alias for `--locked --offline` (cargo --help).
  // Token boundaries keep pnpm's `--frozen-lockfile` from ever matching.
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
    const testSection = prose.split('### Test\n')[1]!.split('\n## ')[0]!;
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

  test('README Test section documents all four locked Workers and the workspace distinction', () => {
    assertReadmeLockedWorkers(readme);
  });

  test('mutants dropping any compiling flag or hiding an unlocked sibling trip the pins', () => {
    // Every mutation must change exactly one real command, then exercise
    // the same guard as the live workflow. A stale replacement cannot pass
    // just because another command already violates the policy.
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
    // Wrappers must not hide an unlocked sibling while a plain locked
    // command still satisfies verb presence. Correctly locked wrappers
    // remain valid, rather than making every wrapped command blanket-red.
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
      // Literal hashes must not truncate the line before a chained sibling.
      // Cover quote/escape states as well as a # inside an unquoted word.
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
      // ANSI-C quotes allow escaped apostrophes; hashes later in the quoted
      // word must not truncate the executed sibling in any Worker job.
      (command) => `${String.raw`echo $'step \' #2'`} && ${command}`,
      (command) => `echo step#2 && ${command}`,
      (command) => `echo "note; stage" && ${command}`,
      (command) => `echo 'note; stage' && ${command}`,
      // Actual comments still cannot supply a flag, even after quoted hashes.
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

      // Mutate every compiling invocation independently, including Repair's
      // second clippy invocation and MusicBrainz's snapshot feature check.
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
        // Frozen is a genuine locked/offline alias, not an unlocked path.
        const frozen = command.replace('--locked', '--frozen');
        expect(() => assertLocked(replaceCommand(command, frozen)), frozen).not.toThrow();
      }

      // No separator may let one flag credit its unlocked sibling, in
      // either order (including background and pipe-stderr execution).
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
        // Printing Cargo text after a real command is harmless.
        const echoSibling = `${lockedCommand} && echo ${quote}${unlockedCommand}${quote}`;
        expect(() => assertLocked(replaceCommand(testCommand, echoSibling))).not.toThrow();
        // An echo cannot replace the only real invocation, even if it
        // prints a flag or shell separator that would fool a text search.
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
        // Full-line comments cannot supply a missing verb. Remove all
        // clippy steps together so repair's second step cannot mask it.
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

  test('README policy drift trips the same four-Worker contract guard', () => {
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

test.describe('generated staging API Tail config (offline)', () => {
  function parseToml(source: string): Record<string, unknown> {
    const result = spawnSync('python3', ['-c',
      'import json, sys, tomllib; print(json.dumps(tomllib.loads(sys.stdin.read())))',
    ], {
      input: source,
      encoding: 'utf8',
      timeout: 5_000,
      env: { PATH: process.env.PATH },
    });
    expect(result.error).toBeUndefined();
    expect(result.signal).toBeNull();
    expect(result.status, result.stderr).toBe(0);
    return JSON.parse(result.stdout) as Record<string, unknown>;
  }

  // Both staging Workers use the replacement config. Production stays pinned
  // to its own inventory entry.
  const MB_INVENTORY = `[[worker.binding]]
binding = "MB_DB"
staging = "dummy-mb-mirror"
prod = "dummy-prod-mirror"
`;

  function generateConfig(
    overrides: Record<string, string> = {},
    apiMirror: string | null = MB_INVENTORY,
    mbMirror = MB_INVENTORY,
  ) {
    const probe = mkdtempSync(join(process.env.PAPERCLIP_RUN_SCRATCH_DIR || tmpdir(), 'staging-api-config-'));
    try {
      const apiDir = join(probe, 'workers/api');
      mkdirSync(apiDir, { recursive: true });
      mkdirSync(join(probe, '.github/scripts'), { recursive: true });
      // Dummy inventory exercises the real parity preflight without reading
      // credentials or using a live resource id. The public RP host is just
      // an inert string here: the generator's exact-host gate requires it.
      for (const name of ['staging_stream_config.py', 'staging_programmatic_ingest.py']) {
        const renderer = `.github/scripts/${name}`;
        writeFileSync(join(probe, renderer), readFileSync(new URL(`../../${renderer}`, import.meta.url)));
      }
      writeFileSync(join(probe, '.github/scripts/binding_manifest.toml'), `
[[worker]]
name = "api"
[[worker.binding]]
binding = "HYPERDRIVE"
staging = "dummy-hyperdrive-staging"
${apiMirror ?? ''}
[[worker]]
name = "mb"
${mbMirror}`);
      const section = jobSection(deployWorkflow, 'staging-api');
      const parts = section.split('      - name: Generate staging wrangler.toml\n');
      expect(parts, 'exactly one staging API config generator').toHaveLength(2);
      const step = parts[1]!.split('\n      - ')[0]!;
      expect(step).toContain('working-directory: workers/api');
      expect(step).toContain("if: steps.config.outputs.configured == 'true'");
      const script = step.match(/        run: \|\n([\s\S]*)$/)?.[1];
      expect(script, 'execute the checked-in generator, including its preflight').toBeDefined();
      const result = runShell(script!.replace(/^ {10}/gm, ''), {
        API_RP_ID_STAGING: 'staging.nntune.com',
        API_RP_ORIGIN_STAGING: 'https://staging.nntune.com',
        HYPERDRIVE_ID_STAGING: 'dummy-hyperdrive-staging',
        HYPERDRIVE_ID_MB: 'dummy-mb-mirror',
        ...overrides,
      }, apiDir);
      const configPath = join(apiDir, 'wrangler.toml');
      return { ...result, toml: existsSync(configPath) ? readFileSync(configPath, 'utf8') : undefined };
    } finally {
      rmSync(probe, { recursive: true, force: true });
    }
  }

  function tailPaths(value: unknown, path: string[] = []): string[] {
    if (value === null || typeof value !== 'object') return [];
    return Object.entries(value).flatMap(([key, child]) =>
      key === 'tail_consumers' ? [[...path, key].join('.')] : tailPaths(child, [...path, key]),
    );
  }

  function assertStagingTail(config: Record<string, unknown>) {
    const env = config.env as Record<string, Record<string, unknown>> | undefined;
    expect(tailPaths(config), 'Tail declaration must exist only at env.staging.tail_consumers').toEqual([
      'env.staging.tail_consumers',
    ]);
    expect(env?.staging?.tail_consumers, 'exactly the existing staging consumer, with no extra destination').toEqual([
      { service: 'nntune-alerts-staging' },
    ]);
  }

  test('generated staging API config adds programmatic ingest only when armed', () => {
    const settings = {
      PROGRAMMATIC_INGEST_AUTH_DB_ID: 'a'.repeat(32),
      PROGRAMMATIC_INGEST_WRITER_DB_ID: 'b'.repeat(32),
      PROGRAMMATIC_INGEST_S3_ORIGIN: 'https://synthetic.example.invalid',
      PROGRAMMATIC_INGEST_S3_REGION: 'test-region',
    };
    for (const mode of ['', 'arm', 'disarm']) {
      const result = generateConfig({ ...settings, PROGRAMMATIC_INGEST_MODE: mode });
      expect(result.status, result.output).toBe(0);
      const configuration = result.toml!;
      for (const marker of ['INGEST_STAGING_ENABLED', 'PROGRAMMATIC_INGEST_AUTH_DB', 'PROGRAMMATIC_INGEST_WRITER_DB']) {
        expect(configuration.includes(marker), `${mode || 'default'} ${marker}`).toBe(mode === 'arm');
      }
    }
  });

  test('generated TOML attaches exactly the existing consumer at staging scope', () => {
    const result = generateConfig();
    expect(result.status, result.output).toBe(0);
    expect(result.toml).toBeDefined();
    assertStagingTail(parseToml(result.toml!));
  });

  test('generated TOML preserves required routes, RP vars, Logs and Hyperdrive', () => {
    const result = generateConfig();
    expect(result.status, result.output).toBe(0);
    expect(result.toml).toBeDefined();
    const config = parseToml(result.toml!);
    expect(config).not.toHaveProperty('build.command');
    expect(config).not.toHaveProperty('env.staging.build.command');
    expect(config).toMatchObject({
      name: 'nntune-api',
      main: 'build/worker/shim.mjs',
      compatibility_date: '2026-10-01',
      env: {
        staging: {
          name: 'nntune-api-staging',
          routes: [
            { pattern: 'staging.nntune.com/v1/*', zone_name: 'nntune.com' },
            { pattern: 'staging.nntune.com/api/library', zone_name: 'nntune.com' },
            { pattern: 'staging.nntune.com/api/test-codes', zone_name: 'nntune.com' },
            { pattern: 'staging.nntune.com/api/test-accounts', zone_name: 'nntune.com' },
            { pattern: 'staging.nntune.com/healthz', zone_name: 'nntune.com' },
            { pattern: 'staging.nntune.com/api/ingest', zone_name: 'nntune.com' },
            { pattern: 'staging.nntune.com/rest/*', zone_name: 'nntune.com' },
          ],
          vars: {
            RP_ID: 'staging.nntune.com',
            RP_ORIGIN: 'https://staging.nntune.com',
            SESSION_TTL_SECS: '86400',
            HYPERDRIVE_CACHING_DISABLED: '1',
            QA_CODE_SEAM: '1',
          },
          observability: { enabled: true, head_sampling_rate: 1 },
          triggers: { crons: ['0 * * * *'] },
          hyperdrive: [
            { binding: 'HYPERDRIVE', id: 'dummy-hyperdrive-staging' },
            { binding: 'MB_DB', id: 'dummy-mb-mirror' },
          ],
        },
      },
    });
  });

  test('generated TOML sets the request-fulfilment flag only when armed', () => {
    for (const [armed, flag] of [[undefined, undefined], ['false', undefined], ['true', '1']] as const) {
      const result = generateConfig(armed ? {
        REQUEST_FULFILMENT_ARMED: armed, REQUEST_FULFILMENT_INGEST_DB_ID: 'dummy-fulfilment',
      } : {});
      expect(result.status, result.output).toBe(0);
      const config = parseToml(result.toml!) as { env: { staging: { vars: Record<string, string> } } };
      expect(config.env.staging.vars.REQUEST_FULFILMENT_ENABLED).toBe(flag);
      expect(config).toHaveProperty('env.staging.triggers.crons',
        flag ? ['0 * * * *', '*/5 * * * *'] : ['0 * * * *']);
    }
  });

  test('generated TOML binds STREAM only once the staging stream Worker exists', () => {
    // Without the operator var the services block is omitted entirely: a
    // binding to a missing Worker would make Wrangler reject the deploy.
    const absent = generateConfig();
    expect(absent.status, absent.output).toBe(0);
    expect(parseToml(absent.toml!)).not.toHaveProperty('env.staging.services');
    const bound = generateConfig({ STREAM_SERVICE_STAGING: 'nntune-stream-staging' });
    expect(bound.status, bound.output).toBe(0);
    const config = parseToml(bound.toml!) as {
      env: { staging: { services?: Array<{ binding: string; service: string }> } };
    };
    expect(config.env.staging.services).toEqual([
      { binding: 'STREAM', service: 'nntune-stream-staging' },
    ]);
  });

  test('generated TOML arms headless playback with the paired stream origin only when enabled', () => {
    const generator = jobSection(deployWorkflow, 'staging-api')
      .split('      - name: Generate staging wrangler.toml\n')[1]!.split('\n      - ')[0]!;
    expect(generator, 'the generator reads the repository arm variable').toContain(
      '          HEADLESS_PLAYBACK_STAGING_ENABLED: ${{ vars.HEADLESS_PLAYBACK_STAGING_ENABLED }}\n',
    );
    const armed = generateConfig({ HEADLESS_PLAYBACK_STAGING_ENABLED: 'true' });
    expect(armed.status, armed.output).toBe(0);
    expect(parseToml(armed.toml!)).toMatchObject({
      env: { staging: { vars: {
        HEADLESS_PLAYBACK: '1',
        STREAM_PUBLIC_ORIGIN: 'https://stream-staging.nntune.com',
      } } },
    });
    for (const value of [undefined, '', 'false']) {
      const off = generateConfig(value === undefined ? {} : { HEADLESS_PLAYBACK_STAGING_ENABLED: value });
      expect(off.status, off.output).toBe(0);
      const vars = (parseToml(off.toml!) as { env: { staging: { vars: Record<string, string> } } }).env.staging.vars;
      expect(vars, `${value}`).not.toHaveProperty('HEADLESS_PLAYBACK');
      expect(vars, `${value}`).not.toHaveProperty('STREAM_PUBLIC_ORIGIN');
    }
    for (const value of ['TRUE', '1', 'yes', 'true ']) {
      const bad = generateConfig({ HEADLESS_PLAYBACK_STAGING_ENABLED: value });
      expect(bad.status, value).not.toBe(0);
      expect(bad.output).toContain('HEADLESS_PLAYBACK_STAGING_ENABLED must be empty, false or true');
      expect(bad.toml, 'no config is written for an invalid arm').toBeUndefined();
    }
  });

  test('generated TOML arms staging paid billing only when enabled with a test portal', () => {
    const generator = jobSection(deployWorkflow, 'staging-api')
      .split('      - name: Generate staging wrangler.toml\n')[1]!.split('\n      - ')[0]!;
    for (const name of ['PAID_BILLING_STAGING_ENABLED', 'STRIPE_PORTAL_CONFIGURATION_STAGING']) {
      expect(generator, 'the generator reads the repository variable').toContain(
        `          ${name}: \${{ vars.${name} }}\n`,
      );
    }
    const paidKeys = ['INVITES_REQUIRED', 'PAID_INVITE_BILLING', 'STRIPE_PORTAL_CONFIGURATION'];
    const varsOf = (out: { toml?: string }) =>
      (parseToml(out.toml!) as { env: { staging: { vars: Record<string, string> } } }).env.staging.vars;
    const armed = generateConfig({
      PAID_BILLING_STAGING_ENABLED: 'true',
      STRIPE_PORTAL_CONFIGURATION_STAGING: 'bpc_1Fixture',
    });
    expect(armed.status, armed.output).toBe(0);
    expect(varsOf(armed)).toMatchObject({
      INVITES_REQUIRED: 'true',
      PAID_INVITE_BILLING: '1',
      STRIPE_PORTAL_CONFIGURATION: 'bpc_1Fixture',
    });
    const portal = { STRIPE_PORTAL_CONFIGURATION_STAGING: 'bpc_1Fixture' };
    for (const value of [undefined, '', 'false']) {
      const off = generateConfig(value === undefined ? portal : { ...portal, PAID_BILLING_STAGING_ENABLED: value });
      expect(off.status, off.output).toBe(0);
      for (const key of paidKeys) expect(varsOf(off), `${value}`).not.toHaveProperty(key);
    }
    for (const value of ['TRUE', '1', 'yes', 'true ']) {
      const bad = generateConfig({ ...portal, PAID_BILLING_STAGING_ENABLED: value });
      expect(bad.status, value).not.toBe(0);
      expect(bad.output).toContain('PAID_BILLING_STAGING_ENABLED must be empty, false or true');
      expect(bad.toml, 'no config is written for an invalid arm').toBeUndefined();
    }
    for (const id of [undefined, '', 'bpc_', 'bpc_a"b', 'bpc_a b', 'prtl_1Fixture', 'bpc_1\nX', 'bpc_é1']) {
      const refused = generateConfig({
        PAID_BILLING_STAGING_ENABLED: 'true',
        ...(id === undefined ? {} : { STRIPE_PORTAL_CONFIGURATION_STAGING: id }),
      });
      expect(refused.status, `${id}`).not.toBe(0);
      expect(refused.output).toContain('requires STRIPE_PORTAL_CONFIGURATION_STAGING');
      expect(refused.toml, 'no config is written without a test portal id').toBeUndefined();
    }
    for (const file of ['.github/workflows/deploy-production.yml', '.github/workflows/production-first-launch.yml',
      '.github/workflows/production-feature-arm.yml', 'ci/production-launch-config.py']) {
      const production = readFileSync(new URL(`../../${file}`, import.meta.url), 'utf8');
      // Production already sets INVITES_REQUIRED itself; only billing keys are barred.
      for (const key of [...paidKeys.slice(1), 'PAID_BILLING_STAGING_ENABLED']) {
        expect(production, `${key} is never set by ${file}`).not.toContain(key);
      }
    }
  });

  test('the pinned staging deploy consumes that config and injects BUILD_SHA', () => {
    const section = jobSection(deployWorkflow, 'staging-api');
    const step = section.split('      - name: Deploy api to staging\n')[1]?.split('\n      - ')[0];
    expect(step).toBeDefined();
    expect(step).toContain('uses: cloudflare/wrangler-action@953926a2e2182532811c01a25e53647d93bf07c0');
    expect(step).toContain("if: steps.config.outputs.configured == 'true'");
    expect(step).toContain('workingDirectory: workers/api');
    expect(step?.match(/^          command: (.+)$/m)?.[1]).toBe(stagingApiDeployCommand);
  });

  for (const [name, overrides, diagnostic] of [
    ['wrong inventory id', { HYPERDRIVE_ID_STAGING: 'dummy-other-hyperdrive' }, 'HYPERDRIVE_ID_STAGING must equal the api staging inventory id'],
    ['wrong mirror id', { HYPERDRIVE_ID_MB: 'dummy-other-mirror' }, 'HYPERDRIVE_ID_MB must equal the api MB_DB inventory id'],
    ['stale host', { API_RP_ID_STAGING: 'obsolete.example', API_RP_ORIGIN_STAGING: 'https://obsolete.example' }, 'API_RP_ID_STAGING must equal the staging RP ID'],
    ['noncanonical origin', { API_RP_ORIGIN_STAGING: 'https://staging.nntune.com/' }, 'API_RP_ORIGIN_STAGING must be the canonical serialized origin'],
    ['non-https origin', { API_RP_ORIGIN_STAGING: 'http://staging.nntune.com' }, 'API_RP_ORIGIN_STAGING must be https'],
    ['wrong stream service', { STREAM_SERVICE_STAGING: 'nntune-stream' }, 'STREAM_SERVICE_STAGING must equal the staging stream Worker name'],
  ] as const) {
    test(`generator rejects ${name} before writing deploy config`, () => {
      const result = generateConfig(overrides);
      expect(result.status).not.toBe(0);
      expect(result.output).toContain(diagnostic);
      expect(result.toml).toBeUndefined();
    });
  }

  test('generator rejects a manifest without the api MB_DB binding before writing deploy config', () => {
    const result = generateConfig({}, null);
    expect(result.status).not.toBe(0);
    expect(result.toml).toBeUndefined();
  });

  test('generator rejects different staging mirror pins before writing deploy config', () => {
    const result = generateConfig({}, MB_INVENTORY.replace('staging = "dummy-mb-mirror"', 'staging = "different-staging-mirror"'));
    expect(result.status).not.toBe(0);
    expect(result.output).toContain('api and mb must use the same MB_DB staging inventory id');
    expect(result.toml).toBeUndefined();
  });

  test('generator names the missing MB Worker mirror pin before writing deploy config', () => {
    const result = generateConfig({}, MB_INVENTORY, '');
    expect(result.status).not.toBe(0);
    expect(result.output).toContain('api and mb must use the same MB_DB staging inventory id');
    expect(result.toml).toBeUndefined();
  });

  // Hand-derived TOML controls test the same assertion as the real output.
  // Parse outside toThrow so syntax errors cannot count as caught regressions.
  const expectedTail = '[[env.staging.tail_consumers]]\nservice = "nntune-alerts-staging"\n';
  test('Tail guard accepts the contract fixture', () => {
    assertStagingTail(parseToml(expectedTail));
  });
  for (const [name, toml] of [
    ['removed declaration', ''],
    ['wrong consumer', expectedTail.replace('nntune-alerts-staging', 'other-alerts-staging')],
    ['unexpected consumer environment', expectedTail + 'environment = "other"\n'],
    ['duplicate consumer', expectedTail + expectedTail],
    ['root-only consumer', expectedTail.replace('env.staging.tail_consumers', 'tail_consumers')],
    ['production-only consumer', expectedTail.replace('env.staging.tail_consumers', 'env.production.tail_consumers')],
    ['misnested consumer', expectedTail.replace('env.staging.tail_consumers', 'env.staging.vars.tail_consumers')],
    ['root scope leak', expectedTail + expectedTail.replace('env.staging.tail_consumers', 'tail_consumers')],
    ['production scope leak', expectedTail + expectedTail.replace('env.staging.tail_consumers', 'env.production.tail_consumers')],
    ['comment-only declaration', expectedTail.replace(/^/gm, '# ')],
    ['string-only declaration', '[env.staging.vars]\nNOTE = \'[[env.staging.tail_consumers]] service = "nntune-alerts-staging"\'\n'],
  ] as const) {
    test(`Tail guard rejects ${name}`, () => {
      const parsed = parseToml(toml);
      expect(() => assertStagingTail(parsed)).toThrow();
    });
  }
});

test.describe('deploy.yml backend Worker lanes stay evidenced (web + api/mb/ingest staging)', () => {
  // deploy.yml deploys apps/web plus the three authorized backend lanes,
  // `staging-api`, `staging-mb` and `staging-ingest` (Worker staging envs
  // only); every further backend lane (stream/repair/transcode) must extend
  // this guard with its own allowlist + evidence instead of weakening it.
  // These pins fail on any new `deploy-api-worker`-style job with
  // `wrangler deploy --env staging`, anything deploying under workers/
  // outside the evidenced backend lanes, any production-environment deploy
  // step, or a bare `command: deploy` (apps/web top-level name equals the
  // production env name, so a bare deploy targets production).
  const jobsBody = deployWorkflow.split('\njobs:')[1]!;

  // These lanes deploy backend Workers. The cleanup job builds a local bundle.
  const bodyWithoutJob = (body: string, job: string): string => {
    const section = jobSection(body, job);
    return body.split(section).join('');
  };
  const BACKEND_LANES = ['staging-api', 'staging-mb', 'staging-ingest', 'staging-stream'];
  const bodyWithoutLanes = (body: string, lanes: string[]): string =>
    lanes.reduce((rest, lane) => bodyWithoutJob(rest, lane), body);
  const codeLines = (text: string): string =>
    text
      .split('\n')
      .filter((l) => !/^\s*#/.test(l))
      .join('\n');

  // Shared guard: the real pins below call these helpers, and the mutant
  // test asserts the same helpers throw for each synthetic backend lane —
  // so weakening a pin breaks the mutant test instead of silently passing.
  const assertJobSet = (body: string) => {
    const names = [...body.matchAll(/^  ([A-Za-z0-9_-]+):$/gm)].map((m) => m[1]!).sort();
    expect(names).toEqual([
      'gate',
      'post-deploy-e2e',
      'post-deploy-private-music',
      'staging-api',
      'staging-ingest',
      'staging-mb',
      PRIVATE_TRIAL_CLEANUP_JOB,
      'staging-restoration-evidence',
      'staging-stream',
      'staging-web',
      'staging-web-build',
    ]);
    for (const name of names) {
      expect(name, `job ${name} must not look like a backend deploy lane`).not.toMatch(
        /worker|backend/i,
      );
    }
  };

  // Each backend lane's working directories: the lane deploys from its own
  // workers/<lane> checkout, except the ingest lane, which also runs its
  // Hyperdrive cache-disabled gate from workers/api (the script lives
  // there; the mb lane needs no such gate, see its lane comment).
  const LANE_WORKING_DIRS: Record<string, string[]> = {
    'staging-api': ['workers/api'],
    'staging-mb': ['workers/mb'],
    'staging-ingest': ['workers/ingest', 'workers/api'],
    'staging-stream': ['workers/stream'],
  };

  const assertDeployBody = (body: string) => {
    expect(body.match(/wrangler-action/g) ?? []).toHaveLength(5);
    expect(body.match(/deploy --env/g) ?? []).toHaveLength(5);
    // Exact command pin: staging-web deploys to staging and staging-api
    // deploys the api Worker to staging with the public BUILD_SHA var —
    // no `preview` lane exists. A bare `command: deploy` (no --env)
    // deploys the top-level worker name, which equals the production env
    // name — count checks alone miss it, so pin every wrangler-action
    // command value exactly.
    const commands = [...body.matchAll(/^\s+command: (.+)$/gm)]
      .map((m) => m[1]!.trim())
      .sort();
    expect(
      commands,
      `wrangler commands stay exactly the evidenced lanes (got ${JSON.stringify(commands)})`,
    ).toEqual([
      'deploy --env staging',
      stagingWorkerDeployCommand,
      stagingWorkerDeployCommand,
      stagingStreamDeployCommand,
      stagingApiDeployCommand,
    ]);
    // Raw-CLI pin: no `run:` step may invoke a wrangler deploy, even split
    // across lines (`wrangler \` + newline + `deploy`), version-pinned
    // (`wrangler@<ver> deploy`), or flag-first (`wrangler --config x
    // deploy`). Join continuations, then match `wrangler` (excluding
    // `wrangler-action` and `wranglerVersion`) followed anywhere on the
    // same logical line by `deploy`.
    const flat = body.replace(/\\\r?\n\s*/g, ' ');
    expect(flat).not.toMatch(/\bwrangler\b(?!-action)[^\n]*\bdeploy\b/);
    // Working directories: apps/web everywhere except the backend lanes,
    // which deploy from their own workers/<lane> checkout (see
    // LANE_WORKING_DIRS for the ingest lane's shared gate script).
    for (const line of bodyWithoutLanes(body, [...BACKEND_LANES, 'post-deploy-private-music', PRIVATE_TRIAL_CLEANUP_JOB]).split('\n')) {
      if (line.includes('workingDirectory:') || line.includes('working-directory:')) {
        expect(line, `deploy working directory stays apps/web (${line.trim()})`).toContain(
          'apps/web',
        );
      }
    }
    for (const lane of BACKEND_LANES) {
      for (const line of jobSection(body, lane).split('\n')) {
        if (line.includes('workingDirectory:') || line.includes('working-directory:')) {
          expect(
            LANE_WORKING_DIRS[lane]!.some((dir) => line.includes(dir)),
            `${lane} deploys from ${LANE_WORKING_DIRS[lane]!.join(' or ')} (${line.trim()})`,
          ).toBe(true);
        }
      }
    }
    // Staging environment record: all deploy lanes bind the staging
    // GitHub Environment (assertStagingEnv pins the exact block), so
    // push-to-main deployment records land only in `staging`.
    assertStagingEnv(body, 'staging-web');
    for (const lane of BACKEND_LANES) assertStagingEnv(body, lane);
    const cleanup = jobSection(body, PRIVATE_TRIAL_CLEANUP_JOB);
    expect(cleanup).toContain('environment:\n      name: staging\n    steps:');
    expect(cleanup.match(/working-directory: .*$/gm)).toEqual(['working-directory: apps/web', 'working-directory: workers/api']);
    expect(cleanup).not.toContain('CLOUDFLARE_API_TOKEN');
  };

  const assertNoBackendPath = (body: string, mbConfig = mbStagingConfig) => {
    // Header comments (above `jobs:`) legitimately name workers/ and the
    // Hyperdrive gate; outside the evidenced backend lanes the jobs body
    // itself stays web-only with no production path. Case-sensitive: a
    // comment such as
    // `Workers preview deployment` (no path) must keep passing.
    // Production pin: no job carries the `production` word at all in code
    // (comments stripped) — that covers `--env production`,
    // `--env=production`, `environment: production`, the mapping form
    // (`environment:\n  name: production`), quoted values, and
    // `CLOUDFLARE_ENV: production` — while a harmless full-line comment
    // mentioning production still passes. The api and ingest lanes are
    // staging-only, so the pin applies to their sections too; the mb lane
    // keeps the production worker name at the top level of its generated
    // config for parity shape (no production env table is generated), so
    // that single anchored line is its only allowed `production`.
    const rest = bodyWithoutLanes(body, BACKEND_LANES).replace(
      jobSection(body, PRIVATE_TRIAL_CLEANUP_JOB),
      jobSection(body, PRIVATE_TRIAL_CLEANUP_JOB).replace('working-directory: workers/api', ''),
    );
    expect(rest).not.toContain('workers/');
    expect(codeLines(rest).toLowerCase()).not.toContain('production');
    for (const lane of BACKEND_LANES) {
      expect(
        codeLines(jobSection(body, lane)).toLowerCase(),
        `${lane} stays staging-only`,
      ).not.toContain('production');
    }
    const mbCode = codeLines(mbConfig).toLowerCase();
    expect(
      mbCode.split('production').length - 1,
      'staging-mb names production exactly once (the parity-shape top-level worker name)',
    ).toBe(1);
    expect(mbConfig).toContain('name = "nntune-mb-production"');
  };

  // The push-to-main deploy lanes bind the `staging` GitHub Environment
  // (mapping form, name + url), so deployment records land only in
  // `staging` — never an unscoped record and never `production`
  // (assertNoBackendPath still bans that word in code). The anchored
  // block pin below rejects a renamed, repointed or dropped mapping;
  // the production-word pin rejects a swapped one.
  const stagingEnvBlock =
    '    environment:\n      name: staging\n      url: https://staging.nntune.com\n';
  const assertStagingEnv = (body: string, job: string) => {
    expect(
      jobSection(body, job),
      `${job} must bind the staging GitHub environment`,
    ).toContain(stagingEnvBlock);
  };

  const assertStagingApi = (body: string) => {
    // Evidence the api staging lane must keep: push-only + token gate,
    // staging-only deploy with the public BUILD_SHA var, the fail-closed
    // Hyperdrive cache-disabled gate (CI-only --allow-skip forbidden), and
    // the staging GitHub-environment mapping (staging-scoped by name:
    // this lane never reads production secrets or protection rules, and
    // never deploys --env production).
    const section = jobSection(body, 'staging-api');
    expect(section).toContain('needs: [gate]');
    const condition = jobIf(body, 'staging-api');
    expect(condition, 'staging-api must carry a job-level if').toBeDefined();
    expect(condition).toContain("github.event_name == 'push'");
    expect(condition).toContain("needs.gate.outputs.enabled == 'true'");
    expect(section).toContain('command: ' + stagingApiDeployCommand);
    expect(section).toContain('check_hyperdrive_cache.sh');
    expect(section, 'real deploys must not pass --allow-skip').not.toContain('--allow-skip');
    expect(section, 'api lane must bind the staging GitHub environment').toContain(
      stagingEnvBlock,
    );
    // Generated-config parity: the only real api wrangler config is
    // generated from HYPERDRIVE_ID_STAGING, which binding-parity never
    // reads — the lane pins it to the committed staging inventory id.
    expect(section).toContain('binding_manifest.toml');
    expect(section).toContain('HYPERDRIVE_ID_STAGING must equal the api staging inventory id');
    // Workers Logs persistence: the generated staging config must enable
    // observability at full head sampling, otherwise the deployed Worker
    // persists no records (or a sampled subset) and the build_sha log
    // evidence can never be read back reliably.
    expect(section).toMatch(
      /^[ \t]*\[env\.staging\.observability\]\n[ \t]+enabled = true\n[ \t]+head_sampling_rate = 1\.0\n/m,
    );
    // Public vars parity: the generated staging config must carry all four
    // public [env.staging.vars] lines (RP pair from repo vars, session TTL
    // literal, cache-disabled attestation). A dropped SESSION_TTL_SECS falls
    // back to a compiled default and a dropped HYPERDRIVE_CACHING_DISABLED
    // refuses traffic — both merge green without this pin. Names plus
    // ${...}/literal shape only, never secret values.
    expect(section).toMatch(
      /^[ \t]*\[env\.staging\.vars\]\n[ \t]+RP_ID = "\$\{API_RP_ID_STAGING\}"\n[ \t]+RP_ORIGIN = "\$\{API_RP_ORIGIN_STAGING\}"\n[ \t]+SESSION_TTL_SECS = "86400"\n[ \t]+HYPERDRIVE_CACHING_DISABLED = "1"\n(?:[ \t]*#.*\n)*[ \t]+QA_CODE_SEAM = "1"\n/m,
    );
    // Same-host routes: the generated staging config must serve /v1/*,
    // /healthz, plus the staging-only /api/test-codes and
    // /api/test-accounts seams on the staging host, with route hosts derived from the RP repo var
    // (asserted the exact staging host in the validation block above)
    // so the RP pair and the serving host cannot drift. The web Worker
    // owns the catch-all; the most specific route wins.
    //
    // Pin the guard code itself (anchored), not just the error text: a
    // weakened check that keeps the message would otherwise hold the
    // suite green while letting a bad rp_id through — a value with a
    // trailing quote interpolates into the generated TOML, and a stale
    // hostname silently splits the api routes onto the old host. The
    // exact-host literal is cross-checked against config/staging.json in
    // the single-source test below.
    expect(section).toMatch(
      /^[ \t]*assert re\.fullmatch\(r"\[a-z0-9\]\(\?:\[a-z0-9\.-\]\*\[a-z0-9\]\)\?", rp_id or ""\), \\$/m,
    );
    expect(section).toContain('must be a bare lowercase hostname (route host)');
    expect(section).toMatch(/^[ \t]*assert rp_id == "staging\.nntune\.com", \\$/m);
    expect(section).toContain(
      'API_RP_ID_STAGING must equal the staging RP ID (staging.nntune.com)',
    );
    expect(section).toMatch(
      /^(?:[ \t]*#[^\n]*\n)*[ \t]*\[\[env\.staging\.routes\]\]\n[ \t]+pattern = "\$\{API_RP_ID_STAGING\}\/v1\/\*"\n[ \t]+zone_name = "nntune\.com"\n(?:[ \t]*#[^\n]*\n)*[ \t]*\[\[env\.staging\.routes\]\]\n[ \t]+pattern = "\$\{API_RP_ID_STAGING\}\/api\/library"\n[ \t]+zone_name = "nntune\.com"\n(?:[ \t]*#[^\n]*\n)*[ \t]*\[\[env\.staging\.routes\]\]\n[ \t]+pattern = "\$\{API_RP_ID_STAGING\}\/api\/test-codes"\n[ \t]+zone_name = "nntune\.com"\n(?:[ \t]*#[^\n]*\n)*[ \t]*\[\[env\.staging\.routes\]\]\n[ \t]+pattern = "\$\{API_RP_ID_STAGING\}\/api\/test-accounts"\n[ \t]+zone_name = "nntune\.com"\n(?:[ \t]*#[^\n]*\n)*[ \t]*\[\[env\.staging\.routes\]\]\n[ \t]+pattern = "\$\{API_RP_ID_STAGING\}\/healthz"\n[ \t]+zone_name = "nntune\.com"\n(?:[ \t]*#[^\n]*\n)*[ \t]*\[\[env\.staging\.routes\]\]\n[ \t]+pattern = "\$\{API_RP_ID_STAGING\}\/api\/ingest"\n[ \t]+zone_name = "nntune\.com"\n/m,
    );
    // Optional staging mirror binding: generated only when HYPERDRIVE_ID_MB is
    // non-empty, and then pinned to the api MB_DB manifest inventory id.
    expect(section).toContain('HYPERDRIVE_ID_MB must equal the api MB_DB inventory id');
    expect(section).toContain('mirror: absent (no-enrichment mode)');
    expect(section).toMatch(
      /^[ \t]*if \[ -n "\$\{HYPERDRIVE_ID_MB:-\}" \]; then\n(?:[ \t]*#[^\n]*\n)*[ \t]*cat >> wrangler\.toml <<EOF\n\n[ \t]*\[\[env\.staging\.hyperdrive\]\]\n[ \t]+binding = "MB_DB"\n[ \t]+id = "\$\{HYPERDRIVE_ID_MB\}"\n/m,
    );
  };

  // Web catch-all pin (anchored): the staging host must resolve to a
  // live [[env.staging.routes]] block — header, pattern, and zone_name
  // at line starts — so commenting the route out (the pattern text
  // still appears in the file) cannot hold the suite green the way a
  // bare substring check would.
  const escapeRegExp = (value: string) => value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const assertWebStagingCatchAll = (webWrangler: string, rpId: string) => {
    const host = escapeRegExp(rpId);
    expect(webWrangler).toMatch(
      new RegExp(
        `^[ \\t]*\\[\\[env\\.staging\\.routes\\]\\]\\n[ \\t]*pattern = "${host}/\\*"\\n[ \\t]*zone_name = "nntune\\.com"\\n`,
        'm',
      ),
    );
  };

  // Evidence the mb staging lane must keep: push-only + token gate,
  // the staging GitHub-environment mapping, staging-only
  // deploy with the public BUILD_SHA var, the generated parity pin binding
  // HYPERDRIVE_ID_MB to the committed mb MB_DB staging inventory id, the
  // generated staging worker name, and Workers Logs observability at full
  // head sampling (the build_sha evidence is read there). The MB mirror
  // Hyperdrive config is a read-only mirror and may stay cached, so this
  // lane carries no cache-disabled gate (unlike the app Hyperdrive lanes).
  const assertStagingMb = (body: string, config = mbStagingConfig) => {
    const section = jobSection(body, 'staging-mb');
    expect(section).toContain('needs: [gate]');
    const condition = jobIf(body, 'staging-mb');
    expect(condition, 'staging-mb must carry a job-level if').toBeDefined();
    expect(condition).toContain("github.event_name == 'push'");
    expect(condition).toContain("needs.gate.outputs.enabled == 'true'");
    expect(section, 'mb lane must bind the staging GitHub environment').toContain(
      stagingEnvBlock,
    );
    // Code-only: the section slice also carries the next lane's header
    // comment, which names the flag it documents; a real `--allow-skip`
    // in a run step still trips this pin.
    expect(
      codeLines(section),
      'real deploys must not pass --allow-skip',
    ).not.toContain('--allow-skip');
    expect(section).toContain('command: deploy --env staging --var BUILD_SHA:${{ github.sha }}');
    expect(section).toContain('python3 -I ../../.github/scripts/staging_mb_config.py > wrangler.toml');
    expect(config).toContain('HYPERDRIVE_ID_MB must equal the mb MB_DB staging inventory id');
    expect(config).toContain('name = "nntune-mb-staging"');
    expect(config).toMatch(/^\[env\.staging\.observability\]\nenabled = true\nhead_sampling_rate = 1\.0\n/m);
    expect(config).toContain('service = "nntune-alerts-staging"');
  };

  // Evidence the ingest staging lane must keep: push-only + token gate,
  // the staging GitHub-environment mapping,
  // staging-only deploy with the public BUILD_SHA var, ordering after
  // `staging-mb` (its `MB_API` service binding targets `nntune-mb-staging`,
  // which that lane deploys first), the ingest-specific disabled-by-default
  // enable gate (INGEST_STAGING_ENABLED, independent of the shared
  // HYPERDRIVE_ID_STAGING var: the lane must stay operator-disabled until
  // search intake closes), the mb-deployed gate (ingest must skip, not
  // fail, when staging-mb did not deploy this run), the generated parity
  // pin binding
  // HYPERDRIVE_ID_STAGING to the committed ingest LIBRARY_DB staging
  // inventory id, the LIVE queue consumer stanza (max_batch_size 10,
  // max_retries 4, DLQ), the MB_API service binding, Workers Logs
  // observability at full head sampling, and the staging omissions (no
  // NNTP_POOL, REPAIR_CONTAINER or TRANSCODE_CONTAINER: targets do not
  // exist yet, so the generated config must not name them).
  const assertStagingIngest = (body: string) => {
    const section = jobSection(body, 'staging-ingest');
    expect(section).toContain('needs: [gate, staging-mb]');
    const condition = jobIf(body, 'staging-ingest');
    expect(condition, 'staging-ingest must carry a job-level if').toBeDefined();
    expect(condition).toContain("github.event_name == 'push'");
    expect(condition).toContain("needs.gate.outputs.enabled == 'true'");
    expect(section, 'ingest lane must bind the staging GitHub environment').toContain(
      stagingEnvBlock,
    );
    expect(section, 'real deploys must not pass --allow-skip').not.toContain('--allow-skip');
    expect(section).toContain('command: deploy --env staging --var BUILD_SHA:${{ github.sha }}');
    expect(section).toContain(
      'HYPERDRIVE_ID_STAGING must equal the ingest LIBRARY_DB staging inventory id',
    );
    expect(section).toContain('[[env.staging.queues.consumers]]');
    expect(section).toContain('max_batch_size = 10');
    expect(section).toContain('max_retries = 4');
    expect(section).toContain('dead_letter_queue = "{dlq}"');
    expect(section).toContain('binding = "MB_API"');
    expect(section).toContain('service = "nntune-mb-staging"');
    expect(section).toMatch(
      /^[ \t]*\[env\.staging\.observability\]\n[ \t]+enabled = true\n[ \t]+head_sampling_rate = 1\.0\n/m,
    );
    expect(section).toContain('service = "nntune-alerts-staging"');
    // Disabled-by-default enable gate: the deploy path must read the
    // ingest-specific INGEST_STAGING_ENABLED repo variable and gate on an
    // enabled output — never on the shared HYPERDRIVE_ID_STAGING var alone,
    // which the api lane already needs wired.
    expect(section).toContain('INGEST_STAGING_ENABLED');
    expect(section).toContain("steps.config.outputs.enabled == 'true'");
    // MB-deployed gate: with staging-mb skipped (unconfigured), ingest must
    // skip instead of failing on the missing MB_API service target.
    expect(section).toContain("needs.staging-mb.outputs.deployed == 'true'");
    const code = codeLines(section);
    for (const binding of ['NNTP_POOL', 'REPAIR_CONTAINER', 'TRANSCODE_CONTAINER']) {
      expect(code, `staging-ingest omits ${binding} until its target exists`).not.toContain(
        binding,
      );
    }
  };

  const assertDeployGuard = (body: string) => {
    assertJobSet(body);
    assertDeployBody(body);
    assertNoBackendPath(body);
    assertStagingApi(body);
    assertStagingMb(body);
    assertStagingIngest(body);
  };

  test('job set is exactly the evidenced lanes (web + api/mb/ingest staging)', () => {
    assertJobSet(jobsBody);
  });

  test('private music journey requires an armed, same-build staging deploy', () => {
    const lane = 'post-deploy-private-music';
    const section = jobSection(deployWorkflow, lane);
    expect(jobIf(deployWorkflow, lane)).toBe("${{ github.event_name == 'push' && vars.RELEASE_STAGING_HOLD_SHA == '' && vars.PRIVATE_MUSIC_STAGING_JOURNEY == 'true' }}");
    expect(section).toContain('needs: [staging-web, staging-api, staging-stream]');
    expect(section).toContain('environment:\n      name: staging\n    steps:');
    expect(section).toContain('test "$API_DEPLOYED" = true');
    expect(section).toContain('test "$API_SOURCE_SHA" = "$GITHUB_SHA"');
    expect(section).toContain('test "$STREAM_SOURCE_SHA" = "$GITHUB_SHA"');
    expect(section.match(/working-directory: .*$/gm)).toEqual(['working-directory: e2e', 'working-directory: e2e']);
    expect(section).toMatch(/Qualify private listening[\s\S]*Enforce staging cold-load CWV[\s\S]*Observe closing private staging deployments[\s\S]*Upload redacted private journey trace[\s\S]*Record candidate admission receipt[\s\S]*Upload candidate admission receipt/);
    const cwv = section.split('      - name: Enforce staging cold-load CWV\n')[1]!.split('\n      - ')[0]!;
    expectCwvWarningOnly(cwv);
    expect(cwv).not.toMatch(/^        if:/m);
    const stream = jobSection(deployWorkflow, 'staging-stream');
    expect(stream).toContain('needs: [gate, staging-api]');
    expect(stream).toContain('test "$STREAM_DEPLOY_ENABLED" = true');
    expect(stream).toContain('test "$API_SOURCE_SHA" = "$GITHUB_SHA"');
    expect(stream).toContain('worker_tools.py install stream');
    expect(stream).toContain('staging_api_identity.py --stream-staging');
    expect(stream).toContain('test -s "$RUNNER_TEMP/staging-stream-identity.json"');
    expect(jobSection(deployWorkflow, 'gate')).toMatch(/echo '::error::The requested staging operation requires the deploy credential\.'\n +exit 1\n/);
    const deployStream = stream.split('      - name: Deploy stream to staging\n')[1]!.split('\n      - ')[0]!;
    expect(deployStream).toContain("PRIVATE_PLAYBACK_STAGING_ENABLED: ${{ needs.gate.outputs.private_trial_prepare == 'bootstrap' && 'true' || needs.gate.outputs.private_trial_prepare == 'restore' && 'false' || vars.PRIVATE_PLAYBACK_STAGING_ENABLED }}");
  });

  test('the locked staging comparison pins the caller across its deploys and restores on failure', () => {
    const comparison = readFileSync(new URL('private-staging-comparison.yml', workflowDir), 'utf8');
    expect(comparison).toMatch(/^concurrency:\n  group: deploy-staging-main\n  queue: max\n  cancel-in-progress: false$/m);
    expect(comparison.match(/private_trial_comparison_phase: (upload|all|app|serial)\n/g)).toEqual([
      'private_trial_comparison_phase: upload\n', 'private_trial_comparison_phase: all\n',
      'private_trial_comparison_phase: app\n', 'private_trial_comparison_phase: serial\n',
    ]);
    expect(jobSection(comparison, 'restore')).toContain("if: always() && github.run_attempt == 1 && needs.admit.result == 'success'");
    const step = jobSection(deployWorkflow, 'gate')
      .split('      - name: Admit phase of the locked private staging comparison\n')[1]!.split('\n      - ')[0]!;
    const body = step.split('        run: |\n')[1]!.replace(/^          /gm, '');
    const sha = 'a'.repeat(40);
    const base = {
      GITHUB_REPOSITORY: 'TogetherWeOwn/nntunev2', GITHUB_REF: 'refs/heads/main',
      GITHUB_REF_PROTECTED: 'true', GITHUB_WORKFLOW_SHA: sha, GITHUB_SHA: sha, GITHUB_RUN_ATTEMPT: '1',
      GITHUB_EVENT_NAME: 'workflow_dispatch',
      GITHUB_WORKFLOW_REF: 'TogetherWeOwn/nntunev2/.github/workflows/private-staging-comparison.yml@refs/heads/main',
      TRIAL_UPLOAD_ARM: '', PLAYBACK_ARM: '', JOURNEY_ARM: '', STREAM_ARM: '', OBSERVATION: '',
      KOFRA_BUCKET: 'nntune-staging', PHASE: 'app', IDENTITY_MODE: 'app',
    };
    expect(runShell(body, base)).toEqual({ status: 0, output: 'phase=app\n' });
    for (const override of [
      { GITHUB_EVENT_NAME: 'push' }, { GITHUB_WORKFLOW_REF: 'another-workflow' }, { GITHUB_RUN_ATTEMPT: '2' },
      { GITHUB_WORKFLOW_SHA: 'b'.repeat(40) }, { KOFRA_BUCKET: 'wrong-bucket' },
      { PLAYBACK_ARM: 'true' }, { PHASE: 'invalid' }, { IDENTITY_MODE: 'all' },
    ]) {
      expect(runShell(body, { ...base, ...override })).toEqual({ status: 1, output: '' });
    }
  });

  test('private trial preparation requires a fresh exact protected-main dispatch', () => {
    const gate = jobSection(deployWorkflow, 'gate');
    const step = gate.split('      - name: Admit private trial preparation on protected main\n')[1]?.split('\n      - ')[0];
    expect(step).toContain("github.event_name == 'workflow_dispatch'");
    expect(step).toContain('GH_TOKEN: ${{ github.token }}');
    const body = step!.split('        run: |\n')[1]!.replace(/^          /gm, '');
    const stub = `timeout() { printf '%s\\trefs/heads/main\\n' "$CURRENT_MAIN"; }\nexport -f timeout\n`;
    const script = stub + body;
    const sha = 'a'.repeat(40);
    const base = {
      GITHUB_REPOSITORY: 'TogetherWeOwn/nntunev2', GITHUB_REF: 'refs/heads/main',
      GITHUB_REF_PROTECTED: 'true', GITHUB_WORKFLOW_SHA: sha, GITHUB_SHA: sha, GITHUB_RUN_ATTEMPT: '1',
      GITHUB_WORKSPACE: fileURLToPath(new URL('../..', import.meta.url)),
      PREPARE_REF: sha, PREPARE_MODE: 'bootstrap', CURRENT_MAIN: sha, IDENTITY_MODE: 'off', CLEANUP_SCOPE: '',
      GH_TOKEN: 'fixture',
      TRIAL_UPLOAD_ARM: '', PLAYBACK_ARM: '', JOURNEY_ARM: '', STREAM_ARM: '', OBSERVATION: '',
    };
    expect(runShell(script, base, base.GITHUB_WORKSPACE)).toEqual({ status: 0, output: 'mode=bootstrap\n' });
    expect(runShell(script, { ...base, PREPARE_MODE: 'restore' }, base.GITHUB_WORKSPACE)).toEqual({ status: 0, output: 'mode=restore\n' });
    for (const override of [
      { GITHUB_REPOSITORY: 'fork/nntunev2' }, { GITHUB_REF: 'refs/heads/topic' }, { GITHUB_REF_PROTECTED: 'false' },
      { GITHUB_RUN_ATTEMPT: '2' }, { GITHUB_WORKFLOW_SHA: 'b'.repeat(40) }, { PREPARE_REF: 'a'.repeat(7) },
      { CURRENT_MAIN: 'b'.repeat(40) }, { PREPARE_MODE: 'off' }, { IDENTITY_MODE: 'app' }, { CLEANUP_SCOPE: 'scope' },
      { TRIAL_UPLOAD_ARM: 'true' }, { PLAYBACK_ARM: 'true' }, { JOURNEY_ARM: 'true' }, { STREAM_ARM: 'true' },
      { PREPARE_MODE: 'restore', OBSERVATION: 'selector' },
    ]) {
      expect(runShell(script, { ...base, ...override }, base.GITHUB_WORKSPACE).status, JSON.stringify(override)).toBe(1);
    }
    const trusted = "github.event_name == 'workflow_dispatch' && github.repository == 'TogetherWeOwn/nntunev2' && github.ref == 'refs/heads/main' && github.ref_protected && github.workflow_sha == github.sha && github.run_attempt == 1";
    const deployLanes = [
      ['staging-api', 'Deploy api to staging'], ['staging-stream', 'Deploy stream to staging'], ['staging-web', 'Deploy to staging'],
    ] as const;
    for (const [lane, deploy] of deployLanes) {
      const condition = jobIf(deployWorkflow, lane)!;
      const dispatch = condition.split(trusted + ' && ')[1];
      expect(dispatch?.replace(/^\(+/, '')).toMatch(/^needs\.gate\.outputs\.private_trial_prepare != ''/);
      const section = jobSection(deployWorkflow, lane);
      const recheckName = lane === 'staging-api' ? 'Recheck staging operation before API deploy' : 'Recheck private preparation before deploy';
      const recheck = section.split(`      - name: ${recheckName}\n`)[1]!;
      const [recheckStep, nextStep] = recheck.split('\n      - ');
      expect(nextStep).toMatch(new RegExp(`^name: ${deploy}\\n`));
      expect(recheckStep).toContain("if: needs.gate.outputs.private_trial_prepare != ''");
      const checkedShell = stub + recheckStep!.split('        run: |\n')[1]!.replace(/^          /gm, '');
      expect(runShell(checkedShell, base)).toEqual({ status: 0, output: '' });
      expect(runShell(checkedShell, { ...base, CURRENT_MAIN: 'b'.repeat(40) }).status).toBe(1);
      expect(runShell(checkedShell, { ...base, GITHUB_RUN_ATTEMPT: '2' })).toEqual({ status: 1, output: '' });
    }
  });

  test('only the evidenced staging steps run a wrangler deploy', () => {
    // staging-web deploys apps/web to staging and each backend lane deploys
    // its Worker to staging with BUILD_SHA (no preview lane exists). Any
    // additional wrangler deploy — action or raw `wrangler
    // deploy` CLI — is a backend-lane candidate until evidenced.
    assertDeployBody(jobsBody);
    expect(jobSection(deployWorkflow, 'staging-web')).toContain('command: deploy --env staging');
  });

  test('disarmed staging identity retries transient reads and fails closed on refusals', () => {
    const api = jobSection(deployWorkflow, 'staging-api');
    const step = api.split('      - name: Verify disarmed private trial database identities\n')[1]!.split('\n      - ')[0]!;
    const body = step.split('        run: |\n')[1]!.replace(/^          /gm, '');
    const shim = `
      RUNNER_TEMP=$(dirname "$GITHUB_OUTPUT")
      sleep() { :; }
      curl() {
        cat >/dev/null
        echo request >> "$GITHUB_OUTPUT"
        count=$(wc -l < "$GITHUB_OUTPUT")
        result=$(printf '%s' "$PROBE_RESULTS" | tr ' ' '\\n' | sed -n "\${count}p")
        case "$result" in
          curl-*) return "\${result#curl-}" ;;
          *) printf '%s' "$result" ;;
        esac
      }
      python3() { echo validate >> "$GITHUB_OUTPUT"; echo matched; }
    `;
    for (const [responses, status, requests, validations] of [
      ['curl-28 404 502 200', 0, 4, 1],
      ['curl-28 curl-28 curl-28 curl-28 curl-28 200', 1, 5, 0],
      ['429 429 429 429 429 200', 1, 5, 0],
      ['curl-63 200', 1, 1, 0],
      ['403 200', 1, 1, 0],
      ['503 200', 1, 1, 1],
    ] as const) {
      const result = runShell(shim + body, {
        ...dummyPair, API_IDENTITY: 'pinned', PRIVATE_TRIAL_IDENTITY_MODE: 'app',
        PRIVATE_TRIAL_IDENTITY_TOKEN: 'synthetic', PROBE_RESULTS: responses,
      });
      expect(result.status, responses).toBe(status);
      expect(result.output.match(/^request$/gm) ?? [], responses).toHaveLength(requests);
      expect(result.output.match(/^validate$/gm) ?? [], responses).toHaveLength(validations);
      expect(result.output.includes('matched'), responses).toBe(status === 0);
    }
  });

  test('no workers/ path or production-environment deploy step outside the evidenced backend lanes', () => {
    assertNoBackendPath(jobsBody);
  });

  test('staging-api lane carries BUILD_SHA + hyperdrive gate evidence', () => {
    assertStagingApi(jobsBody);
  });

  test('staging-mb lane carries BUILD_SHA + parity + observability evidence', () => {
    assertStagingMb(jobsBody);
  });

  test('staging-ingest lane carries BUILD_SHA + consumer + MB_API evidence', () => {
    assertStagingIngest(jobsBody);
  });

  test('staging hostname is one source of truth across config, routes and the api lane', () => {
    // config/staging.json is canonical: the RP pair, the web Worker's
    // staging catch-all, and the api lane's route derivation must all
    // name the same host, or passkeys (RP ID) and serving routes drift
    // apart silently. The repo variable value itself is set server-side
    // to the canonical host and enforced at deploy time by the api
    // lane's exact-host assertion; here we pin the derivation spelling
    // and cross-check that assertion's literal against the canonical host.
    const staging = JSON.parse(
      readFileSync(new URL('../../config/staging.json', import.meta.url), 'utf8'),
    ) as Record<string, string>;
    const prod = JSON.parse(
      readFileSync(new URL('../../config/prod.json', import.meta.url), 'utf8'),
    ) as Record<string, string>;
    const rpId = staging['auth.rp_id'];
    expect(rpId).toBe('staging.nntune.com');
    expect(staging['auth.rp_origin']).toBe(`https://${rpId}`);
    expect(prod['auth.rp_id']).toBe('nntune.com');
    expect(prod['auth.rp_origin']).toBe('https://nntune.com');
    const webWrangler = readFileSync(
      new URL('../../apps/web/wrangler.toml', import.meta.url),
      'utf8',
    );
    assertWebStagingCatchAll(webWrangler, rpId!);
    expect(jobsBody).toContain('pattern = "${API_RP_ID_STAGING}/v1/*"');
    expect(jobsBody).toContain('pattern = "${API_RP_ID_STAGING}/api/test-codes"');
    expect(jobsBody).toContain('pattern = "${API_RP_ID_STAGING}/api/test-accounts"');
    expect(jobsBody).toContain('pattern = "${API_RP_ID_STAGING}/healthz"');
    // The deploy-time exact-host literal must equal the canonical host:
    // config/staging.json stays the single source even though the
    // workflow enforces the value where the server-side var is read.
    const rpIdAssertion = jobsBody.match(/^[ \t]*assert rp_id == "([^"]+)", \\$/m);
    expect(rpIdAssertion?.[1]).toBe(rpId);
  });

  test('commented web catch-all trips the staging route pin', () => {
    // The single-source pin above reads the live file through
    // assertWebStagingCatchAll; the same helper must reject a commented
    // route, where the pattern text still appears in the file (the
    // bare-substring trap that held the suite green before anchoring).
    const staging = JSON.parse(
      readFileSync(new URL('../../config/staging.json', import.meta.url), 'utf8'),
    ) as Record<string, string>;
    const webWrangler = readFileSync(
      new URL('../../apps/web/wrangler.toml', import.meta.url),
      'utf8',
    );
    const commentedRouteMutant = webWrangler.replace(
      'pattern = "staging.nntune.com/*"',
      '# pattern = "staging.nntune.com/*"',
    );
    expect(commentedRouteMutant).not.toBe(webWrangler);
    expect(() =>
      assertWebStagingCatchAll(commentedRouteMutant, staging['auth.rp_id']!),
    ).toThrow();
  });

  test('superseded v2-staging hostname is gone from live config', () => {
    // The old staging hostname survives only as the DNS deletion pointer
    // in docs/ops.md (removed once the host confirms deletion); every
    // live config surface must name the new host. Resource names such as
    // `nntunev2-staging` (Hyperdrive configs, KV namespaces) are not the
    // hostname and are out of scope — the match requires the dot.
    const renamed = [
      '../../config/staging.json',
      '../../config/fixtures/drift-type-mismatch.json',
      '../../config/fixtures/drift-extra-key.json',
      '../../config/fixtures/match-prod.json',
      '../../config/fixtures/drift-missing-key.json',
      '../../crates/nntune-config/src/lib.rs',
      '../../crates/nntune-config/tests/error_display.rs',
      '../../apps/web/wrangler.toml',
      '../../workers/api/wrangler.toml.example',
    ];
    for (const file of renamed) {
      const text = readFileSync(new URL(file, import.meta.url), 'utf8');
      expect(text, `${file} must not reference the superseded staging host`).not.toContain(
        'v2-staging.nntune.com',
      );
    }
    expect(jobsBody, 'deploy.yml must not reference the superseded staging host').not.toContain(
      'v2-staging.nntune.com',
    );
  });

  test('synthetic backend-deploy mutants trip the pins above', () => {
    // Regression proof for the shared guard: each mutant models an
    // unauthorized backend lane and must throw the same helpers the real
    // pins call (not a restated copy of the expectations).
    const workerJob =
      '\n  deploy-api-worker:\n    runs-on: ubuntu-latest\n    defaults:\n      run:\n        working-directory: workers/api\n    steps:\n      - run: wrangler deploy --env staging\n';
    const workerMutant = `${jobsBody}${workerJob}`;
    const prodMutant = `${jobsBody}\n      - run: wrangler deploy --env production\n`;
    // Reintroduced preview lane running a bare `command: deploy`: no --env,
    // no `wrangler deploy` string, no workers/ or production marker — only
    // the exact command pin catches it, and it would deploy the production
    // worker name.
    const bareDeployMutant =
      `${jobsBody}\n  preview-web:\n    runs-on: ubuntu-latest\n    steps:\n      - uses: cloudflare/wrangler-action@953926a2e2182532811c01a25e53647d93bf07c0 # v4.1.3\n        with:\n          command: deploy\n`;
    // Multiline raw-CLI deploy: `wrangler \` + newline + `deploy` evades a
    // contiguous `wrangler deploy` substring check but still deploys.
    const multilineMutant = `${jobsBody}\n      - run: pnpm exec wrangler \\\n        deploy --env staging\n`;
    // Version-pinned raw-CLI deploy (the workflow's own WRANGLER_VERSION
    // spelling): `@<ver>` sits between the tokens, so a
    // `wrangler\s+deploy` check misses it.
    const versionPinnedMutant = `${jobsBody}\n      - run: npx wrangler@\${{ env.WRANGLER_VERSION }} deploy\n`;
    // Flag-first raw-CLI deploy: a flag before the subcommand evades a
    // `wrangler deploy` adjacency check.
    const flagFirstMutant = `${jobsBody}\n      - run: pnpm exec wrangler --config wrangler.toml deploy\n`;
    // A gate pointed at the production environment would resolve its secrets
    // and protection rules.
    const envMappingMutant = jobsBody.replace(
      '      name: staging\n      deployment: false',
      '      name: production\n      deployment: false',
    );
    // Dropped staging environment mapping on exactly one lane: that lane's
    // deployment record would land unscoped instead of in `staging`. The
    // block appears exactly five times; split it so each mutant drops one
    // lane's copy.
    const envParts = jobsBody.split(stagingEnvBlock);
    expect(envParts, 'staging env block must appear exactly five times').toHaveLength(6);
    const noWebStagingEnvMutant = envParts[0] + envParts.slice(1).join(stagingEnvBlock);
    const noApiStagingEnvMutant =
      envParts.slice(0, 2).join(stagingEnvBlock) + envParts.slice(2).join(stagingEnvBlock);
    const noMbStagingEnvMutant =
      envParts.slice(0, 3).join(stagingEnvBlock) + envParts.slice(3).join(stagingEnvBlock);
    const noIngestStagingEnvMutant =
      envParts.slice(0, 4).join(stagingEnvBlock) + envParts.slice(4).join(stagingEnvBlock);
    const noStreamStagingEnvMutant = envParts.slice(0, 5).join(stagingEnvBlock) + envParts[5];
    // Quoted production environment value.
    const quotedEnvMutant = `${jobsBody}\n    environment: "production"\n`;
    // CI-only gate bypass in the api lane: the Hyperdrive cache-disabled
    // gate must never pass --allow-skip in a real deploy.
    const allowSkipMutant = jobsBody.replace(
      './check_hyperdrive_cache.sh --config-id "$HYPERDRIVE_ID_STAGING"',
      './check_hyperdrive_cache.sh --config-id "$HYPERDRIVE_ID_STAGING" --allow-skip',
    );
    // Api lane without the public BUILD_SHA var: records would render
    // "unknown" instead of the deploy SHA.
    const noBuildShaMutant = jobsBody.replace(' --var BUILD_SHA:${{ needs.gate.outputs.staging_sha }}', '');
    // Api lane without the generated-config parity pin: a mis-set
    // HYPERDRIVE_ID_STAGING (e.g. the prod value) deploys staging against
    // the wrong database with no CI failure.
    const noParityMutant = jobsBody.replace(
      'HYPERDRIVE_ID_STAGING must equal the api staging inventory id',
      'HYPERDRIVE_ID_STAGING looks fine',
    );
    // Mb lane without the generated-config parity pin: a mis-set
    // HYPERDRIVE_ID_MB (e.g. the prod value) deploys staging against the
    // wrong database with no CI failure.
    const noMbParityMutant = mbStagingConfig.replace(
      'HYPERDRIVE_ID_MB must equal the mb MB_DB staging inventory id',
      'HYPERDRIVE_ID_MB looks fine',
    );
    // Ingest lane without the generated-config parity pin: a mis-set
    // HYPERDRIVE_ID_STAGING deploys staging against the wrong database.
    const noIngestParityMutant = jobsBody.replace(
      'HYPERDRIVE_ID_STAGING must equal the ingest LIBRARY_DB staging inventory id',
      'HYPERDRIVE_ID_STAGING looks fine',
    );
    // Mb lane without the public BUILD_SHA var: records would render
    // "unknown" instead of the deploy SHA.
    const noMbBuildShaMutant = jobsBody.replace(
      'workingDirectory: workers/mb\n          command: deploy --env staging --var BUILD_SHA:${{ github.sha }}',
      'workingDirectory: workers/mb\n          command: deploy --env staging',
    );
    // Ingest lane without the public BUILD_SHA var.
    const noIngestBuildShaMutant = jobsBody.replace(
      'workingDirectory: workers/ingest\n          command: deploy --env staging --var BUILD_SHA:${{ github.sha }}',
      'workingDirectory: workers/ingest\n          command: deploy --env staging',
    );
    // Ingest lane racing ahead of its MB_API target: without the
    // staging-mb ordering the deploy can fail on the missing service
    // binding (Cloudflare rejects deploys whose target does not exist).
    const ingestUnorderedMutant = jobsBody.replace('needs: [gate, staging-mb]', 'needs: [gate]');
    // Ingest lane whose deploy gates only on the shared HYPERDRIVE_ID_STAGING
    // var: with the api lane's variable wired, the next main push would
    // deploy a live consumer before search intake closes. The enable gate
    // must be ingest-specific and disabled by default.
    const ingestNoEnableGateMutant = jobsBody.replace(
      jobSection(jobsBody, 'staging-ingest'),
      jobSection(jobsBody, 'staging-ingest')
        .split("steps.config.outputs.enabled == 'true'")
        .join("steps.config.outputs.configured == 'true'"),
    );
    // Ingest lane that deploys whenever its own config is set, even when
    // staging-mb skipped: the MB_API service target does not exist yet and
    // the deploy fails instead of skipping with a notice.
    const ingestNoMbDeployedMutant = jobsBody.replace(
      " && needs.staging-mb.outputs.deployed == 'true'",
      '',
    );
    // Ingest lane whose generated consumer drops the DLQ: a poisoned job
    // would burn its retry budget instead of quarantining.
    const ingestNoDlqMutant = jobsBody.replace(
      '          dead_letter_queue = "{dlq}"\n',
      '',
    );
    // Mb lane whose generated config renames the top-level worker: the
    // parity-shape name must stay exact, and the single allowed
    // `production` must stay exactly one.
    const mbRenamedMutant = mbStagingConfig.replace(
      'name = "nntune-mb-production"',
      'name = "nntune-mb"',
    );
    // Ingest lane whose generated config names a missing service target:
    // NNTP_POOL does not exist yet, so the deploy would fail.
    const ingestNntpMutant = jobsBody.replace(
      'binding = "INGEST_SCRATCH"',
      'binding = "NNTP_POOL"\n          service = "nntune-nntp"\n\n          [[env.staging.r2_buckets]]\n          binding = "INGEST_SCRATCH"',
    );
    // Mb lane whose generated config disables observability: the Worker
    // deploys with observability=null and persists no Workers Logs.
    // (Section-scoped: the api lane carries the identical block first.)
    const noMbObservabilityMutant = mbStagingConfig.replace('enabled = true', 'enabled = false');
    // Ingest lane whose generated config zeroes head sampling: the Worker
    // keeps the block but persists no records, so the build_sha evidence
    // is unread. (Section-scoped: the api lane carries the line first.)
    const ingestZeroSamplingMutant = jobsBody.replace(
      jobSection(jobsBody, 'staging-ingest'),
      jobSection(jobsBody, 'staging-ingest').replace(
        'head_sampling_rate = 1.0',
        'head_sampling_rate = 0',
      ),
    );
    // Api lane whose generated config drops the observability block: the
    // Worker deploys with observability=null and persists no Workers Logs.
    const noObservabilityMutant = jobsBody.replace('enabled = true', 'enabled = false');
    // Api lane whose generated config zeroes head sampling: the Worker keeps
    // the block but persists no records, so the build_sha evidence is unread.
    const zeroSamplingMutant = jobsBody.replace('head_sampling_rate = 1.0', 'head_sampling_rate = 0');
    // Api lane whose generated config drops the sampling line: the default
    // rate applies instead of the evidenced full sampling.
    const droppedSamplingMutant = jobsBody.replace('          head_sampling_rate = 1.0\n', '');
    // Api lane whose generated config comments out the observability header:
    // the TOML then defines no env.staging.observability table at all (the
    // two keys fall into env.staging.vars), and an unanchored pin would keep
    // matching the bracket text inside the comment.
    const commentedHeaderMutant = jobsBody.replace(
      '          [env.staging.observability]\n',
      '          # [env.staging.observability]\n',
    );
    // Generated staging vars mutants: dropping any one of the four public
    // vars lines must trip the pin above.
    const droppedRpIdMutant = jobsBody.replace('          RP_ID = "${API_RP_ID_STAGING}"\n', '');
    const droppedRpOriginMutant = jobsBody.replace(
      '          RP_ORIGIN = "${API_RP_ORIGIN_STAGING}"\n',
      '',
    );
    const droppedSessionTtlMutant = jobsBody.replace('          SESSION_TTL_SECS = "86400"\n', '');
    // Staging QA seam flag dropped: both seams answer 404 and every
    // minted-account journey spec fails on the seam.
    const droppedQaSeamFlagMutant = jobsBody.replace('          QA_CODE_SEAM = "1"\n', '');
    const droppedCachingDisabledMutant = jobsBody.replace(
      '          HYPERDRIVE_CACHING_DISABLED = "1"\n',
      '',
    );
    // Semantic vars mutants: each line stays present, so only the exact
    // literal / repo-var name / header anchor in the pin catches them — a
    // pin broadened to a generic quoted value or RP name, or one missing
    // its header anchor, would keep rejecting the drop mutants above yet
    // accept these.
    // Shorter session TTL literal than the evidenced one day.
    const shortSessionTtlMutant = jobsBody.replace(
      '          SESSION_TTL_SECS = "86400"\n',
      '          SESSION_TTL_SECS = "3600"\n',
    );
    // Cache-disabled attestation flipped off: the Worker would serve with
    // Hyperdrive caching enabled against the evidenced disabled posture.
    const cachingNotDisabledMutant = jobsBody.replace(
      '          HYPERDRIVE_CACHING_DISABLED = "1"\n',
      '          HYPERDRIVE_CACHING_DISABLED = "0"\n',
    );
    // RP_ID wired to the origin repo var (and the converse for RP_ORIGIN):
    // each exact repo-var name is protected independently.
    const rpIdSwappedMutant = jobsBody.replace(
      '          RP_ID = "${API_RP_ID_STAGING}"\n',
      '          RP_ID = "${API_RP_ORIGIN_STAGING}"\n',
    );
    const rpOriginSwappedMutant = jobsBody.replace(
      '          RP_ORIGIN = "${API_RP_ORIGIN_STAGING}"\n',
      '          RP_ORIGIN = "${API_RP_ID_STAGING}"\n',
    );
    // Commented vars header: the TOML then defines no env.staging.vars
    // table at all, and an unanchored pin would keep matching the bracket
    // text inside the comment.
    const commentedVarsHeaderMutant = jobsBody.replace(
      '          [env.staging.vars]\n',
      '          # [env.staging.vars]\n',
    );
    // Api lane whose generated config drops the /v1/* route: credentialed
    // API calls would fall through to the web catch-all and 404.
    const droppedV1RouteMutant = jobsBody.replace(
      '          pattern = "${API_RP_ID_STAGING}/v1/*"\n',
      '',
    );
    // Api lane whose generated config drops the QA seam route: the
    // staging-only /api/test-codes retrieval would fall through to web.
    const droppedSeamRouteMutant = jobsBody.replace(
      '          pattern = "${API_RP_ID_STAGING}/api/test-codes"\n',
      '',
    );
    // Same for the mint seam: POST /api/test-accounts would fall through
    // to web and every minted-account journey spec would 404.
    const droppedMintSeamRouteMutant = jobsBody.replace(
      '          pattern = "${API_RP_ID_STAGING}/api/test-accounts"\n',
      '',
    );
    // Api lane whose generated config comments out a routes header: the
    // TOML then defines no routes table at all (the keys fall into
    // env.staging.vars), and an unanchored pin would keep matching the
    // bracket text inside the comment.
    const commentedRoutesHeaderMutant = jobsBody.replace(
      '          [[env.staging.routes]]\n',
      '          # [[env.staging.routes]]\n',
    );
    // Api lane whose route host derives from the origin repo var: the
    // pattern would carry a full https:// URL instead of a bare host.
    const routeHostSwappedMutant = jobsBody.replace(
      '          pattern = "${API_RP_ID_STAGING}/v1/*"\n',
      '          pattern = "${API_RP_ORIGIN_STAGING}/v1/*"\n',
    );
    // Api lane whose generated config drops the /healthz route: the api
    // liveness probe would fall through to the web catch-all and 404
    // (the web app serves /api/health, not /healthz).
    const droppedHealthzRouteMutant = jobsBody.replace(
      '          pattern = "${API_RP_ID_STAGING}/healthz"\n',
      '',
    );
    // Api lane whose bare-hostname guard keeps its message but weakens
    // the regex to a non-empty check: a hostile rp_id (e.g. with a
    // trailing quote) would interpolate into the generated TOML.
    const weakenedRegexMutant = jobsBody.replace(
      'assert re.fullmatch(r"[a-z0-9](?:[a-z0-9.-]*[a-z0-9])?", rp_id or ""), \\',
      'assert (rp_id or "") != "", \\',
    );
    // Api lane whose exact-host guard keeps its message but accepts any
    // non-empty var: a stale repo var (e.g. the superseded staging
    // host) would silently split the api routes onto the old host.
    const weakenedExactHostMutant = jobsBody.replace(
      'assert rp_id == "staging.nntune.com", \\',
      'assert rp_id != "", \\',
    );

    for (const mutant of [
      workerMutant,
      prodMutant,
      bareDeployMutant,
      multilineMutant,
      versionPinnedMutant,
      flagFirstMutant,
      envMappingMutant,
      quotedEnvMutant,
      noWebStagingEnvMutant,
      noApiStagingEnvMutant,
      noMbStagingEnvMutant,
      noIngestStagingEnvMutant,
      noStreamStagingEnvMutant,
      allowSkipMutant,
      noBuildShaMutant,
      noParityMutant,
      noIngestParityMutant,
      noMbBuildShaMutant,
      noIngestBuildShaMutant,
      ingestUnorderedMutant,
      ingestNoEnableGateMutant,
      ingestNoMbDeployedMutant,
      ingestNoDlqMutant,
      ingestNntpMutant,
      ingestZeroSamplingMutant,
      noObservabilityMutant,
      zeroSamplingMutant,
      droppedSamplingMutant,
      commentedHeaderMutant,
      droppedRpIdMutant,
      droppedRpOriginMutant,
      droppedSessionTtlMutant,
      droppedCachingDisabledMutant,
      droppedQaSeamFlagMutant,
      shortSessionTtlMutant,
      cachingNotDisabledMutant,
      rpIdSwappedMutant,
      rpOriginSwappedMutant,
      commentedVarsHeaderMutant,
      droppedV1RouteMutant,
      droppedSeamRouteMutant,
      droppedMintSeamRouteMutant,
      commentedRoutesHeaderMutant,
      routeHostSwappedMutant,
      droppedHealthzRouteMutant,
      weakenedRegexMutant,
      weakenedExactHostMutant,
    ]) {
      expect(mutant, 'mutation must change the workflow').not.toBe(jobsBody);
      expect(() => assertDeployGuard(mutant), 'mutant must violate the deploy guard').toThrow();
    }
    // Targeted evidence for which pin each mutant trips.
    expect(() => assertJobSet(workerMutant)).toThrow();
    expect(() => assertDeployBody(workerMutant)).toThrow();
    expect(() => assertNoBackendPath(workerMutant)).toThrow();
    expect(() => assertDeployBody(prodMutant)).toThrow();
    expect(() => assertNoBackendPath(prodMutant)).toThrow();
    expect(() => assertDeployBody(bareDeployMutant)).toThrow();
    expect(() => assertDeployBody(multilineMutant)).toThrow();
    expect(() => assertDeployBody(versionPinnedMutant)).toThrow();
    expect(() => assertDeployBody(flagFirstMutant)).toThrow();
    expect(() => assertNoBackendPath(envMappingMutant)).toThrow();
    expect(() => assertNoBackendPath(quotedEnvMutant)).toThrow();
    expect(() => assertDeployBody(noWebStagingEnvMutant)).toThrow();
    expect(() => assertDeployBody(noApiStagingEnvMutant)).toThrow();
    expect(() => assertStagingApi(noApiStagingEnvMutant)).toThrow();
    expect(() => assertDeployBody(noMbStagingEnvMutant)).toThrow();
    expect(() => assertStagingMb(noMbStagingEnvMutant)).toThrow();
    expect(() => assertDeployBody(noIngestStagingEnvMutant)).toThrow();
    expect(() => assertStagingIngest(noIngestStagingEnvMutant)).toThrow();
    expect(noMbParityMutant).not.toBe(mbStagingConfig);
    expect(() => assertStagingMb(jobsBody, noMbParityMutant)).toThrow();
    expect(() => assertStagingIngest(noIngestParityMutant)).toThrow();
    expect(() => assertDeployBody(noMbBuildShaMutant)).toThrow();
    expect(() => assertStagingMb(noMbBuildShaMutant)).toThrow();
    expect(() => assertDeployBody(noIngestBuildShaMutant)).toThrow();
    expect(() => assertStagingIngest(noIngestBuildShaMutant)).toThrow();
    expect(() => assertStagingIngest(ingestNoEnableGateMutant)).toThrow();
    expect(() => assertStagingIngest(ingestNoMbDeployedMutant)).toThrow();
    expect(() => assertStagingIngest(ingestUnorderedMutant)).toThrow();
    expect(() => assertStagingIngest(ingestNoDlqMutant)).toThrow();
    expect(mbRenamedMutant).not.toBe(mbStagingConfig);
    expect(() => assertNoBackendPath(jobsBody, mbRenamedMutant)).toThrow();
    expect(() => assertStagingIngest(ingestNntpMutant)).toThrow();
    expect(noMbObservabilityMutant).not.toBe(mbStagingConfig);
    expect(() => assertStagingMb(jobsBody, noMbObservabilityMutant)).toThrow();
    expect(() => assertStagingIngest(ingestZeroSamplingMutant)).toThrow();
    expect(() => assertStagingApi(allowSkipMutant)).toThrow();
    expect(() => assertStagingApi(noBuildShaMutant)).toThrow();
    expect(() => assertDeployBody(noBuildShaMutant)).toThrow();
    expect(() => assertStagingApi(noParityMutant)).toThrow();
    expect(() => assertStagingApi(noObservabilityMutant)).toThrow();
    expect(() => assertStagingApi(zeroSamplingMutant)).toThrow();
    expect(() => assertStagingApi(droppedSamplingMutant)).toThrow();
    expect(() => assertStagingApi(commentedHeaderMutant)).toThrow();
    expect(() => assertStagingApi(droppedRpIdMutant)).toThrow();
    expect(() => assertStagingApi(droppedRpOriginMutant)).toThrow();
    expect(() => assertStagingApi(droppedSessionTtlMutant)).toThrow();
    expect(() => assertStagingApi(droppedCachingDisabledMutant)).toThrow();
    expect(() => assertStagingApi(droppedQaSeamFlagMutant)).toThrow();
    expect(() => assertStagingApi(shortSessionTtlMutant)).toThrow();
    expect(() => assertStagingApi(cachingNotDisabledMutant)).toThrow();
    expect(() => assertStagingApi(rpIdSwappedMutant)).toThrow();
    expect(() => assertStagingApi(rpOriginSwappedMutant)).toThrow();
    expect(() => assertStagingApi(commentedVarsHeaderMutant)).toThrow();
    expect(() => assertStagingApi(droppedV1RouteMutant)).toThrow();
    expect(() => assertStagingApi(droppedSeamRouteMutant)).toThrow();
    expect(() => assertStagingApi(droppedMintSeamRouteMutant)).toThrow();
    expect(() => assertStagingApi(commentedRoutesHeaderMutant)).toThrow();
    expect(() => assertStagingApi(routeHostSwappedMutant)).toThrow();
    expect(() => assertStagingApi(droppedHealthzRouteMutant)).toThrow();
    expect(() => assertStagingApi(weakenedRegexMutant)).toThrow();
    expect(() => assertStagingApi(weakenedExactHostMutant)).toThrow();
  });
});

test.describe('deployed-build identity wiring (static pin)', () => {
  // Same-build evidence: the full journey proves the serving build is the
  // promoted one by comparing GET /api/build with the promotion SHA from the
  // deploy run — never a source checkout. These pins keep the
  // chain (deploy expected_sha -> e2e-staging input -> EXPECTED_BUILD_SHA env
  // -> build-identity spec) honest offline.
  test('e2e-staging declares the expected_sha promotion input', () => {
    expect(stagingWorkflow).toContain('expected_sha:');
    expect(stagingWorkflow).toContain('Promotion SHA from deploy.yml.');
  });

  test('staging selects the admitted source and the journey checks its deployed SHA', () => {
    const section = jobSection(deployWorkflow, 'post-deploy-e2e');
    expect(jobSection(deployWorkflow, 'gate')).toContain('staging_sha: ${{ steps.release.outputs.sha || github.sha }}');
    for (const job of ['staging-web-build', 'staging-web', 'staging-api']) {
      expect(jobSection(deployWorkflow, job)).toContain('ref: ${{ github.sha }}');
    }
    expect(jobSection(deployWorkflow, 'staging-web-build')).toContain('git switch --detach "$RELEASE_SHA"');
    for (const job of ['staging-web', 'staging-api']) {
      expect(jobSection(deployWorkflow, job)).toContain('*checkout-held-release');
    }
    expect(jobSection(deployWorkflow, 'staging-web-build')).toContain('BUILD_SHA: ${{ needs.gate.outputs.staging_sha }}');
    expect(section).toContain('expected_sha: ${{ needs.gate.outputs.staging_sha }}');
    expect(jobSection(stagingWorkflow, 'e2e'))
      .toContain('ref: ${{ github.sha }}');
    // The same-run api outcome reaches the build-identity verdict, so an
    // unconfigured api lane is reported as not redeployed, never held to head.
    expect(section).toContain('api_deploy_outcome: ${{ needs.staging-api.outputs.outcome }}');
    expect(stagingWorkflow).toContain('API_DEPLOY_OUTCOME: ${{ inputs.api_deploy_outcome }}');
    expect(section).not.toContain('rev-parse');
  });

  test('the journey takes the headless arm the same-run API deployed, never the repo variable', () => {
    const api = jobSection(deployWorkflow, 'staging-api');
    // Unknown (empty) unless this run deployed the API.
    expect(api).toContain(
      "headless_playback: ${{ steps.deployment.outputs.deployed == 'true' && steps.headless.outputs.armed || '' }}",
    );
    const record = (api.split('      - name: Record headless playback arm\n')[1] ?? '').split('\n      - name: ')[0];
    expect(record).toContain('id: headless');
    expect(record).toContain('working-directory: workers/api');
    expect(record).toContain(`grep -Eq '^[[:space:]]*HEADLESS_PLAYBACK = "1"[[:space:]]*$' wrangler.toml`);
    expect(api.indexOf('- name: Record headless playback arm')).toBeGreaterThan(
      api.indexOf('- name: Generate staging wrangler.toml'),
    );
    expect(jobSection(deployWorkflow, 'post-deploy-e2e')).toContain(
      'api_headless_playback: ${{ needs.staging-api.outputs.headless_playback }}',
    );
    const journey = jobSection(stagingWorkflow, 'e2e');
    expect(journey).toContain('API_HEADLESS_PLAYBACK: ${{ inputs.api_headless_playback }}');
    expect(journey).not.toContain('vars.HEADLESS_PLAYBACK_STAGING_ENABLED');
  });

  test('the e2e job exposes EXPECTED_BUILD_SHA from inputs.expected_sha', () => {
    const section = jobSection(stagingWorkflow, 'e2e');
    expect(section).toContain('EXPECTED_BUILD_SHA: ${{ inputs.expected_sha }}');
  });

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
    // Never a source checkout: the helper reads the run-provided env and
    // performs pure string comparison — no shell-out to git, no checkout read.
    // It never gates on staging itself (skip ownership stays with the spec).
    expect(helper).not.toContain('child_process');
    expect(helper).not.toContain('spawnSync');
    expect(helper).not.toContain('execSync');
    expect(helper).not.toContain('process.env.STAGING_BASE_URL');
    expect(helper).not.toContain('stagingBaseUrl(');
  });

  test('build-identity legs compare the serving build with the promotion SHA via the shared live helper', () => {
    // One-shot reads cannot bind a ~30 min journey: the opening leg proves
    // the deploy delivered the promoted build before the journey and the
    // closing leg re-reads after every other spec. Both route through one
    // shared helper so the two reads cannot drift apart.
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
    // The helper performs pure verdict throws, never a source checkout.
    expect(helper).not.toContain('rev-parse');
    expect(helper).not.toContain('child_process');

    const opener = readFileSync(
      new URL('../tests/build-identity.spec.ts', import.meta.url),
      'utf8',
    );
    expect(opener).toContain(
      'deployed build matches the promotion SHA (exact-head staging evidence)',
    );
    // Fail-closed: unknown and mismatch paths are pinned in the offline
    // describe of the same file (not restated here).
    expect(opener).toContain("'unknown'");
    // Pre-deploy skip is in-test on STAGING_BASE_URL only — no file-level
    // skip, so the offline verdict pins still run via test:unit.
    expect(opener).toContain('STAGING_BASE_URL not configured (pre-deploy)');
    expect(opener).not.toMatch(/^test\.skip\(\s*\n?\s*!process\.env\.STAGING_BASE_URL/m);

    const closer = readFileSync(
      new URL('../tests/zz-build-identity-final.spec.ts', import.meta.url),
      'utf8',
    );
    expect(closer).toContain(
      'deployed build still matches the promotion SHA at journey end (superseded-deploy guard)',
    );
    // A mid-journey deploy voids the evidence: the closing leg names the
    // supersession instead of reporting a bare mismatch.
    expect(closer).toContain('superseded by a newer deploy');
    expect(closer).toContain('STAGING_BASE_URL not configured (pre-deploy)');
    expect(closer).not.toMatch(/^test\.skip\(\s*\n?\s*!process\.env\.STAGING_BASE_URL/m);
  });

  test('closing identity check runs last under the serial config', () => {
    // Playwright runs test files alphabetically with a single worker and no
    // parallelism, so the `zz-` prefix sorts the closing read after every
    // other spec. Pin the config and the sort position so a future
    // parallelization or rename cannot silently move the guard mid-journey.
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
    // No checked-in NZB fixtures (TWO-1169): the retired two-track offline
    // spec is gone, and the provider-budget offline pins run in its place.
    expect(pkg.scripts['test:unit']).not.toContain('two-track-fixture');
    expect(pkg.scripts['test:unit']).toContain('tests/provider-budget.spec.ts');
  });
});

// Journey evidence gate: an all-skipped Playwright run still exits 0, so
// without this gate "staging passed" could mean "nothing ran". The e2e job
// parses the junit artifact and fails closed on zero/empty/all-skipped
// evidence, on skips above (or outside) the documented allow-list, and on a
// configured run missing the QA seam token — while publishing ran / skipped /
// failed counts to the job summary. The tests below execute the exact
// checked-in script (not a copy of its logic) against synthetic junit
// fixtures. Only dummy inputs enter the child; no ambient credentials leak in
// (the child environment is fully specified, never inherited).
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
  test('journey job runs the evidence gate after a passing or failing journey', () => {
    const section = jobSection(stagingWorkflow, 'e2e');
    const gateAt = section.indexOf('Enforce journey evidence gate');
    expect(gateAt, 'e2e job must carry the evidence gate step').toBeGreaterThan(-1);
    const runAt = section.indexOf('run: npm run e2e:staging');
    expect(runAt, 'e2e job must still run the full journey').toBeGreaterThan(-1);
    expect(gateAt, 'gate must run after the full journey').toBeGreaterThan(runAt);
    const nextStep = section.indexOf('\n      - name:', gateAt + 1);
    const stepBlock = section.slice(gateAt, nextStep === -1 ? undefined : nextStep);
    expect(stepBlock).toContain("\n        if: ${{ !cancelled() && (steps.journey.outcome == 'success' || steps.journey.outcome == 'failure') }}\n");
    expect(stepBlock).toContain('node scripts/enforce-journey-evidence.mjs');
    expect(stepBlock).toContain(`MAX_ALLOWED_SKIPS: '12'`);
    expect(stepBlock).toContain(`REQUIRE_QA_AUTH_TOKEN: 'true'`);
    expect(stepBlock).toContain('SHARED_CATALOGUE_PUBLISHED: ${{ vars.SHARED_CATALOGUE_PUBLISHED }}');
    // The secret-held real-NZB staging leg is retired (CC0-only fixture
    // rule): no prepare step feeds the gate a mode anymore. The standard
    // budget includes the shared-catalogue park, which ends at publication.
    expect(stepBlock).not.toContain('REAL_NZB_MODE');
    expect(stepBlock).not.toContain('steps.real-nzb');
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

  // Real-NZB mode (REAL_NZB_MODE=true): dormant since the secret-held
  // real-NZB staging leg retired under the CC0-only fixture rule — no
  // workflow sets it. When live, the secret-held RAR set fed no completable
  // ingest (no RAR read in the pipeline) and hence no streamable track
  // until RAR read lands, so ingest completion, reload and the
  // decoded-audio legs skipped by name under a fixed extended allow-list
  // that budgeted the run instead of MAX_ALLOWED_SKIPS. The provider 430
  // control is never allow-listed: it must run. The user-NZB legs are
  // parked in standard mode too (TWO-1635) — the RAR-set entries below
  // double as their mode-specific reason while the standard entries carry
  // the retirement reason.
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

  // TWO-1635 parked legs (user NZB ingest retired): the ten standard-mode
  // allow-list entries — the same titles as the RAR-set list above, since
  // the capped-stream leg parks in standard mode too now that the
  // secret-held real-NZB staging leg is retired (CC0-only fixture rule).
  const PARKED_SKIP_CASES: Array<[string, string]> = [...REAL_NZB_SKIP_CASES];

  // The ten parked skips plus one duplicate: eleven attributed skips and
  // one consume-once overflow, for the over-budget proofs below.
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
    // Every title is standard-allow-listed since the capped leg parked,
    // so only the count budget (harness default 10 < 11 skips) fails it.
    const result = runGateScript(realNzbXml());
    expect(result.status).not.toBe(0);
    expect(result.output).toContain('above the allow-list budget');
  });

  test('standard mode passes the legacy parked-leg evidence at a budget of 11', () => {
    // The retired-real-NZB staging shape: one live journey, the fixme and
    // the ten parked legs (nine user-track legs plus the capped stream
    // leg), without the additional shared-catalogue park.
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
    // A token-missing red run still publishes the counts receipt.
    expect(required.summary).toContain('| 1 | 1 | 0 | 0 |');
    expect(required.summary).toContain('seam token: missing');
    const provided = runGateScript(xml, {
      REQUIRE_QA_AUTH_TOKEN: 'true',
      QA_AUTH_TOKEN: 'dummy-qa-token',
    });
    // A token alone is not complete full-journey evidence: the catalogue and
    // M1 cases must also be present, not silently omitted by a test filter.
    expect(provided.status).not.toBe(0);
    expect(provided.output).toContain('required named journey evidence is incomplete');
    const notRequired = runGateScript(xml, { REQUIRE_QA_AUTH_TOKEN: 'false', QA_AUTH_TOKEN: '' });
    expect(notRequired.status).toBe(0);
  });

  test('allow-list reasons name the owning specs', () => {
    // Standard mode still budgets only the recording_mbids fixme: the
    // queue-order entry below lives in the real-NZB-only list, which is
    // inert unless REAL_NZB_MODE=true. The retired two-track wiring must not
    // reappear in the gate (TWO-1169 deleted every checked-in NZB).
    expect(gateScriptSource).toContain('ingest-play-meter');
    expect(gateScriptSource).toContain('REAL_NZB_ALLOWED_SKIPS');
    expect(gateScriptSource).toContain('REAL_NZB_MODE');
    expect(gateScriptSource).toContain('player-queue-order');
    expect(gateScriptSource).not.toContain('two-track-fixture');
    expect(gateScriptSource).toContain('reason');
  });

  // Reporter-shaped fixtures below mirror the exact @playwright/test 1.64
  // junit reporter: a <testsuites> root carrying tests/failures/skipped/errors
  // counts, one <testsuite> per spec file, name-before-classname attributes,
  // describe-prefixed test names ("suite › test"), <properties> fixme markers
  // and paired <skipped></skipped> elements. Synthetic suiteXml() above uses
  // none of that shape, so without these a parser regression against the real
  // reporter would stay green here while misreading staging evidence.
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
    // Raise only the count ceiling to isolate the consume-once allowance.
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
  // There are no checked-in NZB fixtures (TWO-1169 deleted them all), and
  // the secret-held real-NZB staging leg is retired under the CC0-only
  // fixture rule (docs/fixture-audio-licences.md): no workflow rebuilds,
  // stages or ingests an NZB, and no workflow references the retired NZB
  // secrets, so deleting those secrets cannot fail a check. The parked
  // legs skip by name under TWO-1635 until admin ingest can seed a
  // curated track on staging. These pins keep the retirement honest
  // offline: re-adding the leg (or either secret) reds here first.
  const section = jobSection(stagingWorkflow, 'e2e');

  test('the e2e job stages no NZB and reads no NZB secrets', () => {
    expect(section).not.toContain('Prepare staging real-NZB fixture');
    expect(section).not.toContain('id: real-nzb');
    expect(section).not.toContain('NNTUNE_TEST_NZB_XZ_B64');
    expect(section).not.toContain('prepare-real-nzb.mjs');
    expect(section).not.toContain('TEST_NZB_PATH');
    expect(section).not.toContain('steps.real-nzb');
  });

  test('the called workflow declares no NZB secrets', () => {
    expect(stagingWorkflow).not.toContain('secrets.NNTUNE_TEST_NZB_XZ_B64');
  });

  test('journey keeps the provider budget without the staged path or mode', () => {
    expect(section).not.toContain('REAL_NZB_MODE:');
    // Shared account with production: the run-wide provider connection cap
    // (default 2, hard max 10 — see e2e/helpers/provider-budget.ts).
    expect(section).toContain(`E2E_NNTP_MAX_CONNECTIONS: '2'`);
  });

  test('provider 430 control constrains itself to one connection with fail-fast 502', () => {
    const control = readFileSync(
      new URL('./provider-430-control.spec.ts', import.meta.url),
      'utf8',
    );
    // One direct connection, no retries (file-level retries: 0), socket
    // closed in a finally, 502 fails fast with no retry loop.
    expect(control).toContain('test.describe.configure({ retries: 0 })');
    expect(control).toMatch(/finally[\s\S]*socket\.destroy\(\)/);
    expect(control).toContain('failing fast with no retry');
    expect(control).toContain('peakConnections');
    expect(control).toContain('bytesFetched');
    expect(control).toContain('E2E_NNTP_MAX_CONNECTIONS');
  });

  test('deploy passes no NZB secrets to the called workflow', () => {
    const deploySection = jobSection(deployWorkflow, 'post-deploy-e2e');
    expect(deploySection).not.toContain('NNTUNE_TEST_NZB_XZ_B64');
    expect(deployWorkflow).not.toContain('secrets.NNTUNE_TEST_NZB_XZ_B64');
  });

  test('ci carries the tracked-NZB guard and gates ci-ok on it', () => {
    // No checked-in NZB fixtures anywhere (TWO-1169): the guard fails closed
    // on any tracked *.nzb and the required ci-ok aggregate depends on it.
    // The match is case-insensitive: an uppercase `.NZB` spelling bypasses a
    // lowercase-only `git ls-files '*.nzb'` pathspec, so the guard must filter
    // every tracked path instead.
    const guard = jobSection(ciWorkflow, 'public-text');
    expect(guard).toContain("grep -i '\\.nzb$'");
    expect(guard).not.toContain("git ls-files '*.nzb'");
    expect(jobSection(ciWorkflow, 'ci-ok')).toMatch(/^    needs: .*\bpublic-text\b/m);
  });
});

// mb-import postgres parity: the integration job's service image must stay
// the same postgres build the shipped image is based on. ci.yml carries a
// tying comment (re-pin both deliberately) but no enforcement, so a
// one-sided re-pin would silently test against a newer Postgres than the
// image ships. This pin asserts exact digest equality (after the `@`)
// between the mb-import job's service image and the Dockerfile's runtime
// base FROM, plus tag equality so a tag-only drift cannot hide behind a
// matching digest. Deliberate bumps change both sides together and stay
// green; changing either side alone reds.
const mbImportDockerfile = readFileSync(
  new URL('../../containers/mb-import/Dockerfile', import.meta.url),
  'utf8',
);

function mbImportBaseDigest(dockerfile: string): { tag: string; digest: string } {
  // Anchored `FROM … AS base`: the runtime base, never the rust validator
  // stage and never a commented-out line (`# FROM` cannot match `^\s*FROM`).
  const matches = [
    ...dockerfile.matchAll(
      /^\s*FROM\s+postgres:([^\s@]+)@(sha256:[0-9a-f]{64})\s+AS\s+base\b/gim,
    ),
  ];
  expect(matches, 'mb-import Dockerfile must carry exactly one postgres AS base FROM').toHaveLength(1);
  return { tag: matches[0]![1]!, digest: matches[0]![2]! };
}

function mbImportServiceDigest(mbImportSection: string): { tag: string; digest: string } {
  // Anchored `image:` so a commented-out service line cannot satisfy the pin.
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
    // Regression proof for the shared guard: each mutant changes one side
    // alone (valid hex/tag so extraction still succeeds) and must throw
    // the same assert the real pin calls, not a restated copy.
    const base = mbImportBaseDigest(mbImportDockerfile);
    const flippedLast = base.digest.endsWith('0') ? '1' : '0';
    const mutantDigest = base.digest.slice(0, -1) + flippedLast;
    // Derived from the live tag so a deliberate re-tag never turns the tag
    // mutants into no-ops that red on a correct change.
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

// Bounded CI downloads (static pin): the cargo-deny and gitleaks installs
// are checksum-pinned but their curl lines carry the only network bounds in
// those steps. No other test reads these lines, so a revert to the
// unbounded forms would stay green without these pins. Each pin slices its
// own step section, so an identical curl added elsewhere cannot satisfy it.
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
      // Exact base revert: unbounded single-line download without -f.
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
      // Exact base revert: unbounded download without timeouts or retry.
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

// Burst probe bounds (static + executed pin): the diagnostic probe must run
// under `set -euo pipefail`, bound each request to 10/30 seconds, loop
// exactly 11 attempts, and never retry (one physical request per attempt).
// Static pins catch flag edits; the executed fixture runs the real script
// against a stubbed `curl` on PATH — no network, INGEST_URL is never
// dialed — and proves 11 single-attempt requests, exit 0 on a final
// 429/503, and fail-fast abort on transport failure.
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
    // Stub curl: records each invocation's args, serves 202 until attempt
    // 11, then the configured final code; STUB_FAIL_AT makes attempt N a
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
  // One physical request per attempt: exactly 11 stub invocations, each
  // carrying the 10/30-second bounds and no retry flag.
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
    // Regression proof: the pre-change probe (set -u, unbounded curl) run
    // through the same stub exits 0 on a first-attempt transport failure
    // and records unbounded invocations — the executed contract throws on it.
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

test.describe('headless staging acceptance workflow', () => {
  const workflow = readFileSync(new URL('headless-staging-acceptance.yml', workflowDir), 'utf8');
  const script = workflow.split('      - name: Run the acceptance client\n')[1]?.match(/        run: \|\n((?:          [^\n]*\n?)+)/)?.[1]
    ?.replace(/^ {10}/gm, '');
  const valid = {
    NNTUNE_ACCEPTANCE_KEY: 'ntk_synthetic',
    NNTUNE_ACCEPTANCE_TRACK_ID: 'ad3babf1-dcaf-4a93-9e46-bb8d6452c83a',
    MAX_STREAMS: '2',
  };

  function runWithStub(env: Record<string, string>) {
    const bin = mkdtempSync(join(process.env.PAPERCLIP_RUN_SCRATCH_DIR || tmpdir(), 'acceptance-stub-'));
    try {
      const marker = join(bin, 'ran');
      // The marker path reaches the stub as data, never as shell source.
      writeFileSync(join(bin, 'python3'), '#!/bin/sh\necho "$@" > "$ACCEPTANCE_STUB_MARKER"\n');
      chmodSync(join(bin, 'python3'), 0o755);
      const result = runShell(script!, { ...env, ACCEPTANCE_STUB_MARKER: marker, PATH: `${bin}:${process.env.PATH}` });
      return { ...result, args: existsSync(marker) ? readFileSync(marker, 'utf8').trim() : undefined };
    } finally {
      rmSync(bin, { recursive: true, force: true });
    }
  }

  test('runs only on protected main with read-only contents', () => {
    expect(workflow).toMatch(/^on:\n  workflow_dispatch:\n/m);
    expect(workflow).toContain("github.ref == 'refs/heads/main' && github.ref_protected &&");
    expect(workflow).toContain('permissions:\n  contents: read\n');
    expect(workflow).toContain('NNTUNE_ACCEPTANCE_BASE_URL: https://staging.nntune.com\n');
  });

  test('the run step binds the staged key, Access token and dispatch inputs', () => {
    const step = workflow.split('      - name: Run the acceptance client\n')[1]!;
    for (const binding of [
      'NNTUNE_ACCEPTANCE_KEY: ${{ secrets.HEADLESS_ACCEPTANCE_KEY }}',
      'NNTUNE_ACCEPTANCE_TRACK_ID: ${{ inputs.track_id }}',
      'MAX_STREAMS: ${{ inputs.max_streams }}',
      'CF_ACCESS_CLIENT_ID: ${{ secrets.CF_ACCESS_CLIENT_ID }}',
      'CF_ACCESS_CLIENT_SECRET: ${{ secrets.CF_ACCESS_CLIENT_SECRET }}',
    ]) {
      expect(step.split('        run: |\n')[0], binding).toContain(`          ${binding}\n`);
    }
  });

  test('valid inputs invoke the client with the stream leg required', () => {
    expect(script).toBeDefined();
    const ok = runWithStub(valid);
    expect(ok.status, ok.output).toBe(0);
    expect(ok.args).toBe('-I workers/api/tests/api_acceptance.py --max-streams 2 --require-stream');
  });

  test('a missing key or malformed input fails before the client runs', () => {
    for (const bad of [
      { NNTUNE_ACCEPTANCE_KEY: '' },
      { NNTUNE_ACCEPTANCE_KEY: 'atk_synthetic' },
      { NNTUNE_ACCEPTANCE_TRACK_ID: 'AD3BABF1-DCAF-4A93-9E46-BB8D6452C83A' },
      { NNTUNE_ACCEPTANCE_TRACK_ID: 'x; true' },
      { MAX_STREAMS: '0' },
      { MAX_STREAMS: '10' },
      { MAX_STREAMS: '2 --skip' },
    ]) {
      const result = runWithStub({ ...valid, ...bad });
      expect(result.status, JSON.stringify(bad)).not.toBe(0);
      expect(result.args, JSON.stringify(bad)).toBeUndefined();
    }
  });
});
