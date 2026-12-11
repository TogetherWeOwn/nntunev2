import { test, expect } from '@playwright/test';
import { stagingBaseUrl } from '../helpers/access.js';
import {
  annotateSignupPath,
  applyAccountToPage,
  submitPublicUiSignupToBilling,
} from '../helpers/accounts.js';

test.skip(
  !process.env.STAGING_BASE_URL,
  'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.',
);

test('public UI signup with virtual authenticator reaches billing', async ({
  page,
  request,
}, testInfo) => {
  const baseURL = stagingBaseUrl('skip', 'billing-arrival');
  if (!baseURL) {
    test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
    return;
  }
  if (!process.env.QA_AUTH_TOKEN) {
    const reason =
      'billing-arrival needs QA_AUTH_TOKEN + POST /api/test-codes ' +
      '(staging code seam) — refusing to pass silently on CI.';
    if (process.env.CI) throw new Error(`[billing-arrival] ${reason}`);
    test.skip(true, reason);
    return;
  }
  annotateSignupPath(testInfo, null);
  await applyAccountToPage(page, null, baseURL);
  await submitPublicUiSignupToBilling(page, request, baseURL, testInfo.retry);
  expect(page.url(), 'public UI signup did not land on billing').toContain('/account/billing');
  await expect(
    page.getByRole('heading', { level: 1 }),
    'billing heading not visible after public UI signup',
  ).toContainText('Billing', { timeout: 15_000 });
  await expect(page.getByText('to see your billing.', { exact: false })).toHaveCount(0);
  await expect(page.getByRole('link', { name: 'See plans', exact: true })).toBeVisible();
});
