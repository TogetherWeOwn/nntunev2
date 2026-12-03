import { expect, test } from '@playwright/test';

/**
 * A paywall closed without a user action (an auth boundary crossed in another
 * tab) restores focus the same way a dismissal does, instead of unmounting the
 * dialog and dropping focus to the body. All responses are synthetic.
 */
const T0 = new Date('2026-10-19T12:00:00Z');
const OK = { 'content-type': 'application/json' };

for (const key of ['nntune.auth.generation.v1', 'nntune.library.auth-transition.v1']) {
	test(`an open paywall closed by a ${key} storage event restores focus to its opener`, async ({ page }) => {
		await page.clock.install({ time: T0 });
		await page.route('**/v1/me/subscription', (route) => route.fulfill({
			status: 200, headers: OK,
			body: JSON.stringify({ state: 'active', planId: 'free', status: 'active', currentPeriodEnd: null, cancelAtPeriodEnd: false })
		}));
		await page.route('**/v1/me/usage', (route) => route.fulfill({
			status: 200, headers: OK,
			body: JSON.stringify({
				period: '2026-10', resetsAt: '2026-11-01T00:00:00.000Z', streamSecondsMonth: 0,
				concurrentNow: 0, libraryTracks: 0, ingestToday: 0
			})
		}));
		await page.route('**/v1/billing/portal', (route) => route.fulfill({
			status: 429, headers: { ...OK, 'Retry-After': '30' }, body: JSON.stringify({ code: 'rate_limited' })
		}));
		await page.clock.pauseAt(new Date(T0.getTime() + 300_000));
		await page.goto('/account/billing');
		const opener = page.getByRole('button', { name: 'Manage billing', exact: true });
		await opener.click();
		const dialog = page.getByRole('dialog');
		await expect(dialog).toBeVisible();

		// Another tab signed out or switched account.
		await page.evaluate((changed) => window.dispatchEvent(new StorageEvent('storage', { key: changed })), key);

		await expect(dialog).toBeHidden();
		await expect(opener).toBeFocused();
	});
}
