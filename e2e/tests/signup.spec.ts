import { randomUUID } from 'node:crypto';
import { test, expect } from '@playwright/test';
import { stagingBaseUrl } from '../helpers/access.js';
import { API, TESTIDS } from '../helpers/contract.js';
import {
  annotateSignupPath,
  applyAccountToPage,
  submitPublicUiSignup,
  tryMintTestAccount,
  waitForHydration,
} from '../helpers/accounts.js';

test.skip(
  !process.env.STAGING_BASE_URL,
  'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.',
);

test.describe.serial('signup → library', () => {
  test('signup creates an account and lands on the library', async ({ page, request }, testInfo) => {
    const baseURL = stagingBaseUrl('skip', 'signup');
    if (!baseURL) {
      test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
      return;
    }
    const minted = await tryMintTestAccount(request, baseURL);
    annotateSignupPath(testInfo, minted);
    await applyAccountToPage(page, minted, baseURL);
    if (minted?.viaApi) {
      await page.goto(`${baseURL}/library`, {
        waitUntil: 'domcontentloaded',
        timeout: 30_000,
      });
      await waitForHydration(page, 'signup');
      await expect(page, 'library not reachable after API signup').toHaveURL(/\/library/, {
        timeout: 15_000,
      });
      await expect(
        page.getByRole('heading', { level: 1 }),
        'library heading not visible after API signup',
      ).toContainText('Library', { timeout: 15_000 });
      return;
    }

    await submitPublicUiSignup(page, baseURL);
  });
});

test('public UI signup succeeds even when the test-account seam is configured', async ({ page }, testInfo) => {
  const baseURL = stagingBaseUrl('skip', 'ui-signup');
  if (!baseURL) {
    test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
    return;
  }
  await applyAccountToPage(page, null, baseURL);
  await submitPublicUiSignup(page, baseURL, testInfo.retry);
});

test('signup rejects an unknown invite code before the emailed-code step', async ({ page }) => {
  const baseURL = stagingBaseUrl('skip', 'invite-rejection');
  if (!baseURL) throw new Error('STAGING_BASE_URL is empty after normalization.');
  await applyAccountToPage(page, null, baseURL);
  await page.goto(`${baseURL}/signup`);
  await waitForHydration(page, 'invite-rejection');
  await page.getByTestId(TESTIDS.signupEmail).fill(`e2e-invite-${randomUUID()}@example.test`);
  await page.locator('#signup-invite').fill('AAAAAAAAAAAAAAAAAAAAAA');
  const refusal = page.waitForResponse((response) => new URL(response.url()).pathname === API.authStarts[0]);
  await page.getByTestId(TESTIDS.signupSubmit).click();
  const response = await refusal;
  expect(response.status()).toBe(401);
  expect(await response.json()).toMatchObject({ code: 'invalid_invite', retryable: false });
  await expect(page.getByTestId(TESTIDS.signupError)).toBeVisible();
});
