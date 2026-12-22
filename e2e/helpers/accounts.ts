import {
  expect,
  request as playwrightRequest,
  type APIRequestContext,
  type APIResponse,
  type Locator,
  type Page,
  type Request,
} from '@playwright/test';
import { API, TESTIDS, uniqueTestEmail } from './contract.js';
import {
  accessHeaders,
  assertNoAccessWall,
  isAuthStartRequest,
  isStagingOrigin,
  qaAuthHeader,
  type WallProbe,
} from './access.js';

export interface TestAccount {
  email: string;
  session?: string;
  viaApi: boolean;
}

export const SESSION_COOKIE_NAME = '__Host-nntune-session';

export interface BrowserSessionCookie {
  name: string;
  value: string;
  url: string;
  secure: boolean;
  httpOnly: boolean;
  sameSite: 'Lax';
}

/** `__Host-` cookies are Secure-only, so a non-https origin gets no cookie plant. */
export function browserSessionCookie(
  session: string | undefined,
  baseURL: string,
): BrowserSessionCookie | null {
  const token = nonblankString(session);
  if (!token) return null;
  let origin: string;
  try {
    origin = new URL(baseURL).origin;
  } catch {
    return null;
  }
  // `__Host-` cookies are Secure-only, so planting on a non-https origin (the
  // offline http test doubles) would be rejected by the browser
  if (!origin.startsWith('https://')) return null;
  return {
    name: SESSION_COOKIE_NAME,
    value: token,
    url: `${origin}/`,
    secure: true,
    httpOnly: true,
    sameSite: 'Lax',
  };
}

export type SignupPathLabel = 'public-ui-signup' | 'api-minted-account';

export function signupPathLabel(minted: TestAccount | null): SignupPathLabel {
  return minted?.viaApi ? 'api-minted-account' : 'public-ui-signup';
}

export function annotateSignupPath(
  target: { annotations: Array<{ type: string; description?: string }> },
  minted: TestAccount | null,
): SignupPathLabel {
  const label = signupPathLabel(minted);
  target.annotations.push({ type: 'signup-path', description: label });
  return label;
}

function nonblankString(value: unknown): string | undefined {
  return typeof value === 'string' && value.trim() !== '' ? value : undefined;
}

function accountSession(account: TestAccount | null): string | undefined {
  return account ? nonblankString(account.session) : undefined;
}

/**
 * Playwright's APIRequestContext follows up to 20 redirects and forwards custom headers to the
 * target, so credentialed calls go through apiGet/apiPost with maxRedirects: 0.
 */
export function accountHeaders(account: TestAccount | null): Record<string, string> {
  const session = accountSession(account);
  if (!session) {
    throw new Error(
      'accountHeaders requires the minted account session credential: ' +
        'no nonblank per-account session is available, and the generic QA seam ' +
        'token cannot stand in for an account identity (names only — no values logged).',
    );
  }
  return { ...accessHeaders(), Authorization: `Bearer ${session}` };
}

function locationNote(location: string | undefined): string {
  if (location === undefined || location === '') return 'no location header';
  try {
    // Whitespace/control characters are malformed per RFC 3986
    if (/[\s\u0000-\u001f\u007f]/.test(location)) throw new Error('malformed');
    new URL(location, 'https://placeholder.invalid/');
    return 'location present (redacted)';
  } catch {
    return 'location malformed (redacted)';
  }
}

function throwOnRedirect(status: number, headers: Record<string, string>, context: string): void {
  if (status < 300 || status >= 400) return;
  const location = headers['location'] ?? headers['Location'];
  const note = locationNote(location);
  if (location !== undefined && /cloudflareaccess\.com|\/cdn-cgi\/access/i.test(location)) {
    throw new Error(
      `[${context}] hit the Cloudflare Access wall (HTTP ${status}, ${note}). ` +
        'Set CF_ACCESS_CLIENT_ID + CF_ACCESS_CLIENT_SECRET for a QA service ' +
        'token with staging access. See e2e/README.md. No secret values are ' +
        'logged here by design.',
    );
  }
  throw new Error(
    `[${context}] unexpected redirect (HTTP ${status}, ${note}): ` +
      'refusing to follow with credentials (names only — no values logged).',
  );
}

/** Playwright transport/setup errors include request URLs and header values. */
async function credentialedTransport(
  method: 'GET' | 'POST' | 'DELETE' | 'OPTIONS',
  send: () => Promise<APIResponse>,
): Promise<APIResponse> {
  try {
    return await send();
  } catch {
    throw new Error(
      `[api] credentialed ${method} request transport failed (names only — no values logged).`,
    );
  }
}

export async function apiGet(
  request: APIRequestContext,
  url: string,
  headers: Record<string, string>,
  context: string,
  opts?: { timeout?: number },
): Promise<APIResponse> {
  const res = await credentialedTransport('GET', () =>
    request.get(url, {
      headers,
      timeout: opts?.timeout ?? 30_000,
      maxRedirects: 0,
    }),
  );
  throwOnRedirect(res.status(), res.headers(), context);
  return res;
}

export async function apiPost(
  request: APIRequestContext,
  url: string,
  headers: Record<string, string>,
  data: unknown,
  context: string,
  opts?: { timeout?: number },
): Promise<APIResponse> {
  const res = await credentialedTransport('POST', () =>
    request.post(url, {
      headers,
      data: data as Record<string, unknown>,
      timeout: opts?.timeout ?? 30_000,
      maxRedirects: 0,
    }),
  );
  throwOnRedirect(res.status(), res.headers(), context);
  return res;
}

export async function apiOptions(
  request: APIRequestContext,
  url: string,
  headers: Record<string, string>,
  context: string,
  opts?: { timeout?: number },
): Promise<APIResponse> {
  const res = await credentialedTransport('OPTIONS', () =>
    request.fetch(url, {
      method: 'OPTIONS',
      headers,
      timeout: opts?.timeout ?? 30_000,
      maxRedirects: 0,
    }),
  );
  throwOnRedirect(res.status(), res.headers(), context);
  return res;
}

export async function anonymousApiGet(
  url: string,
  context: string,
  opts?: { timeout?: number },
): Promise<WallProbe> {
  return anonymousApiFetch('GET', url, context, opts);
}

export async function anonymousApiOptions(
  url: string,
  corsHeaders: Record<string, string>,
  context: string,
  opts?: { timeout?: number },
): Promise<WallProbe> {
  for (const name of Object.keys(corsHeaders)) {
    if (!/^(origin|access-control-request-(method|headers))$/i.test(name)) {
      throw new Error(
        `[${context}] anonymous OPTIONS accepts only CORS request headers, got: ${name}.`,
      );
    }
  }
  return anonymousApiFetch('OPTIONS', url, context, { ...opts, headers: corsHeaders });
}

async function anonymousApiFetch(
  method: 'GET' | 'OPTIONS',
  url: string,
  context: string,
  opts?: { timeout?: number; headers?: Record<string, string> },
): Promise<WallProbe> {
  const anon = await playwrightRequest.newContext();
  try {
    let res: APIResponse;
    try {
      res = await anon.fetch(url, {
        method,
        headers: opts?.headers ?? {},
        timeout: opts?.timeout ?? 30_000,
        maxRedirects: 0,
      });
    } catch {
      throw new Error(
        `[${context}] anonymous request transport failed (names only — no values logged). ` +
          'Refusing to treat a transport failure as an Access denial.',
      );
    }
    const bodyText = await res.text().catch(() => '');
    return { status: res.status(), headers: res.headers(), bodyText, url };
  } finally {
    await anon.dispose().catch(() => {});
  }
}

export async function anonymousGet(
  request: APIRequestContext,
  url: string,
  opts?: { timeout?: number },
): Promise<APIResponse> {
  return request.get(url, {
    headers: {},
    timeout: opts?.timeout ?? 30_000,
    maxRedirects: 0,
  });
}

export async function applyAccountToPage(
  page: Page,
  account: TestAccount | null,
  baseURL: string,
  beforeFulfill?: (request: { url: string; method: string }, response: APIResponse, browserRequest: Request) => Promise<void>,
): Promise<void> {
  const session = accountSession(account);
  if (account && !session) {
    throw new Error(
      'applyAccountToPage requires the minted account session credential: ' +
        'a non-null account has no nonblank per-account session, and the generic ' +
        'QA seam token cannot stand in for an account identity (names only — no values logged).',
    );
  }
  const cookie = browserSessionCookie(session, baseURL);
  if (cookie) await page.context().addCookies([cookie]);
  else await page.context().clearCookies();
  const stagingHeaders = accessHeaders();
  if (session && !cookie) stagingHeaders.Authorization = `Bearer ${session}`;
  const startHeaders: Record<string, string> = session ? {} : qaAuthHeader();
  const context = page.context();
  await context.unrouteAll({ behavior: 'wait' }).catch(() => {});
  if (Object.keys(stagingHeaders).length === 0 && Object.keys(startHeaders).length === 0) return;
  const stagingOrigin = new URL(baseURL).origin;
  await context.route('**/*', async (route) => {
    const request = route.request();
    const url = request.url();
    if (isStagingOrigin(url, stagingOrigin)) {
      const method = request.method();
      const extra = isAuthStartRequest(method, url)
        ? { ...stagingHeaders, ...startHeaders }
        : stagingHeaders;
      // No-redirect fetch: route.continue({ headers }) would keep the headers
      // on the browser's automatic redirect follow to another origin.
      // A fetch still in flight when the test ends rejects with "Test ended"
      // and fails an otherwise green test.
      try {
        const response = await route.fetch({
          headers: { ...request.headers(), ...extra },
          maxRedirects: 0,
        });
        if (beforeFulfill) await beforeFulfill({ url, method }, response, request);
        await route.fulfill({ response });
      } catch {
        await route.abort().catch(() => {});
      }
    } else {
      await route.continue();
    }
  });
}

export function requireApiAccount(account: TestAccount | null, context: string): void {
  if (accountSession(account)) return;
  throw new Error(
    `[${context}] no authenticated account: this account-specific step requires the ` +
      "minted account's own nonblank session credential, and the generic QA seam " +
      'token cannot satisfy it (names only — no values logged). See e2e/README.md.',
  );
}

export async function tryMintTestAccount(
  request: APIRequestContext,
  baseURL: string,
  plan?: string,
): Promise<TestAccount | null> {
  if (!process.env.QA_AUTH_TOKEN) return null;
  const url = `${baseURL}${API.testAccounts}`;
  let status: number;
  let headers: Record<string, string>;
  let bodyText: string;
  try {
    const response = await apiPost(
      request,
      url,
      { ...accessHeaders(), ...qaAuthHeader(), 'Content-Type': 'application/json' },
      { email: uniqueTestEmail(plan ? `e2e-${plan}` : 'e2e'), ...(plan ? { plan } : {}) },
      'seam',
    );
    status = response.status();
    headers = response.headers();
    bodyText = await response.text().catch(() => '');
  } catch (error) {
    if (error instanceof Error && /unexpected redirect|Access wall/.test(error.message)) throw error;
    throw new Error(
      '[seam] POST /api/test-accounts transport failed (names only — no values logged). ' +
        'The seam is required once QA_AUTH_TOKEN is set; refusing to skip silently.',
    );
  }
  assertNoAccessWall({ status, headers, bodyText, url }, 'seam');
  if (status < 200 || status >= 300) {
    throw new Error(
      `[seam] POST /api/test-accounts failed: HTTP ${status} (seam outage — not a skip; ` +
        'names only, no values logged).',
    );
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(bodyText) as unknown;
  } catch {
    throw new Error('[seam] POST /api/test-accounts returned a non-JSON body (seam outage — not a skip).');
  }
  const body: Record<string, unknown> =
    parsed !== null && typeof parsed === 'object' && !Array.isArray(parsed)
      ? (parsed as Record<string, unknown>)
      : {};
  const email = nonblankString(body.email);
  if (!email) {
    throw new Error(
      '[seam] POST /api/test-accounts returned no usable account identity: ' +
        'the response is not an object with a nonblank email identity ' +
        '(names only — no values logged; refusing to fabricate an account).',
    );
  }
  const session = nonblankString(body.session) ?? nonblankString(body.token);
  return { email, session, viaApi: true };
}

/**
 * The SSR form is visible before SvelteKit hydrates it; clicking then submits a native GET
 * (`?email=...`) instead of the API call. Call after each navigation, before the first interaction.
 */
export async function waitForHydration(page: Page, context: string): Promise<void> {
  await expect(
    page.locator('html[data-hydrated]'),
    `[${context}] page never hydrated (client bundle not started)`,
  ).toBeAttached({ timeout: 30_000 });
}

const REGISTER_START_PATH = '/v1/auth/passkey/register/start';

export function recordRegisterStartStatus(page: Page): { status: number | null } {
  const seen: { status: number | null } = { status: null };
  page.on('response', (response) => {
    if (seen.status === null && new URL(response.url()).pathname === REGISTER_START_PATH) {
      seen.status = response.status();
    }
  });
  return seen;
}

export function signupInlineErrorMessage(registerStatus: { status: number | null }): string {
  return (
    'public UI signup showed an inline error: ' +
    `registerStart HTTP ${registerStatus.status ?? 'not observed'} (names only — no values logged)`
  );
}

export async function awaitSignupOutcome(
  page: Page,
  codeField: Locator,
  error: Locator,
  registerStatus: { status: number | null },
  timeout = 30_000,
): Promise<void> {
  try {
    await expect(async () => {
      const onCodeStep = await codeField.isVisible().catch(() => false);
      const onError = await error.isVisible().catch(() => false);
      expect(onCodeStep || onError).toBe(true);
    }).toPass({ timeout });
  } catch {
    const visible = async (locator: Locator) => locator.isVisible().catch(() => false);
    const state = (await visible(page.getByTestId('plan-limit-notice')))
      ? 'plan-limit notice open (registerStart answered a paywall/limit)'
      : (await visible(page.getByText(/sending your email code/i)))
        ? 'still sending (registerStart pending)'
        : (await visible(page.getByText(/does not support passkeys/i)))
          ? 'passkeys unsupported in this browser'
          : 'back at the email step with no status';
    throw new Error(
      `[signup] neither signup code form nor signup error appeared: ${state}; ` +
        `registerStart HTTP ${registerStatus.status ?? 'not observed'} ` +
        '(names only — no values logged).',
    );
  }
}

function stagedSignupFixture(index: number): { email: string; code: string } {
  const fixtures = JSON.parse(process.env.STAGING_SIGNUP_FIXTURES ?? '[]');
  const fixture = Array.isArray(fixtures) ? fixtures[index] : undefined;
  if (!fixture || typeof fixture.email !== 'string' || typeof fixture.code !== 'string' ||
      !/^e2e-signup-[a-f0-9]{24}@example\.test$/.test(fixture.email) ||
      !/^[a-zA-Z0-9_-]{22}$/.test(fixture.code)) {
    throw new Error('Signup requires a protected staging email-bound invite fixture.');
  }
  return fixture;
}

export async function submitPublicUiSignup(page: Page, baseURL: string, retry = 0): Promise<TestAccount> {
  const { email, code: inviteCode } = stagedSignupFixture(retry);
  await page.goto(`${baseURL}/signup`, { waitUntil: 'domcontentloaded', timeout: 30_000 });
  await waitForHydration(page, 'signup');
  await expect(page.getByTestId(TESTIDS.signupEmail)).toBeVisible({ timeout: 15_000 });
  await page.getByTestId(TESTIDS.signupEmail).fill(email);
  await page.locator("#signup-invite").fill(inviteCode);
  const registerStatus = recordRegisterStartStatus(page);
  await page.getByTestId(TESTIDS.signupSubmit).click();
  const codeField = page.locator('input[name="magic_code"]');
  const error = page.getByTestId(TESTIDS.signupError);
  await awaitSignupOutcome(page, codeField, error, registerStatus);
  expect(await error.isVisible().catch(() => false), signupInlineErrorMessage(registerStatus)).toBe(
    false,
  );
  await expect(codeField, 'public UI signup did not reach the emailed-code step').toBeVisible({
    timeout: 15_000,
  });
  return { email, viaApi: false };
}

export async function retrieveStagedSignupCode(
  request: APIRequestContext,
  baseURL: string,
  email: string,
): Promise<string | null> {
  if (!process.env.QA_AUTH_TOKEN) return null;
  const url = `${baseURL}${API.testCodes}`;
  let status: number;
  let headers: Record<string, string>;
  let bodyText: string;
  try {
    const response = await apiPost(
      request,
      url,
      { ...accessHeaders(), ...qaAuthHeader(), 'Content-Type': 'application/json' },
      { email },
      'code-seam',
    );
    status = response.status();
    headers = response.headers();
    bodyText = await response.text().catch(() => '');
  } catch (error) {
    if (error instanceof Error && /unexpected redirect|Access wall/.test(error.message)) throw error;
    throw new Error(
      '[code-seam] POST /api/test-codes transport failed (names only — no values logged). ' +
        'The seam is required once QA_AUTH_TOKEN is set; refusing to skip silently.',
    );
  }
  assertNoAccessWall({ status, headers, bodyText, url }, 'code-seam');
  if (status < 200 || status >= 300) {
    throw new Error(
      `[code-seam] POST /api/test-codes failed: HTTP ${status} (seam absent or outage — ` +
        'names only, no values logged). The staging code-retrieval seam must ' +
        'return the issued code for example.test mailboxes; without it the signup-arrival ' +
        'spec fails here. See e2e/README.md.',
    );
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(bodyText) as unknown;
  } catch {
    throw new Error('[code-seam] POST /api/test-codes returned a non-JSON body (seam outage — not a skip).');
  }
  const body: Record<string, unknown> =
    parsed !== null && typeof parsed === 'object' && !Array.isArray(parsed)
      ? (parsed as Record<string, unknown>)
      : {};
  const code = nonblankString(body.magic_token);
  if (!code) {
    throw new Error(
      '[code-seam] POST /api/test-codes returned no usable code: ' +
        'the response is not an object with a nonblank magic_token identity ' +
        '(names only — no values logged; refusing to fabricate a code).',
    );
  }
  return code;
}

export async function enableVirtualAuthenticator(page: Page): Promise<void> {
  try {
    const cdp = await page.context().newCDPSession(page);
    await cdp.send('WebAuthn.enable');
    await cdp.send('WebAuthn.addVirtualAuthenticator', {
      options: {
        protocol: 'ctap2',
        transport: 'usb',
        hasResidentKey: true,
        hasUserVerification: true,
        isUserVerified: true,
        automaticPresenceSimulation: true,
      },
    });
  } catch {
    throw new Error(
      '[webauthn] could not enable the virtual authenticator (names only — no values logged). ' +
        'The signup-arrival spec requires a Chromium virtual authenticator; refusing to ' +
        'submit the passkey ceremony without one.',
    );
  }
}

export async function submitPublicUiSignupToBilling(
  page: Page,
  request: APIRequestContext,
  baseURL: string,
  retry: number,
): Promise<TestAccount> {
  const { email, code: inviteCode } = stagedSignupFixture(2 + retry);
  await page.goto(`${baseURL}/signup`, { waitUntil: 'domcontentloaded', timeout: 30_000 });
  await waitForHydration(page, 'signup');
  await expect(page.getByTestId(TESTIDS.signupEmail)).toBeVisible({ timeout: 15_000 });
  await page.getByTestId(TESTIDS.signupEmail).fill(email);
  await page.locator("#signup-invite").fill(inviteCode);
  const registerStatus = recordRegisterStartStatus(page);
  await page.getByTestId(TESTIDS.signupSubmit).click();
  const codeField = page.locator('input[name="magic_code"]');
  const error = page.getByTestId(TESTIDS.signupError);
  await awaitSignupOutcome(page, codeField, error, registerStatus);
  expect(await error.isVisible().catch(() => false), signupInlineErrorMessage(registerStatus)).toBe(
    false,
  );
  await expect(codeField, 'public UI signup did not reach the emailed-code step').toBeVisible({
    timeout: 15_000,
  });
  const code = await retrieveStagedSignupCode(request, baseURL, email);
  if (!code) {
    throw new Error(
      '[code-seam] no staged signup code: this billing-arrival step requires QA_AUTH_TOKEN ' +
        'plus the staging code-retrieval seam for example.test mailboxes ' +
        '(names only — no values logged). See e2e/README.md.',
    );
  }
  await enableVirtualAuthenticator(page);
  await codeField.fill(code);
  await page.getByRole('button', { name: 'Finish creating account' }).click();
  await expect(page, 'public UI signup did not reach billing').toHaveURL(/\/account\/billing/, {
    timeout: 30_000,
  });
  expect(page.url(), 'public UI signup did not land on billing').toContain('/account/billing');
  await waitForHydration(page, 'signup-arrival');
  await expect(
    page.getByRole('heading', { level: 1 }),
    'billing heading not visible after public UI signup',
  ).toContainText('Billing', { timeout: 15_000 });
  await expect(page.getByText('to see your billing.', { exact: false })).toHaveCount(0);
  await expect(
    page.getByRole('link', { name: 'See plans', exact: true }),
    'authenticated billing action not visible after public UI signup',
  ).toBeVisible({ timeout: 15_000 });
  return { email, viaApi: false };
}

export async function apiDelete(
  request: APIRequestContext,
  url: string,
  headers: Record<string, string>,
  context: string,
  opts?: { timeout?: number },
): Promise<APIResponse> {
  const res = await credentialedTransport('DELETE', () =>
    request.delete(url, {
      headers,
      timeout: opts?.timeout ?? 30_000,
      maxRedirects: 0,
    }),
  );
  throwOnRedirect(res.status(), res.headers(), context);
  return res;
}
