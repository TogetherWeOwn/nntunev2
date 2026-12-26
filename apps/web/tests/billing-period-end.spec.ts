import { expect, test } from '@playwright/test';

const PERIOD_END = '2026-11-15T12:00:00Z';

test('billing hides an earlier account statement and reloads under the replacement session', async ({ page }) => {
	let planId = 'pro';
	await page.route('**/v1/me/subscription', (route) => route.fulfill({ json: {
		state: 'active', planId, status: 'active', currentPeriodEnd: PERIOD_END,
		graceUntil: null, cancelAtPeriodEnd: false
	} }));
	await page.route('**/v1/me/usage', (route) => route.fulfill({ json: {
		period: '2026-10', streamSecondsMonth: 3600, resetsAt: '2026-11-01T00:00:00Z'
	} }));
	await page.route('**/v1/plans', (route) => route.fulfill({ json: { plans: [] } }));
	await page.goto('/account/billing');

	const earlier = page.getByRole('heading', { name: 'Current plan: Pro' });
	await expect(earlier).toBeVisible();
	planId = 'plus';
	await page.evaluate(() => {
		const key = 'nntune.auth.generation.v1';
		localStorage.setItem(key, 'replacement-session');
		window.dispatchEvent(new StorageEvent('storage', { key }));
	});
	await expect(earlier).toHaveCount(0);
	await expect(page.getByRole('button', { name: 'Manage billing', exact: true })).toHaveCount(0);
	await page.getByRole('button', { name: 'Retry' }).click();
	await expect(page.getByRole('heading', { name: 'Current plan: Plus' })).toBeVisible();
});

test('Back from the billing portal reads the plan again and frees the button', async ({ page }) => {
	let status = 'past_due';
	await page.route('**/v1/me/subscription', (route) => route.fulfill({ json: {
		state: 'active', planId: 'pro', status, currentPeriodEnd: PERIOD_END,
		graceUntil: null, cancelAtPeriodEnd: false
	} }));
	await page.route('**/v1/me/usage', (route) => route.fulfill({ json: {
		period: '2026-10', streamSecondsMonth: 3600, resetsAt: '2026-11-01T00:00:00Z'
	} }));
	await page.route('**/v1/plans', (route) => route.fulfill({ json: { plans: [] } }));
	await page.route('**/v1/billing/portal', (route) => route.fulfill({ json: {
		url: 'https://billing.stripe.com/p/session_fixture'
	} }));
	// A 204 leaves this document in place, as it is when Back restores it.
	await page.route('https://billing.stripe.com/**', (route) => route.fulfill({ status: 204 }));

	await page.goto('/account/billing');
	await expect(page.getByText('Your last payment failed')).toBeVisible();
	await page.getByRole('button', { name: 'Manage billing to resolve' }).click();
	await expect(page.getByRole('button', { name: 'Opening…' })).toBeDisabled();

	status = 'active';
	await page.evaluate(() => window.dispatchEvent(new PageTransitionEvent('pageshow', { persisted: true })));
	await expect(page.getByRole('button', { name: 'Manage billing', exact: true })).toBeEnabled();
	await expect(page.getByText('Your last payment failed')).toHaveCount(0);
});

test('Back from the billing portal across a month rollover clears the old usage warning', async ({ page }) => {
	let usage = { period: '2026-10', streamSecondsMonth: 90 * 3600, resetsAt: '2026-11-01T00:00:00Z' };
	await page.route('**/v1/me/subscription', (route) => route.fulfill({ json: {
		state: 'active', planId: 'plus', status: 'active', currentPeriodEnd: PERIOD_END,
		graceUntil: null, cancelAtPeriodEnd: false
	} }));
	await page.route('**/v1/me/usage', (route) => route.fulfill({ json: usage }));
	await page.route('**/v1/plans', (route) => route.fulfill({ json: { plans: [
		{ id: 'plus', priceCents: 800, streamHoursMonth: 100, maxConcurrentStreams: 1, selectable: false }
	] } }));
	await page.route('**/v1/billing/portal', (route) => route.fulfill({ json: {
		url: 'https://billing.stripe.com/p/session_fixture'
	} }));
	// A 204 leaves this document in place, as it is when Back restores it.
	await page.route('https://billing.stripe.com/**', (route) => route.fulfill({ status: 204 }));

	await page.goto('/account/billing');
	await expect(page.getByRole('heading', { name: 'Usage for 2026-10' })).toBeVisible();
	await expect(page.getByText("You've crossed 80% of your Plus listening hours this month.")).toBeVisible();

	await page.getByRole('button', { name: 'Manage billing', exact: true }).click();
	await expect(page.getByRole('button', { name: 'Opening…' })).toBeDisabled();

	usage = { period: '2026-11', streamSecondsMonth: 0, resetsAt: '2026-12-01T00:00:00Z' };
	await page.evaluate(() => window.dispatchEvent(new PageTransitionEvent('pageshow', { persisted: false })));
	await expect(page.getByRole('button', { name: 'Opening…' })).toBeDisabled();
	await expect(page.getByText("You've crossed 80% of your Plus listening hours this month.")).toBeVisible();

	await page.evaluate(() => window.dispatchEvent(new PageTransitionEvent('pageshow', { persisted: true })));
	await expect(page.getByRole('heading', { name: 'Usage for 2026-11' })).toBeVisible();
	await expect(page.getByText(/Streaming:\s*0\.0 \/ 100 hrs\s*\(0%\)/)).toBeVisible();
	await expect(page.getByRole('button', { name: 'Manage billing', exact: true })).toBeEnabled();
	await expect(page.getByText(/crossed \d+% of your Plus listening hours/)).toHaveCount(0);
});

for (const viewport of [{ width: 1280, height: 800 }, { width: 390, height: 844 }]) {
	test.describe(`${viewport.width}px billing period-end copy`, () => {
		test.use({ viewport, locale: 'en-US', timezoneId: 'America/Los_Angeles' });

		for (const status of ['active', 'trialing', 'canceled', 'paused', 'unpaid', 'incomplete_expired']) {
			const periodEnds = [
				{
					label: 'dated',
					currentPeriodEnd: PERIOD_END,
					displayDate: '11/15/2026',
					cancelAtPeriodEnd: status === 'active'
				},
				{ label: 'null', currentPeriodEnd: null, displayDate: '', cancelAtPeriodEnd: false }
			];
			if (status === 'active') {
				periodEnds.push(
					{
						label: 'date-only',
						currentPeriodEnd: '2026-11-15',
						displayDate: '11/14/2026',
						cancelAtPeriodEnd: false
					},
					{
						label: 'offset',
						currentPeriodEnd: '2026-11-15T00:30:00-02:00',
						displayDate: '11/14/2026',
						cancelAtPeriodEnd: false
					}
				);
			}
			for (const { label, currentPeriodEnd, displayDate, cancelAtPeriodEnd } of periodEnds) {
				test(`${status} with ${label} period end`, async ({ page }, testInfo) => {
					const calls: Array<{ path: string; method: string }> = [];
					const confirmed = status === 'active';
					const paidPilot = confirmed && cancelAtPeriodEnd;
					await page.route('**/v1/**', (route) => {
						const path = new URL(route.request().url()).pathname;
						if (path === '/v1/me/playlists') return route.fulfill({ json: { folders: [], playlists: [] } });
						calls.push({ path, method: route.request().method() });
						if (path === '/v1/me/subscription') {
							return route.fulfill({ json: {
								state: confirmed ? 'active' : 'lapsed',
								planId: 'pro', status, currentPeriodEnd,
								graceUntil: null, cancelAtPeriodEnd, ...(paidPilot && { canChangePlan: false })
							} });
						}
						if (path === '/v1/me/usage') {
							return route.fulfill({ json: {
								period: '2026-10', streamSecondsMonth: 50 * 3600,
								resetsAt: '2026-11-01T00:00:00Z'
							} });
						}
						if (path === '/v1/plans') {
							return route.fulfill({ json: { plans: [
								{ id: 'free', priceCents: 0, streamHoursMonth: 0, maxConcurrentStreams: 1, selectable: false },
								{ id: 'plus', priceCents: 800, streamHoursMonth: 100, maxConcurrentStreams: 1, selectable: true },
								{ id: 'pro', priceCents: 1500, streamHoursMonth: paidPilot ? 301 : 300, maxConcurrentStreams: 1, selectable: !paidPilot },
								{ id: 'max', priceCents: 2500, streamHoursMonth: 750, maxConcurrentStreams: 1, selectable: true }
							] } });
						}
						return route.fulfill({ status: 503, json: { message: 'Fixture portal unavailable' } });
					});

					await page.goto('/account/billing');
					const plan = page.getByRole('region', { name: 'Current plan: Pro', exact: true });
					await expect(plan).toContainText(`Status: ${status}`);
					const screenshot = testInfo.outputPath('billing-page.png');
					await page.screenshot({ path: screenshot, fullPage: true });
					await testInfo.attach('billing-page', { path: screenshot, contentType: 'image/png' });
					await expect(plan).not.toContainText(/renews/i);
					const periodEnd = plan.locator('time');
					if (currentPeriodEnd) {
						await expect(plan).toContainText(`period ends ${displayDate}`);
						await expect(periodEnd).toHaveText(displayDate);
						await expect(periodEnd).toHaveAttribute('datetime', currentPeriodEnd);
					} else {
						await expect(plan).not.toContainText('period ends');
						await expect(periodEnd).toHaveCount(0);
					}
					if (cancelAtPeriodEnd) {
						await expect(plan).toContainText('· cancels at period end');
					} else {
						await expect(plan).not.toContainText('cancels at period end');
					}
					await expect(plan).not.toContainText('trial ends');
					await expect(page.getByRole('heading', { name: 'Usage for 2026-10' })).toHaveCount(confirmed ? 1 : 0);
					const manage = page.getByRole('button', {
						name: confirmed ? 'Manage billing' : 'Manage billing to resolve', exact: true
					});
					await expect(manage).toBeEnabled();
					await expect(page.getByRole('button', { name: 'Retry', exact: true })).toHaveCount(0);
					await expect.poll(() => calls.length).toBe(3);
					if (paidPilot) await expect(page.getByText(/50\.0 \/ 301 hrs/)).toBeVisible();
					await expect(page.getByRole('button', { name: 'Upgrade to max' })).toHaveCount(confirmed && !paidPilot ? 1 : 0);
					expect(calls).toEqual([
						{ path: '/v1/me/subscription', method: 'GET' },
						{ path: '/v1/me/usage', method: 'GET' },
						{ path: '/v1/plans', method: 'GET' }
					]);

					await manage.click();
					await expect(page.getByRole('alert').filter({ hasText: 'Fixture portal unavailable' })).toBeVisible();
					await expect(manage).toBeEnabled();
					expect(calls).toEqual([
						{ path: '/v1/me/subscription', method: 'GET' },
						{ path: '/v1/me/usage', method: 'GET' },
						{ path: '/v1/plans', method: 'GET' },
						{ path: '/v1/billing/portal', method: 'POST' }
					]);
				});
			}
		}
	});
}
