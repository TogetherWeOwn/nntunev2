import { test, expect, type APIRequestContext, type APIResponse } from '@playwright/test';
import {
  accessHeaders,
  assertNoAccessWall,
  readApiBody,
  stagingBaseUrl,
} from '../helpers/access.js';
import {
  apiGet,
  apiPost,
  requireApiAccount,
  tryMintTestAccount,
  type TestAccount,
} from '../helpers/accounts.js';

// Scoped native REST credentials (ADR 0010, paired acceptance card,
// paired build card): mint → library search 404 (data route pending)
// → revoke → 404 (revoked/unknown bearers are the same plain 404
// as header-absent callers — uniform posture, no existence oracle),
// scope-matrix denials by name, header-only transport, names-only
// diagnostics.
//
// NO file-level skip here by design: the
// offline describe pins the contract table on every PR (via
// `npm run test:unit`) with no staging, while each live test skips green
// when STAGING_BASE_URL is unset and fails closed once it is configured.
//
// Native base: NATIVE_REST_BASE_URL when set (https only), else the staging
// base (same-origin /v1 routing). Pre-implementation both are unset, so the
// live legs skip; once configured they prove the worker surface.
//
// Names-only rule for this file: credential and session VALUES are compared
// in memory only. Failure messages name statuses, route keys and field
// names — never interpolate a response body (it may carry the one-time
// secret) or a credential value.

const SCOPES = [
  'library:read',
  'playlists:write',
  'plays:write',
  'stream:read',
  'ingest:submit',
  'requests:write',
] as const;

type Scope = (typeof SCOPES)[number];

/** Scope-gate route per scope, not a promise of handler authentication/support. */
const CANONICAL_ROUTE: Record<Scope, { method: 'GET' | 'POST'; path: string }> = {
  'library:read': { method: 'GET', path: '/v1/playlists' },
  'playlists:write': { method: 'POST', path: '/v1/playlists' },
  'plays:write': { method: 'POST', path: '/v1/plays' },
  'stream:read': { method: 'GET', path: '/v1/stream' },
  'ingest:submit': { method: 'POST', path: '/v1/ingest' },
  'requests:write': { method: 'POST', path: '/v1/track-requests' },
};

/** Routes no bearer credential may ever reach (session-only per ADR 0010). */
const SESSION_ONLY_PATHS = [
  '/v1/me',
  '/v1/indexers',
  '/v1/plans',
  '/v1/me/usage',
  '/v1/credentials',
];

/** Issuance surface the paired build implements (session-authenticated). */
const ISSUE_PATH = '/v1/credentials';

/**
 * Headless playback arm the same-run staging-api deploy shipped
 * (`API_HEADLESS_PLAYBACK`, read from its generated config). Empty means
 * the API did not deploy this run, so the arm is unknown. Empty after a
 * reported deploy (`API_DEPLOY_OUTCOME=deployed`) and any other value fail
 * closed.
 */
type HeadlessArm = 'armed' | 'off' | 'unknown';
function deployedHeadlessArm(env: NodeJS.ProcessEnv = process.env): HeadlessArm {
  const raw = env.API_HEADLESS_PLAYBACK ?? '';
  if (raw === 'true') return 'armed';
  if (raw === 'false') return 'off';
  if (raw !== '') {
    throw new Error('[scoped-credentials] API_HEADLESS_PLAYBACK must be empty, false or true');
  }
  if (env.API_DEPLOY_OUTCOME === 'deployed') {
    throw new Error('[scoped-credentials] API_HEADLESS_PLAYBACK is missing after a reported API deploy');
  }
  return 'unknown';
}

type MatrixCase = {
  id: string;
  name: string;
  credentialScope: Scope;
  method: 'GET' | 'POST';
  path: string;
  expectedStatus: 401 | 403 | 404;
  reason: string;
  /** The verdict depends on the headless arm (see liveMatrixCase). */
  armDependent?: true;
};

/**
 * Bearer-only route/stage matrix (explicit, exact statuses, no accepted
 * lists). The requests under test carry the bearer and nothing else.
 *  - plays:write on POST /v1/plays: headless playback off, grant issuance
 *    there is session-only, so a bearer with no Origin/session is rejected
 *    401 at that stage. Armed, the grant takes stream:read, so plays:write
 *    is refused 403 by name at the scope gate.
 *  - library:read on GET /v1/playlists: scope gate passes, data route is
 *    still the plain 404 (route-stage verdict, not a feature acceptance).
 *  - wrong scope on either route: 403 by name.
 */
function bearerOnlyMatrix(headlessArmed: boolean): ReadonlyArray<MatrixCase> {
  return [
    {
      id: 'search-own',
      name: 'GET /v1/playlists with library:read: plain 404 (data route stage)',
      credentialScope: 'library:read',
      method: 'GET',
      path: '/v1/playlists',
      expectedStatus: 404,
      reason: 'library own-scope /v1/playlists must be exactly 404',
    },
    headlessArmed
      ? {
          id: 'plays-own',
          name: 'POST /v1/plays with plays:write: 403 (headless armed, grant needs stream:read)',
          credentialScope: 'plays:write',
          method: 'POST',
          path: '/v1/plays',
          expectedStatus: 403,
          reason: 'with headless playback armed, a plays:write grant request must be exactly 403',
          armDependent: true,
        }
      : {
          id: 'plays-own',
          name: 'POST /v1/plays with plays:write: 401 (session-only grant stage, no Origin/session)',
          credentialScope: 'plays:write',
          method: 'POST',
          path: '/v1/plays',
          expectedStatus: 401,
          reason: 'plays:write bearer without Origin/session must be exactly 401 at the grant stage',
          armDependent: true,
        },
    {
      id: 'plays-wrong-scope',
      name: 'POST /v1/plays with library:read: 403 (wrong scope by name)',
      credentialScope: 'library:read',
      method: 'POST',
      path: '/v1/plays',
      expectedStatus: 403,
      reason: 'wrong-scope /v1/plays must be exactly 403',
    },
    {
      id: 'search-wrong-scope',
      name: 'GET /v1/playlists with plays:write: 403 (wrong scope by name)',
      credentialScope: 'plays:write',
      method: 'GET',
      path: '/v1/playlists',
      expectedStatus: 403,
      reason: 'wrong-scope /v1/playlists must be exactly 403',
    },
  ];
}

const LIVE_HEADLESS_ARM = deployedHeadlessArm();
const BEARER_ONLY_MATRIX = bearerOnlyMatrix(LIVE_HEADLESS_ARM === 'armed');

/**
 * The case a live response is judged against. A known arm keeps its own
 * exact verdict. With the arm unknown (staging-api did not deploy this
 * run, so an earlier Worker serves), an arm-dependent leg is held to the
 * exact refusal of whichever mode the status names: 403 must be the armed
 * scope-gate body, anything else the headless-off 401 grant-stage body.
 * Either way a grant never passes.
 */
function liveMatrixCase(c: MatrixCase, arm: HeadlessArm, status: number): MatrixCase {
  if (!c.armDependent || arm !== 'unknown') return c;
  return matrixCase(bearerOnlyMatrix(status === 403), c.id);
}

function matrixCase(matrix: ReadonlyArray<MatrixCase>, id: string): MatrixCase {
  const found = matrix.find((m) => m.id === id);
  if (!found) throw new Error(`[scoped-credentials] no matrix case ${id}`);
  return found;
}

async function assertMatrixRefusal(
  res: Pick<APIResponse, 'status' | 'headers' | 'text'>,
  c: MatrixCase,
): Promise<void> {
  const bodyText = await readApiBody(res, c.path, 'scoped-credentials-matrix');
  expect(res.status(), c.reason).toBe(c.expectedStatus);
  // Match the real route's refusal, not just its status. Keep parsing and
  // comparisons in memory: neither JSON errors nor matcher diffs may echo
  // an untrusted body, field name or value into the evidence output.
  let body: unknown;
  try {
    body = JSON.parse(bodyText);
  } catch {
    // The fixed, names-only failure below also covers non-JSON responses.
  }
  const expected: Record<string, unknown> =
    c.expectedStatus === 401
      ? { error: 'check your email and try again' }
      : {
          code: c.expectedStatus === 403 ? 'forbidden' : 'not_found',
          message: c.expectedStatus === 403 ? 'insufficient scope' : 'not found',
          retryable: false,
        };
  const fields = typeof body === 'object' && body !== null && !Array.isArray(body)
    ? (body as Record<string, unknown>)
    : undefined;
  const requestId = fields?.request_id;
  if (
    !fields ||
    typeof requestId !== 'string' ||
    !/^[0-9a-f]{16}$/.test(requestId) ||
    Object.keys(fields).length !== Object.keys(expected).length + 1 ||
    !Object.entries(expected).every(([key, value]) => fields[key] === value)
  ) {
    throw new Error(
      '[scoped-credentials-matrix] expected application refusal fields (names only)',
    );
  }
}

function nativeBaseUrl(): string | null {
  const raw = (process.env.NATIVE_REST_BASE_URL || '').trim().replace(/\/+$/, '');
  if (!raw) return stagingBaseUrl('skip', 'scoped-credentials');
  if (!/^https:\/\//i.test(raw)) {
    throw new Error(
      '[scoped-credentials] NATIVE_REST_BASE_URL must be an https:// URL. ' +
        'Refusing to run against a non-TLS target.',
    );
  }
  accessHeaders();
  return raw;
}

function bearerHeaders(secret: string): Record<string, string> {
  return { ...accessHeaders(), Authorization: `Bearer ${secret}` };
}

/** Raw session value for cookie transport (names-only failure, never the value). */
function sessionValue(account: TestAccount | null): string {
  const value = account?.session;
  if (typeof value !== 'string' || value.trim() === '') {
    throw new Error(
      '[scoped-credentials] no authenticated account session (names only — no values logged).',
    );
  }
  return value;
}

/**
 * Session-cookie headers for the issuance surface (mint/revoke): the
 * privileged gate reads the session cookie plus the exact configured
 * Origin and ignores the Authorization bearer entirely.
 */
function privilegedHeaders(
  account: TestAccount | null,
  webBase: string,
): Record<string, string> {
  return {
    ...accessHeaders(),
    Cookie: `__Host-nntune-session=${sessionValue(account)}`,
    Origin: new URL(webBase).origin,
  };
}

/** Session-cookie headers for the list surface (ordinary session, no Origin gate). */
function sessionCookieHeaders(account: TestAccount | null): Record<string, string> {
  return {
    ...accessHeaders(),
    Cookie: `__Host-nntune-session=${sessionValue(account)}`,
  };
}

const sleep = (ms: number): Promise<void> =>
  new Promise((resolve) => setTimeout(resolve, ms));

/**
 * Issuance with bounded retry over transient store blips: the mint path
 * 500s when its session/credential store call fails, and a brief store
 * outage 500s every mint attempt inside a test window (observed on the
 * staging journey — two independent mints 500ing seconds after a healthy
 * mint, then recovery). Bounded to 3 attempts with ~5s/~10s waits (inside
 * the 120s test timeout), covering 500/503 only; any 4xx verdict fails
 * fast and is never retried. Intermediate bodies are never read (only the
 * 201 body is parsed); assertions name statuses only.
 */
async function mintCredential(
  request: APIRequestContext,
  nativeBase: string,
  mintHeaders: Record<string, string>,
  label: string,
  scopes: Scope[],
  context: string,
): Promise<{ secret: string; id: string }> {
  let lastStatus = 0;
  for (let attempt = 1; attempt <= 3; attempt += 1) {
    const res = await apiPost(
      request,
      `${nativeBase}${ISSUE_PATH}`,
      mintHeaders,
      { label, scopes, ttl_secs: 3600 },
      context,
    );
    lastStatus = res.status();
    assertNoAccessWall(
      { status: lastStatus, headers: res.headers(), bodyText: '', url: ISSUE_PATH },
      context,
    );
    if (lastStatus === 201) {
      const body = (await res.json()) as Record<string, unknown>;
      const secret = body.secret;
      const id = body.id;
      expect(typeof secret === 'string' && secret.length > 0, 'issuance returns a secret').toBe(
        true,
      );
      expect(
        (secret as string).startsWith('ntk_'),
        'display form carries the ntk_ class prefix',
      ).toBe(true);
      expect(typeof id === 'string', 'issuance returns an id').toBe(true);
      return { secret: secret as string, id: id as string };
    }
    if (lastStatus !== 500 && lastStatus !== 503) {
      break;
    }
    if (attempt < 3) {
      await sleep(attempt === 1 ? 5_000 : 10_000);
    }
  }
  expect(lastStatus, 'issuance must answer 201 (4xx fails fast; 500/503 retried 3x)').toBe(201);
  // Unreachable (the expect above throws on any non-201): satisfies the
  // return type only, never a second failure path.
  throw new Error('[scoped-credentials] unreachable issuance fallthrough (names only).');
}

test.describe('credential contract table (offline, no staging)', () => {
  test('scope vocabulary matches ADR 0010 exactly', () => {
    expect([...SCOPES]).toEqual([
      'library:read',
      'playlists:write',
      'plays:write',
      'stream:read',
      'ingest:submit',
      'requests:write',
    ]);
  });

  test('every scope has a canonical bearer route; session-only set is disjoint', () => {
    const bearerRoutes = new Set(
      Object.values(CANONICAL_ROUTE).map((r) => `${r.method} ${r.path}`),
    );
    expect(bearerRoutes.size).toBe(SCOPES.length);
    const bearerPaths = new Set(Object.values(CANONICAL_ROUTE).map((r) => r.path));
    for (const path of SESSION_ONLY_PATHS) {
      expect(bearerPaths.has(path), `${path} must not double as a bearer route`).toBe(false);
    }
    expect(SESSION_ONLY_PATHS).toContain(ISSUE_PATH);
  });

  test('contract table carries no secret material', () => {
    const table = JSON.stringify({ SCOPES, CANONICAL_ROUTE, SESSION_ONLY_PATHS, ISSUE_PATH });
    expect(table.includes('ntk_'), 'table must not embed credential values').toBe(false);
    for (const scope of SCOPES) {
      expect(scope.includes(' '), `scope ${scope} must be a single token`).toBe(false);
    }
  });

  test('bearer-only matrix pins explicit exact statuses per route and stage', () => {
    for (const [armed, playsOwn] of [[false, 401], [true, 403]] as const) {
      const matrix = bearerOnlyMatrix(armed);
      expect(
        matrix.map((c) => [c.credentialScope, c.method, c.path, c.expectedStatus]),
        `headless armed=${armed}`,
      ).toEqual([
        ['library:read', 'GET', '/v1/playlists', 404],
        ['plays:write', 'POST', '/v1/plays', playsOwn],
        ['library:read', 'POST', '/v1/plays', 403],
        ['plays:write', 'GET', '/v1/playlists', 403],
      ]);
      expect(new Set(matrix.map((c) => c.id)).size).toBe(matrix.length);
      expect(matrix.filter((c) => c.armDependent).map((c) => c.id)).toEqual(['plays-own']);
    }
    // Unknown arm: judged by the refusal it names, never accepting a grant.
    const playsOff = matrixCase(bearerOnlyMatrix(false), 'plays-own');
    const playsArmed = matrixCase(bearerOnlyMatrix(true), 'plays-own');
    for (const status of [200, 201, 401, 404, 500]) {
      expect(liveMatrixCase(playsOff, 'unknown', status).expectedStatus, `unknown ${status}`).toBe(401);
    }
    expect(liveMatrixCase(playsOff, 'unknown', 403).expectedStatus).toBe(403);
    expect(liveMatrixCase(playsArmed, 'off', 401)).toBe(playsArmed);
    expect(liveMatrixCase(playsOff, 'armed', 403)).toBe(playsOff);
    const search = matrixCase(bearerOnlyMatrix(false), 'search-own');
    expect(liveMatrixCase(search, 'unknown', 403)).toBe(search);
    // The arm is unknown only when the API did not deploy this run.
    expect(deployedHeadlessArm({ API_HEADLESS_PLAYBACK: 'true', API_DEPLOY_OUTCOME: 'deployed' })).toBe('armed');
    expect(deployedHeadlessArm({ API_HEADLESS_PLAYBACK: 'false', API_DEPLOY_OUTCOME: 'deployed' })).toBe('off');
    expect(deployedHeadlessArm({ API_DEPLOY_OUTCOME: 'unconfigured' })).toBe('unknown');
    expect(() => deployedHeadlessArm({ API_DEPLOY_OUTCOME: 'deployed' })).toThrow(/missing after a reported API deploy/);
    expect(() => deployedHeadlessArm({ API_HEADLESS_PLAYBACK: 'yes' })).toThrow(/must be empty, false or true/);
    const headers = bearerHeaders('SECRET_SENTINEL');
    expect(Object.keys(headers).some((k) => /^(cookie|origin)$/i.test(k))).toBe(false);
  });

  const requestId = '9abe527c11fdcd10';
  for (const c of BEARER_ONLY_MATRIX) {
    const response = (body: string): Pick<APIResponse, 'status' | 'headers' | 'text'> => ({
      status: () => c.expectedStatus,
      headers: () => ({ 'content-type': 'application/json' }),
      text: async () => body,
    });

    test(`matrix accepts genuine application refusal: ${c.id}`, async () => {
      const body =
        c.expectedStatus === 401
          ? { error: 'check your email and try again' }
          : {
              code: c.expectedStatus === 403 ? 'forbidden' : 'not_found',
              message: c.expectedStatus === 403 ? 'insufficient scope' : 'not found',
              retryable: false,
            };
      const valid = { ...body, request_id: requestId };
      await assertMatrixRefusal(response(JSON.stringify(valid)), c);
      const invalidBodies = [body, { ...valid, request_id: 'BODY_SENTINEL' }, { ...valid, extra: true }];
      for (const invalid of invalidBodies) {
        await expect(assertMatrixRefusal(response(JSON.stringify(invalid)), c)).rejects.toThrow(
          /^\[scoped-credentials-matrix\] expected application refusal fields \(names only\)$/,
        );
      }
    });

    if (c.expectedStatus === 401 || c.expectedStatus === 403) {
      test(`matrix rejects body-only Access wall: ${c.id}`, async () => {
        const wall = '<html>Cloudflare Access BODY_SENTINEL</html>';
        await expect(assertMatrixRefusal(response(wall), c)).rejects.toThrow(
          'hit the Cloudflare Access wall',
        );
      });
    }

    test(`matrix rejects non-application bodies with names-only diagnostics: ${c.id}`, async () => {
      const bodies = [
        '',
        '<html>BODY_SENTINEL</html>',
        'invalid-json-BODY_SENTINEL',
        'null',
        '[]',
        JSON.stringify({ code: 'BODY_SENTINEL', message: 'BODY_SENTINEL', retryable: false, request_id: requestId }),
        JSON.stringify({ error: 'BODY_SENTINEL', request_id: requestId }),
        JSON.stringify({ error: 'check your email and try again', grant: 'BODY_SENTINEL', request_id: requestId }),
        JSON.stringify({ code: 'forbidden', message: 'insufficient scope', retryable: true, request_id: requestId }),
      ];
      for (const body of bodies) {
        await expect(assertMatrixRefusal(response(body), c)).rejects.toThrow(
          'expected application refusal fields (names only)',
        );
        const error = await assertMatrixRefusal(response(body), c).catch((e: Error) => e);
        expect(error instanceof Error && !error.message.includes('BODY_SENTINEL')).toBe(true);
      }
    });
  }

  test('bearer headers carry the secret in one place only', () => {
    const headers = bearerHeaders('SECRET_SENTINEL');
    expect(headers.Authorization).toBe('Bearer SECRET_SENTINEL');
    const url = `${CANONICAL_ROUTE['library:read'].path}`;
    expect(url.includes('SECRET_SENTINEL'), 'secret must never be built into a URL').toBe(false);
    expect(url.includes('?'), 'credential routes take no query credentials').toBe(false);
  });
});

test.describe('staging credential lifecycle', () => {
  test('mint → scoped route 404 (gate passed) → revoke → 404 (fail closed)', async ({
    request,
  }) => {
    const webBase = stagingBaseUrl('skip', 'scoped-credentials-lifecycle');
    if (!webBase) {
      test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
      return;
    }
    const nativeBase = nativeBaseUrl();
    if (!nativeBase) {
      test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
      return;
    }
    const account = await tryMintTestAccount(request, webBase);
    if (!account) {
      test.skip(true, 'account seam unconfigured (no QA_AUTH_TOKEN) — lifecycle needs a session.');
      return;
    }
    requireApiAccount(account, 'scoped-credentials-lifecycle');
    // Issuance is session-cookie + exact Origin (the bearer header is
    // ignored there).
    const mintHeaders = {
      ...privilegedHeaders(account, webBase),
      'Content-Type': 'application/json',
    };
    const revokeHeaders = privilegedHeaders(account, webBase);

    // Mint a library:read credential (one-time secret). The helper
    // checks the access wall on every attempt and retries boundedly
    // over transient store-blip 500s.
    const { secret: secretValue, id: idValue } = await mintCredential(
      request,
      nativeBase,
      mintHeaders,
      'e2e-lifecycle',
      ['library:read'],
      'scoped-credentials-mint',
    );

    // Scoped route: the bearer passes the gate, then lands on the
    // documented 404 until the data routes land. Presented-but-invalid
    // bearers are the SAME plain 404 (uniform posture per ADR 0010 — a
    // distinct status would be a route-existence oracle), so 404 here
    // proves the gate passed only together with the wrong-scope 403
    // pinned in the matrix test below.
    const scoped = await apiGet(
      request,
      `${nativeBase}${CANONICAL_ROUTE['library:read'].path}`,
      bearerHeaders(secretValue),
      'scoped-credentials-use',
    );
    assertNoAccessWall(
      { status: scoped.status(), headers: scoped.headers(), bodyText: '', url: 'use' },
      'scoped-credentials-use',
    );
    expect(scoped.status(), 'in-scope bearer call passes the gate to the documented 404').toBe(
      404,
    );

    // Revoke via the session-cookie + Origin surface.
    const revokeRes = await request.delete(`${nativeBase}${ISSUE_PATH}/${idValue}`, {
      headers: revokeHeaders,
      timeout: 30_000,
      maxRedirects: 0,
    });
    expect(revokeRes.status(), 'revocation must answer 200 once implemented').toBe(200);

    // The revoked credential fails closed with the same plain 404 as a
    // header-absent caller (uniform posture per ADR 0010 — revoked,
    // expired, and unknown bearers must not disclose route existence;
    // only a valid credential on the wrong scope is the distinct 403) —
    // and the denial names nothing.
    const denied = await apiGet(
      request,
      `${nativeBase}${CANONICAL_ROUTE['library:read'].path}`,
      bearerHeaders(secretValue),
      'scoped-credentials-revoked',
    );
    expect(denied.status(), 'revoked credential must fail closed with 404').toBe(404);
    const deniedBody = await denied.text().catch(() => '');
    expect(deniedBody.includes(secretValue), 'denial must not echo the secret').toBe(false);
  });

  test('unscoped caller and session-cookie fallback both fail closed', async ({ request }) => {
    const webBase = stagingBaseUrl('skip', 'scoped-credentials-negative');
    if (!webBase) {
      test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
      return;
    }
    const nativeBase = nativeBaseUrl();
    if (!nativeBase) {
      test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
      return;
    }
    const target = `${nativeBase}${CANONICAL_ROUTE['library:read'].path}`;

    // No credential at all: header-absent callers skip the bearer gate
    // and land on the plain 404 until the data routes land (fail-closed
    // either way).
    const bare = await apiGet(request, target, accessHeaders(), 'scoped-credentials-bare');
    expect(bare.status(), 'bare call must fail closed with exactly 404').toBe(404);

    // Garbage bearer: an unknown credential is the same plain 404 as a
    // header-absent caller (uniform posture per ADR 0010 — only
    // wrong-scope is the distinct 403).
    const garbage = await apiGet(
      request,
      target,
      bearerHeaders('ntk_no-such-credential-000000000000000000000'),
      'scoped-credentials-garbage',
    );
    expect(garbage.status(), 'unknown credential must fail closed with 404').toBe(404);

    // Session cookie WITHOUT an Authorization bearer: credential routes
    // must not fall back to the cookie (plain 404 until the data routes
    // land with their session-or-bearer dispatch — fail-closed either way).
    const cookieOnly = await request.get(target, {
      headers: { ...accessHeaders(), Cookie: '__Host-nntune-session=e2e-synthetic-session' },
      timeout: 30_000,
      maxRedirects: 0,
    });
    expect(
      cookieOnly.status(),
      'cookie-only call on a credential route must fail closed with exactly 404',
    ).toBe(404);

    // Query-string bearer is rejected (query strings land in logs); with no
    // Authorization header the probe lands on the plain 404 until the data
    // routes land — fail-closed either way.
    const query = await apiGet(
      request,
      `${target}?apiKey=ntk_query-string-probe-00000000000000000`,
      accessHeaders(),
      'scoped-credentials-query',
    );
    expect(
      query.status(),
      'query-string credential must be rejected with exactly 404',
    ).toBe(404);
  });

  // Route/stage-specific matrix. Each leg mints its OWN credential (the
  // session cookie + exact Origin are used for MINT ONLY) and then calls
  // the route under test bearer-only: no Cookie, no Origin, on a fresh
  // request context so no stored cookie can leak in. Legs are independent
  // tests, so an own-scope failure never hides a wrong-scope result.
  // A 404/401 here is a route/stage verdict only; it is NOT acceptance of
  // grant issuance or of any native feature.
  for (const c of BEARER_ONLY_MATRIX) {
    test(`bearer-only ${c.name}`, async ({ request, playwright }) => {
      const webBase = stagingBaseUrl('skip', 'scoped-credentials-matrix');
      if (!webBase) {
        test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
        return;
      }
      const nativeBase = nativeBaseUrl();
      if (!nativeBase) {
        test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
        return;
      }
      const account = await tryMintTestAccount(request, webBase);
      if (!account) {
        test.skip(true, 'account seam unconfigured (no QA_AUTH_TOKEN) — matrix needs a session.');
        return;
      }
      requireApiAccount(account, 'scoped-credentials-matrix');

      // MINT ONLY uses the session surface (bounded retry over store blips).
      const { secret } = await mintCredential(
        request,
        nativeBase,
        { ...privilegedHeaders(account, webBase), 'Content-Type': 'application/json' },
        `e2e-matrix-${c.id}`,
        [c.credentialScope],
        'scoped-credentials-matrix-mint',
      );

      const bearerOnly = await playwright.request.newContext();
      try {
        const url = `${nativeBase}${c.path}`;
        const headers = bearerHeaders(secret);
        const res =
          c.method === 'GET'
            ? await apiGet(bearerOnly, url, headers, 'scoped-credentials-matrix')
            : await apiPost(
                bearerOnly,
                url,
                { ...headers, 'Content-Type': 'application/json' },
                {},
                'scoped-credentials-matrix',
              );
        await assertMatrixRefusal(res, liveMatrixCase(c, LIVE_HEADLESS_ARM, res.status()));
      } finally {
        await bearerOnly.dispose();
      }
    });
  }

  test('credential list and issuance surface never return secret material', async ({
    request,
  }) => {
    const webBase = stagingBaseUrl('skip', 'scoped-credentials-list');
    if (!webBase) {
      test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
      return;
    }
    const nativeBase = nativeBaseUrl();
    if (!nativeBase) {
      test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
      return;
    }
    const account = await tryMintTestAccount(request, webBase);
    if (!account) {
      test.skip(true, 'account seam unconfigured (no QA_AUTH_TOKEN) — list needs a session.');
      return;
    }
    requireApiAccount(account, 'scoped-credentials-list');
    // List is an ordinary session-cookie surface (no Origin gate, no bearer).
    const listHeaders = sessionCookieHeaders(account);

    // Issuance itself requires a session: bearer and anonymous callers fail.
    const anonIssue = await apiPost(
      request,
      `${nativeBase}${ISSUE_PATH}`,
      { ...accessHeaders(), 'Content-Type': 'application/json' },
      { label: 'e2e-anon', scopes: ['library:read'], ttl_secs: 60 },
      'scoped-credentials-anon-issue',
    );
    expect(
      [401, 403].includes(anonIssue.status()),
      'anonymous issuance must fail closed',
    ).toBe(true);

    const list = await apiGet(
      request,
      `${nativeBase}${ISSUE_PATH}`,
      listHeaders,
      'scoped-credentials-list',
    );
    expect(list.status(), 'credential list must answer 200 once implemented').toBe(200);
    const listBody = await list.text().catch(() => '');
    expect(listBody.includes('"secret"'), 'list must never carry a secret key').toBe(false);
    expect(listBody.includes('ntk_'), 'list must never carry display secrets').toBe(false);
  });
});
