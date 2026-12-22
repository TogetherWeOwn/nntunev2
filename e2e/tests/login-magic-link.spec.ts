import { test, expect } from '@playwright/test';
import { uniqueTestEmail } from '../helpers/contract.js';
import { stagingBaseUrl } from '../helpers/access.js';
import {
  applyAccountToPage,
  retrieveStagedSignupCode,
  tryMintTestAccount,
  waitForHydration,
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
  if (process.env.CI) throw new Error(`[login-magic-link] ${reason}`);
  test.skip(true, reason);
}

test('returning user signs in with an emailed magic link and lands on the library', async ({
  page,
  request,
}) => {
  const baseURL = stagingBaseUrl('skip', 'login-magic-link');
  if (!baseURL) {
    test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
    return;
  }
  requireSeamToken('returning-user login');
  const minted = await tryMintTestAccount(request, baseURL);
  if (!minted) {
    throw new Error(
      '[login-magic-link] no minted account: the returning-user leg requires ' +
        'POST /api/test-accounts once QA_AUTH_TOKEN is set ' +
        '(names only — no values logged). See e2e/README.md.',
    );
  }
  await applyAccountToPage(page, null, baseURL);
  await page.goto(`${baseURL}/login`, { waitUntil: 'domcontentloaded', timeout: 30_000 });
  await waitForHydration(page, 'login');
  await expect(page.getByRole('heading', { level: 1 }), 'login page did not render').toContainText(
    'Sign in',
  );
  const emailField = page.locator('input[name="email"]');
  await expect(emailField, 'login email field not visible').toBeVisible({ timeout: 15_000 });
  await emailField.fill(minted.email);
  await page.getByRole('button', { name: /email me a sign-in link/i }).click();
  await expect(
    page.getByRole('status'),
    'login did not reach the generic sent state',
  ).toContainText(/check your inbox/i, { timeout: 15_000 });
  const code = await retrieveStagedSignupCode(request, baseURL, minted.email);
  if (!code) {
    throw new Error(
      '[login-magic-link] no staged login code: this returning-user step requires ' +
        'QA_AUTH_TOKEN plus the staging code-retrieval seam for example.test mailboxes ' +
        '(names only — no values logged). See e2e/README.md.',
    );
  }
  await page.goto(`${baseURL}/auth/magic?token=${encodeURIComponent(code)}`, {
    waitUntil: 'domcontentloaded',
    timeout: 30_000,
  });
  await waitForHydration(page, 'login-magic-link');
  const confirm = page.getByRole('button', { name: /sign in with this link/i });
  await expect(confirm, 'magic-link confirm not offered').toBeVisible({ timeout: 15_000 });
  await confirm.click();
  await expect(page, 'magic-link redeem did not land on the library').toHaveURL(/\/library/, {
    timeout: 30_000,
  });
  expect(page.url(), 'magic-link redeem did not land on the library').toContain('/library');
  await expect(
    page.getByRole('heading', { level: 1 }),
    'library heading not visible after magic-link sign-in',
  ).toContainText('Library', { timeout: 15_000 });
});

test('login shows the same generic sent state for an unknown address', async ({ page }) => {
  const baseURL = stagingBaseUrl('skip', 'login-generic-sent');
  if (!baseURL) {
    test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
    return;
  }
  await applyAccountToPage(page, null, baseURL);
  await page.goto(`${baseURL}/login`, { waitUntil: 'domcontentloaded', timeout: 30_000 });
  await waitForHydration(page, 'login');
  const emailField = page.locator('input[name="email"]');
  await expect(emailField, 'login email field not visible').toBeVisible({ timeout: 15_000 });
  await emailField.fill(uniqueTestEmail('e2e-unknown'));
  await page.getByRole('button', { name: /email me a sign-in link/i }).click();
  await expect(
    page.getByRole('status'),
    'login enumerated an unknown address instead of the generic sent state',
  ).toContainText(/check your inbox/i, { timeout: 15_000 });
});

test('login surfaces a generic error when the magic-link request fails', async ({ page }) => {
  const baseURL = stagingBaseUrl('skip', 'login-error');
  if (!baseURL) {
    test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
    return;
  }
  await applyAccountToPage(page, null, baseURL);
  await page.route('**/v1/auth/magic/start', async (route) => {
    await route.fulfill({
      status: 500,
      contentType: 'application/json',
      body: JSON.stringify({ error: 'internal' }),
    });
  });
  await page.goto(`${baseURL}/login`, { waitUntil: 'domcontentloaded', timeout: 30_000 });
  await waitForHydration(page, 'login');
  const emailField = page.locator('input[name="email"]');
  await expect(emailField, 'login email field not visible').toBeVisible({ timeout: 15_000 });
  await emailField.fill(uniqueTestEmail('e2e-error'));
  await page.getByRole('button', { name: /email me a sign-in link/i }).click();
  await expect(
    page.getByRole('alert'),
    'login did not surface the generic error state',
  ).toContainText(/something went wrong/i, { timeout: 15_000 });
});
