import { expect, test } from '@playwright/test';

/**
 * A paywall closed without a user action (an auth boundary crossed in another
 * tab, or the track-request quota coming back) restores focus the same way a
 * dismissal does, instead of unmounting the dialog and dropping focus to the
 * body. All responses are synthetic.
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

test('a track-request paywall withdrawn by the monthly reset restores focus to its Request button', async ({ page }) => {
	// An hour before a real UTC month boundary.
	const resetsAt = Date.UTC(2026, 10, 1) / 1000;
	await page.clock.install({ time: new Date((resetsAt - 3600) * 1000) });
	const binding = `${'b'.repeat(42)}A`;
	const release = '0f2b8e5c-1c2d-4e3f-9a8b-7c6d5e4f3a21';
	const quota = (used: number, resets_at = resetsAt, limit = 5) =>
		({ limit, used, remaining: Math.max(0, limit - used), resets_at });
	let phase: 'open' | 'spent' | 'reset' = 'open';
	const served = { spent: 0, reset: 0, releases: 0 };
	const json = (body: unknown, status = 200, headers: Record<string, string> = {}) =>
		({ status, headers: { ...OK, ...headers }, body: JSON.stringify(body) });
	await page.route('**/v1/me/likes/session', (route) => route.fulfill(json({ session_binding: binding })));
	await page.route('**/v1/me/track-requests', (route) => {
		if (phase !== 'open') served[phase] += 1;
		return route.fulfill(json({
			eligible: true, requests: [], session_binding: binding,
			quota: phase === 'open' ? quota(4) : phase === 'spent' ? quota(5) : quota(0, Date.UTC(2026, 11, 1) / 1000)
		}));
	});
	await page.route('**/v1/track-requests/search', (route) => route.fulfill(json({
		releases: [{ mbid: release, title: 'Low Tide', artist_name: null, year: null }]
	})));
	await page.route('**/v1/track-requests/release', (route) => {
		served.releases += 1;
		return route.fulfill(json({
			release: { mbid: release, title: 'Low Tide', artist_name: null, year: null, available: false }, tracks: []
		}));
	});
	await page.route('**/v1/track-requests', (route) => {
		phase = 'spent';
		return route.fulfill(json({ code: 'plan_limit_exceeded', message: 'plan limit reached', retryable: false }, 402, {
			'x-plan-limit': 'track_requests_month=5', 'x-plan-reset': 'next-utc-month'
		}));
	});
	await page.goto('/requests');
	await page.getByRole('searchbox', { name: 'Search releases by title or artist' }).fill('low tide');
	await page.getByRole('button', { name: 'Search', exact: true }).click();
	await page.getByRole('button', { name: 'Low Tide' }).click();
	const opener = page.getByRole('button', { name: 'Request: Low Tide', exact: true });
	await opener.click();
	const dialog = page.getByRole('dialog');
	await expect(dialog).toBeVisible();
	// Let the post-402 refresh settle on the spent quota (summary, then the release) before the reset.
	await expect.poll(() => served.spent).toBe(1);
	await expect.poll(() => served.releases).toBe(2);
	await expect(page.getByText('Working…')).toHaveCount(0);
	await expect(dialog).toBeVisible();

	// The month turns over while the dialog is open: only the page's reset refresh can withdraw it.
	phase = 'reset';
	await page.clock.fastForward(3_600_000 + 2_000);

	await expect.poll(() => served.reset).toBeGreaterThan(0);
	await expect(dialog).toBeHidden();
	await expect(opener).toBeFocused();
	expect(served.spent).toBe(1);
});
