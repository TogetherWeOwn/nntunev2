import { test, expect, type Page } from '@playwright/test';
import { stagingBaseUrl } from '../helpers/access.js';
import { applyAccountToPage, requireApiAccount, tryMintTestAccount, waitForHydration } from '../helpers/accounts.js';

// Account settings journey: profile, notification and privacy choices and the audio settings are saved by
// the real API and read back after a reload, and "Download your data" delivers a zip.
test.skip(
  !process.env.STAGING_BASE_URL,
  'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.',
);

const saved = (page: Page) =>
  page.waitForResponse((r) => r.url().endsWith('/v1/me/settings') && r.request().method() === 'PUT');

test('profile, notifications, privacy and audio settings persist and the data export downloads', async ({
  page,
  request,
}) => {
  const baseURL = stagingBaseUrl('skip', 'account-settings');
  if (!baseURL) {
    test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
    return;
  }
  if (!process.env.QA_AUTH_TOKEN) {
    const reason = 'account settings needs QA_AUTH_TOKEN and the staging account seam.';
    if (process.env.CI) throw new Error(`[account-settings] ${reason}`);
    test.skip(true, reason);
  }
  const account = await tryMintTestAccount(request, baseURL);
  requireApiAccount(account, 'account-settings');
  await applyAccountToPage(page, account, baseURL);

  await page.goto(`${baseURL}/account/profile`, { waitUntil: 'domcontentloaded' });
  await waitForHydration(page, 'account-profile');
  await page.getByLabel('Country or region').selectOption('NZ');
  await page.getByLabel('Birthday').fill('1990-02-03');
  await page.getByLabel('Non-binary').check();
  await Promise.all([saved(page), page.getByRole('button', { name: 'Save' }).click()]);
  await page.reload();
  await expect(page.getByLabel('Country or region')).toHaveValue('NZ');
  await expect(page.getByLabel('Birthday')).toHaveValue('1990-02-03');
  await expect(page.getByLabel('Non-binary')).toBeChecked();

  await page.goto(`${baseURL}/account/notifications`, { waitUntil: 'domcontentloaded' });
  const news = page.getByRole('switch', { name: 'News about NNTune' });
  await expect(news).toBeEnabled();
  await Promise.all([saved(page), news.click()]);
  await page.reload();
  await expect(page.getByRole('switch', { name: 'News about NNTune' })).toHaveAttribute('aria-checked', 'true');

  await page.goto(`${baseURL}/account/privacy`, { waitUntil: 'domcontentloaded' });
  const tailored = page.getByRole('switch', { name: 'Tailored recommendations' });
  await expect(tailored).toBeEnabled();
  await Promise.all([saved(page), tailored.click()]);
  await page.reload();
  await expect(page.getByRole('switch', { name: 'Tailored recommendations' })).toHaveAttribute('aria-checked', 'false');
  const [download] = await Promise.all([
    page.waitForEvent('download'),
    page.getByRole('button', { name: 'Download your data' }).click(),
  ]);
  expect(download.suggestedFilename()).toMatch(/\.zip$/);

  await page.goto(`${baseURL}/settings`, { waitUntil: 'domcontentloaded' });
  const audio = page.getByTestId('settings-audio');
  await expect(audio.getByRole('radio', { name: /Data saver/ })).toBeEnabled();
  await Promise.all([saved(page), audio.getByRole('radio', { name: /Data saver/ }).check()]);
  await Promise.all([saved(page), audio.getByRole('switch', { name: 'Mono audio' }).click()]);
  await page.reload();
  await expect(audio.getByRole('radio', { name: /Data saver/ })).toBeChecked();
  await expect(audio.getByRole('switch', { name: 'Mono audio' })).toHaveAttribute('aria-checked', 'true');
});
