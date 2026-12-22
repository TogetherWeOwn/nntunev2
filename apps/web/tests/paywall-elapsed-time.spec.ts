import { expect, test, type Page } from '@playwright/test';

const T0 = new Date('2026-10-18T12:00:00Z');
const PAUSE_AFTER_MS = 5 * 60_000;

async function collectPaywallEvents(page: Page): Promise<void> {
	await page.addInitScript(() => {
		const bucket: Array<Record<string, unknown>> = [];
		(window as unknown as { __paywallEvents: typeof bucket }).__paywallEvents = bucket;
		window.addEventListener('usage_limit_paywall_shown', (event) => {
			bucket.push((event as CustomEvent).detail as Record<string, unknown>);
		});
	});
}

async function paywallEvents(page: Page): Promise<Array<Record<string, unknown>>> {
	return page.evaluate(
		() => (window as unknown as { __paywallEvents: Array<Record<string, unknown>> }).__paywallEvents
	);
}

async function installClock(page: Page): Promise<void> {
	await page.clock.install({ time: T0 });
}

async function pauseClock(page: Page): Promise<void> {
	await page.clock.pauseAt(new Date(T0.getTime() + PAUSE_AFTER_MS));
}

const USAGE_OK = {
	period: '2026-10',
	resetsAt: '2026-11-01T00:00:00.000Z',
	streamSecondsMonth: 0,
	concurrentNow: 0,
	libraryTracks: 0,
	ingestToday: 0
};

async function showBillingPaywall(
	page: Page,
	retryAfter: string | null
): Promise<{ requests: () => number }> {
	let subscriptionCalls = 0;
	await page.route('**/v1/me/subscription', async (route) => {
		subscriptionCalls += 1;
		await route.fulfill({
			status: 429,
			headers: {
				'content-type': 'application/json',
				...(retryAfter === null ? {} : { 'Retry-After': retryAfter })
			},
			body: JSON.stringify({ code: 'rate_limited', message: 'limit reached' })
		});
	});
	await page.route('**/v1/me/usage', (route) =>
		route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(USAGE_OK) })
	);
	await pauseClock(page);
	await page.goto('/account/billing');
	await expect(page.getByRole('dialog')).toBeVisible();
	return { requests: () => subscriptionCalls };
}

test('45s wait counts elapsed time: one callback after a 60s jump permits retry', async ({
	page
}) => {
	await installClock(page);
	await collectPaywallEvents(page);
	const billing = await showBillingPaywall(page, '45');

	const countdown = page.getByTestId('paywall-countdown');
	await expect(countdown).toHaveText('Try again in 45 seconds.');

	await expect(countdown).toHaveAttribute('role', 'timer');
	expect(await countdown.getAttribute('aria-live')).toBeNull();

	await page.clock.fastForward(10_000);
	await expect(countdown).toHaveText('Try again in 35 seconds.');

	// Like a tab waking from suspension, fastForward fires each due timer at most once after the clock jumps.
	await page.clock.fastForward(50_000);
	await expect(countdown).toHaveText('You can try again now.');

	const events = await paywallEvents(page);
	expect(events).toHaveLength(1);
	expect(events[0]).toMatchObject({
		kind: 'retryable',
		status: 429,
		code: 'rate_limited',
		retryAfterSeconds: 45
	});
	expect(billing.requests()).toBe(1);
});

test('unknown wait keeps current copy, shows no countdown, and never auto-retries', async ({
	page
}) => {
	await installClock(page);
	await collectPaywallEvents(page);
	const billing = await showBillingPaywall(page, null);

	const dialog = page.getByRole('dialog');
	await expect(dialog).toContainText('Please slow down a little');
	await expect(dialog.getByRole('link', { name: /upgrade/i })).toHaveAttribute('href', '/pricing');
	await expect(page.getByTestId('paywall-countdown')).toHaveCount(0);

	await page.clock.fastForward(60_000);
	await expect(page.getByTestId('paywall-countdown')).toHaveCount(0);
	expect(billing.requests()).toBe(1);

	await dialog.getByRole('button', { name: /not now/i }).click();
	await expect(dialog).toBeHidden();
	await expect(page).toHaveURL(/\/account\/billing\/?$/);
});

test('zero wait reads try-again-now and never counts negative', async ({ page }) => {
	await installClock(page);
	await collectPaywallEvents(page);
	await showBillingPaywall(page, '0');

	const countdown = page.getByTestId('paywall-countdown');
	await expect(countdown).toHaveText('You can try again now.');

	await page.clock.fastForward(120_000);
	await expect(countdown).toHaveText('You can try again now.');
	await expect(page.getByRole('dialog')).not.toContainText(/-\d+ seconds/);
});

test('dismissed paywall stays gone: its timer is disposed with the modal', async ({ page }) => {
	const pageErrors: string[] = [];
	page.on('pageerror', (err) => pageErrors.push(String(err)));

	await installClock(page);
	await collectPaywallEvents(page);
	const billing = await showBillingPaywall(page, '45');
	await expect(page.getByTestId('paywall-countdown')).toHaveText('Try again in 45 seconds.');

	await page.getByRole('dialog').getByRole('button', { name: /not now/i }).click();
	await expect(page.getByRole('dialog')).toHaveCount(0);

	await page.clock.fastForward(120_000);
	await expect(page.getByRole('dialog')).toHaveCount(0);
	await expect(page.getByTestId('paywall-countdown')).toHaveCount(0);
	expect(await paywallEvents(page)).toHaveLength(1);
	expect(billing.requests()).toBe(1);
	expect(pageErrors).toEqual([]);
});
