import { test, expect, request as playwrightRequest } from '@playwright/test';
import { API, TESTIDS } from '../helpers/contract.js';
import {
  accessHeaders,
  assertAccessWall,
  assertNoAccessWall,
  stagingBaseUrl,
} from '../helpers/access.js';
import { anonymousApiGet, anonymousGet, apiGet, applyAccountToPage } from '../helpers/accounts.js';
import { assertPromotionReady } from '../helpers/readiness.js';

test.skip(
  !process.env.STAGING_BASE_URL,
  'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.',
);

test.describe('staging synthetic smoke', () => {
  test('GET /api/health reports ok:true (version optional until the app ships it)', async ({
    request,
  }) => {
    const baseURL = stagingBaseUrl('skip', 'health');
    if (!baseURL) {
      test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
      return;
    }
    const started = Date.now();
    const res = await apiGet(request, `${baseURL}${API.health}`, accessHeaders(), 'health');
    const bodyText = await res.text().catch(() => '');
    assertNoAccessWall(
      { status: res.status(), headers: res.headers(), bodyText, url: `${baseURL}${API.health}` },
      'health',
    );
    expect(res.status(), `health body: ${bodyText.slice(0, 500)}`).toBe(200);
    const body = JSON.parse(bodyText) as Record<string, unknown>;
    expect(body.ok, `health body: ${bodyText.slice(0, 500)}`).toBe(true);
    if (body.version !== undefined) {
      expect(
        typeof body.version === 'string' && body.version.length > 0,
        `health version must be a non-empty string when present, got: ${bodyText.slice(0, 500)}`,
      ).toBe(true);
    }
    expect(Date.now() - started).toBeLessThan(2000);
  });

  test('GET /api/ready is promotion-ready (200 JSON {ok:true} only)', async ({ request }) => {
    const baseURL = stagingBaseUrl('skip', 'ready');
    if (!baseURL) {
      test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
      return;
    }
    const res = await apiGet(request, `${baseURL}${API.ready}`, accessHeaders(), 'ready');
    const bodyText = await res.text().catch(() => '');
    const readyProbe = {
      status: res.status(),
      headers: res.headers(),
      bodyText,
      url: `${baseURL}${API.ready}`,
    };
    assertNoAccessWall(readyProbe, 'ready');
    assertPromotionReady(readyProbe, 'ready');
  });

  test('GET /api/health without Access credentials is denied by Access', async () => {
    const baseURL = stagingBaseUrl('skip', 'health-anonymous');
    if (!baseURL) {
      test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
      return;
    }
    const probe = await anonymousApiGet(`${baseURL}${API.health}`, 'health-anonymous');
    assertAccessWall(probe, 'health-anonymous');
  });

  test('GET /api/ready without Access credentials is denied by Access', async () => {
    const baseURL = stagingBaseUrl('skip', 'ready-anonymous');
    if (!baseURL) {
      test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
      return;
    }
    const probe = await anonymousApiGet(`${baseURL}${API.ready}`, 'ready-anonymous');
    assertAccessWall(probe, 'ready-anonymous');
  });

  test('GET / serves the app shell behind Access', async ({ page }) => {
    const baseURL = stagingBaseUrl('skip', 'app-shell');
    if (!baseURL) {
      test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
      return;
    }
    await applyAccountToPage(page, null, baseURL);
    const response = await page.goto(baseURL, { waitUntil: 'domcontentloaded', timeout: 30_000 });
    expect(response, 'no HTTP response for app shell').not.toBeNull();
    const bodyText = await page.content();
    const headers: Record<string, string> = {};
    for (const [k, v] of Object.entries(response?.headers() ?? {})) headers[k] = v;
    assertNoAccessWall(
      { status: response?.status() ?? 0, headers, bodyText, url: baseURL },
      'app-shell',
    );
    expect(response?.status(), 'app shell did not return 200 — is the frontend deployed?').toBe(
      200,
    );
    const appRoot = page.getByTestId(TESTIDS.appRoot);
    if ((await appRoot.count()) > 0) {
      await expect(appRoot, 'data-testid="app-root" present but not visible').toBeVisible({
        timeout: 15_000,
      });
    } else {
      await expect(
        page.getByRole('heading', { level: 1 }),
        'neither data-testid="app-root" nor the NNTune landing heading rendered',
      ).toContainText('NNTune', { timeout: 15_000 });
    }
  });

  test('anonymous GET / (no credentials) is denied by Access, not served the app shell', async () => {
    const baseURL = stagingBaseUrl('skip', 'access-anonymous');
    if (!baseURL) {
      test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
      return;
    }
    const anonymous = await playwrightRequest.newContext();
    try {
      const res = await anonymousGet(anonymous, `${baseURL}/`);
      const bodyText = await res.text().catch(() => '');
      const probe = { status: res.status(), headers: res.headers(), bodyText, url: baseURL };
      await res.dispose().catch(() => {});
      assertAccessWall(probe, 'access-anonymous');
      expect(
        probe.status,
        'anonymous app-shell request returned 200 instead of an Access denial',
      ).not.toBe(200);
    } finally {
      await anonymous.dispose();
    }
  });
});
