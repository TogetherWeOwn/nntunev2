import { expect, test, type Page } from '@playwright/test';

/**
 * Acceptance: the paywall retry countdown must count *elapsed wall-clock
 * time* from a per-model deadline, not interval callbacks.
 *
 * A suspended tab (or a throttled background timer) does not replay every
 * missed 1s callback when it wakes: the browser fires the interval roughly
 * once and `Date.now()` has already jumped. Playwright's
 * `clock.fastForward` models exactly that — "only fires due timers at most
 * once … equivalent to user closing the laptop lid for a while" — so a
 * 60s jump during a 45s wait must land on "You can try again now.", not
 * on "Try again in 44 seconds.".
 *
 * Every limit response below is a mocked 429 through the existing local
 * web harness; no real sleeps are used to measure the countdown.
 */

/** Fixed install time; the page is paused at T0 + PAUSE_AFTER before the
 * limit response, so the modal's deadline starts at a known fake instant. */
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

/** Freeze fake time at a known instant (safe future relative to load). */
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

/**
 * Route the billing loader's subscription read to a mocked 429 and open
 * the paywall with the fake clock already paused, so the wait starts at a
 * known time. Returns a counter of subscription reads. The clock must be
 * paused before navigation: the loader fires on goto, and the modal's
 * deadline is wall-clock from the limit response.
 */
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

	// Accessible timer semantics are preserved: role="timer", no live region
	// spamming screen readers every second.
	await expect(countdown).toHaveAttribute('role', 'timer');
	expect(await countdown.getAttribute('aria-live')).toBeNull();

	// Suspended-tab jump: 10s of wall time pass, the interval fires at most
	// once. Elapsed-time accounting shows 35s left; callback counting
	// would wrongly show 44s.
	await page.clock.fastForward(10_000);
	await expect(countdown).toHaveText('Try again in 35 seconds.');

	// Total elapsed 60s > the 45s wait, again with at most one callback:
	// the user may retry now instead of being told to keep waiting.
	await page.clock.fastForward(50_000);
	await expect(countdown).toHaveText('You can try again now.');

	// Analytics fired exactly once for this display, and reaching zero
	// never retries the mutation on its own.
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

	// Time passing invents no countdown and retries nothing.
	await page.clock.fastForward(60_000);
	await expect(page.getByTestId('paywall-countdown')).toHaveCount(0);
	expect(billing.requests()).toBe(1);

	// Dismissal still returns to billing.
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

	// Long after the would-be deadline, a leaked timer must not resurrect
	// the modal, re-fire analytics, retry the mutation, or throw.
	await page.clock.fastForward(120_000);
	await expect(page.getByRole('dialog')).toHaveCount(0);
	await expect(page.getByTestId('paywall-countdown')).toHaveCount(0);
	expect(await paywallEvents(page)).toHaveLength(1);
	expect(billing.requests()).toBe(1);
	expect(pageErrors).toEqual([]);
});
