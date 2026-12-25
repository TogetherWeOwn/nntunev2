import { expect, test, type Page } from '@playwright/test';

async function mockBilling(
	page: Page,
	{
		streamSecondsMonth = 0,
		planId = 'plus' as string | null,
		status = 'active' as string | null,
		state = status === 'active' ? 'active' : 'lapsed',
		currentPeriodEnd = null as string | null,
		subscriptionStatus = 200,
		usageStatus = 200,
		canChangePlan = undefined as boolean | undefined,
		plans = null as Array<Record<string, unknown>> | null
	} = {}
): Promise<void> {
	await page.route('**/v1/**', (route) => route.abort());
	await page.route('**/v1/me/subscription', (route) =>
		route.fulfill({
			status: subscriptionStatus,
			contentType: 'application/json',
			body: JSON.stringify({
				state,
				planId,
				status,
				currentPeriodEnd,
				graceUntil: null,
				cancelAtPeriodEnd: false,
				canChangePlan
			})
		})
	);
	await page.route('**/v1/me/usage', (route) =>
		route.fulfill({
			status: usageStatus,
			contentType: 'application/json',
			body: JSON.stringify({
				period: '2026-10',
				streamSecondsMonth,
				resetsAt: '2026-11-01T00:00:00Z'
			})
		})
	);
	if (plans) {
		await page.route('**/v1/plans', (route) =>
			route.fulfill({
				contentType: 'application/json',
				body: JSON.stringify({ plans })
			})
		);
	}
}

function planRows(plusHours: number): Array<Record<string, unknown>> {
	return [
		{ id: 'free', priceCents: 0, streamHoursMonth: 0, maxConcurrentStreams: 1, selectable: false },
		{ id: 'plus', priceCents: 800, streamHoursMonth: plusHours, maxConcurrentStreams: 1, selectable: true },
		{ id: 'pro', priceCents: 1500, streamHoursMonth: 300, maxConcurrentStreams: 1, selectable: true },
		{ id: 'max', priceCents: 2500, streamHoursMonth: 750, maxConcurrentStreams: 1, selectable: true }
	];
}

for (const { label, options, notice } of [
	{
		label: 'signed out',
		options: { subscriptionStatus: 401, usageStatus: 401 },
		notice: 'Sign in to see your billing.'
	},
	{
		label: 'unconfirmed subscription',
		options: { subscriptionStatus: 503 },
		notice: "We couldn't confirm an active plan"
	},
	{
		label: 'paused subscription',
		options: { status: 'paused' },
		notice: 'Subscription is paused'
	},
	{
		label: 'active free plan (reserved row never entitled)',
		options: { planId: 'free' },
		notice: 'Subscription has no current payment'
	},
	{
		label: 'never subscribed',
		options: { planId: null, status: null, state: 'no_subscription' },
		notice: "You don't have a subscription yet"
	},
	{
		label: 'legacy stored trialing (folds to lapsed)',
		options: { status: 'trialing' },
		notice: 'Subscription is trialing'
	},
	{
		label: 'malformed subscription payload',
		options: { currentPeriodEnd: 'not-a-date' },
		notice: 'Could not load your subscription'
	},
	{
		label: 'no usage record',
		options: { usageStatus: 404 },
		notice: 'Current plan: Plus'
	}
]) {
	test(`monthly streaming meter stays suppressed for ${label}`, async ({ page }) => {
		await mockBilling(page, options);
		await page.goto('/account/billing');

		await expect(page.getByRole('heading', { name: 'Billing', exact: true })).toBeVisible();
		await expect(page.locator('main')).toContainText(notice);
		await expect(page.getByRole('progressbar')).toHaveCount(0);
		await expect(page.getByRole('heading', { name: /Usage for/ })).toHaveCount(0);
	});
}

// An owner-made plan has no client copy: it keeps its own name, and with no /v1/plans row there is no cap to meter.
test('an unknown plan id keeps its own name and shows no meter', async ({ page }) => {
	await mockBilling(page, { planId: 'unknown-plan' });
	await page.goto('/account/billing');

	await expect(page.locator('main')).toContainText('Current plan: unknown-plan');
	await expect(page.locator('main')).not.toContainText('Current plan: No plan');
	await expect(page.getByRole('progressbar')).toHaveCount(0);
});

test('meter and warnings score against the /v1/plans cap, not the mirror', async ({ page }) => {
	await mockBilling(page, { streamSecondsMonth: 90 * 3600, plans: planRows(200) });
	await page.goto('/account/billing');

	const meter = page.getByRole('progressbar', { name: 'Monthly streaming usage', exact: true });
	await expect(meter).toHaveAttribute('aria-valuetext', '90.0 of 200 hours used this month');
	await expect(meter).toHaveJSProperty('max', 200 * 3600);
	await expect(page.getByRole('listitem').filter({ has: meter })).toContainText(
		'Streaming: 90.0 / 200 hrs (45%)'
	);
	await expect(page.locator('main')).not.toContainText("You've crossed 80%");
	const shown = await page.evaluate(() => localStorage.getItem('nntune:usage-warning:2026-10:80'));
	expect(shown).toBeNull();
});

test('a capped member who cannot change plans is offered no upgrade', async ({ page }) => {
	await mockBilling(page, { streamSecondsMonth: 120 * 3600, canChangePlan: false, plans: planRows(120) });
	await page.goto('/account/billing');

	const usage = page.getByRole('region', { name: 'Usage for 2026-10' });
	await expect(usage).toContainText('Streaming: 120.0 / 120 hrs (100%)');
	await expect(usage).toContainText('New playback pauses until your hours reset');
	await expect(usage).toContainText('Resets 1 Nov, 00:00 UTC');
	await expect(page.locator('main')).not.toContainText(/upgrade/i);
});
