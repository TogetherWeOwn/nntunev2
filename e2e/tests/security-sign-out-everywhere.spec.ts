import { test, expect } from '@playwright/test';
import { accessHeaders, assertNoAccessWall, qaAuthHeader, stagingBaseUrl } from '../helpers/access.js';
import {
  apiGet,
  apiPost,
  requireApiAccount,
  retrieveStagedSignupCode,
  tryMintTestAccount,
  type TestAccount,
} from '../helpers/accounts.js';

test.skip(
  !process.env.STAGING_BASE_URL,
  'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.',
);

function requireSeamToken(context: string): void {
  if (process.env.QA_AUTH_TOKEN) return;
  const reason =
    `${context} needs QA_AUTH_TOKEN plus the staging account and code ` +
    'seams (POST /api/test-accounts, POST /api/test-codes) — ' +
    'refusing to pass silently on CI.';
  if (process.env.CI) throw new Error(`[security-sign-out-everywhere] ${reason}`);
  test.skip(true, reason);
}

function sessionValue(account: TestAccount | null): string {
  const value = account?.session;
  if (typeof value !== 'string' || value.trim() === '') {
    throw new Error(
      '[security-sign-out-everywhere] no authenticated account session (names only — no values logged).',
    );
  }
  return value;
}

function sessionCookieHeaders(account: TestAccount | null): Record<string, string> {
  return {
    ...accessHeaders(),
    Cookie: `__Host-nntune-session=${sessionValue(account)}`,
  };
}

function cookieHeadersForValue(session: string): Record<string, string> {
  return {
    ...accessHeaders(),
    Cookie: `__Host-nntune-session=${session}`,
  };
}

function sessionMutationHeaders(
  account: TestAccount | null,
  webBase: string,
): Record<string, string> {
  return {
    ...sessionCookieHeaders(account),
    Origin: new URL(webBase).origin,
    'Content-Type': 'application/json',
    'x-nntune-page': '1',
  };
}

function anonymousMutationHeaders(webBase: string): Record<string, string> {
  return {
    ...accessHeaders(),
    Origin: new URL(webBase).origin,
    'Content-Type': 'application/json',
  };
}

function sessionValueFromSetCookie(setCookie: string, context: string): string {
  // Playwright joins Set-Cookie lines with '\n', and the Access edge adds
  // its own CF_Authorization line, so the session cookie may start any line.
  const value = /(?:^|[;\n]\s*)__Host-nntune-session=([^;\n]*)/.exec(setCookie)?.[1]?.trim();
  if (!value) {
    throw new Error(
      `[${context}] no session cookie issued (names only — no values logged).`,
    );
  }
  return value;
}

test('sign-out-everywhere revokes the session and closes follow-up checks', async ({
  request,
}) => {
  const baseURL = stagingBaseUrl('skip', 'security-sign-out-everywhere');
  if (!baseURL) {
    test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
    return;
  }
  requireSeamToken('sign-out-everywhere revocation');
  const account = await tryMintTestAccount(request, baseURL);
  if (!account) {
    throw new Error(
      '[security-sign-out-everywhere] no minted account: the revocation leg requires ' +
        'POST /api/test-accounts once QA_AUTH_TOKEN is set ' +
        '(names only — no values logged). See e2e/README.md.',
    );
  }
  requireApiAccount(account, 'security-sign-out-everywhere');

  const start = await apiPost(
    request,
    `${baseURL}/v1/auth/magic/start`,
    { ...anonymousMutationHeaders(baseURL), ...qaAuthHeader() },
    { email: account.email },
    'security-sign-out-everywhere-second-start',
  );
  const startBody = await start.text().catch(() => '');
  assertNoAccessWall(
    { status: start.status(), headers: start.headers(), bodyText: startBody, url: 'magic-start' },
    'security-sign-out-everywhere-second-start',
  );
  expect(start.status(), 'magic start must answer 200').toBe(200);
  const code = await retrieveStagedSignupCode(request, baseURL, account.email);
  if (!code) {
    throw new Error(
      '[security-sign-out-everywhere] no staged second-session code: this everywhere leg requires ' +
        'QA_AUTH_TOKEN plus the staging code-retrieval seam for example.test mailboxes ' +
        '(names only — no values logged). See e2e/README.md.',
    );
  }
  const finish = await apiPost(
    request,
    `${baseURL}/v1/auth/magic/finish`,
    anonymousMutationHeaders(baseURL),
    { token: code },
    'security-sign-out-everywhere-second-finish',
  );
  const finishHeaders = finish.headers();
  const finishBody = await finish.text().catch(() => '');
  assertNoAccessWall(
    {
      status: finish.status(),
      headers: finishHeaders,
      bodyText: finishBody,
      url: 'magic-finish',
    },
    'security-sign-out-everywhere-second-finish',
  );
  expect(finish.status(), 'magic finish must answer 200').toBe(200);
  let finishParsed: unknown;
  try {
    finishParsed = JSON.parse(finishBody) as unknown;
  } catch {
    throw new Error(
      '[security-sign-out-everywhere] magic finish body is not JSON (names only — no values logged).',
    );
  }
  expect(
    typeof finishParsed === 'object' && finishParsed !== null
      ? (finishParsed as Record<string, unknown>).ok
      : undefined,
    'magic finish must confirm with ok:true',
  ).toBe(true);
  const secondSession = sessionValueFromSetCookie(
    finishHeaders['set-cookie'] ?? '',
    'security-sign-out-everywhere-second-finish',
  );
  const secondPlansBefore = await apiGet(
    request,
    `${baseURL}/v1/plans`,
    cookieHeadersForValue(secondSession),
    'security-sign-out-everywhere-second-plans-before',
  );
  const secondPlansBeforeBody = await secondPlansBefore.text().catch(() => '');
  assertNoAccessWall(
    {
      status: secondPlansBefore.status(),
      headers: secondPlansBefore.headers(),
      bodyText: secondPlansBeforeBody,
      url: 'plans',
    },
    'security-sign-out-everywhere-second-plans-before',
  );
  expect(
    secondPlansBefore.status(),
    'second session plans read must answer 200 before revoke-all',
  ).toBe(200);

  const revoke = await apiPost(
    request,
    `${baseURL}/v1/session/revoke-all`,
    sessionMutationHeaders(account, baseURL),
    {},
    'security-sign-out-everywhere-revoke',
  );
  const revokeHeaders = revoke.headers();
  const revokeBody = await revoke.text().catch(() => '');
  assertNoAccessWall(
    { status: revoke.status(), headers: revokeHeaders, bodyText: revokeBody, url: 'revoke-all' },
    'security-sign-out-everywhere-revoke',
  );
  expect(revoke.status(), 'revoke-all must answer 200').toBe(200);
  let revokeParsed: unknown;
  try {
    revokeParsed = JSON.parse(revokeBody) as unknown;
  } catch {
    throw new Error(
      '[security-sign-out-everywhere] revoke-all body is not JSON (names only — no values logged).',
    );
  }
  expect(
    typeof revokeParsed === 'object' && revokeParsed !== null
      ? (revokeParsed as Record<string, unknown>).ok
      : undefined,
    'revoke-all must confirm with ok:true',
  ).toBe(true);
  const setCookie = revokeHeaders['set-cookie'] ?? '';
  expect(
    setCookie.includes('__Host-nntune-session='),
    'revoke-all must clear the session cookie',
  ).toBe(true);
  expect(
    setCookie.toLowerCase().includes('max-age=0'),
    'revoke-all must expire the session cookie',
  ).toBe(true);

  const plans = await apiGet(
    request,
    `${baseURL}/v1/plans`,
    sessionCookieHeaders(account),
    'security-sign-out-everywhere-plans',
  );
  const plansBody = await plans.text().catch(() => '');
  assertNoAccessWall(
    { status: plans.status(), headers: plans.headers(), bodyText: plansBody, url: 'plans' },
    'security-sign-out-everywhere-plans',
  );
  expect(plans.status(), 'plans read with the revoked session must answer 401').toBe(401);

  const refresh = await apiPost(
    request,
    `${baseURL}/v1/session/refresh`,
    sessionMutationHeaders(account, baseURL),
    {},
    'security-sign-out-everywhere-refresh',
  );
  const refreshBody = await refresh.text().catch(() => '');
  assertNoAccessWall(
    {
      status: refresh.status(),
      headers: refresh.headers(),
      bodyText: refreshBody,
      url: 'refresh',
    },
    'security-sign-out-everywhere-refresh',
  );
  expect(refresh.status(), 'session refresh with the revoked session must answer 401').toBe(401);

  const secondPlansAfter = await apiGet(
    request,
    `${baseURL}/v1/plans`,
    cookieHeadersForValue(secondSession),
    'security-sign-out-everywhere-second-plans-after',
  );
  const secondPlansAfterBody = await secondPlansAfter.text().catch(() => '');
  assertNoAccessWall(
    {
      status: secondPlansAfter.status(),
      headers: secondPlansAfter.headers(),
      bodyText: secondPlansAfterBody,
      url: 'plans',
    },
    'security-sign-out-everywhere-second-plans-after',
  );
  expect(
    secondPlansAfter.status(),
    'second session plans read must answer 401 after revoke-all',
  ).toBe(401);
});
