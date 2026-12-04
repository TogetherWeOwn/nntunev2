import { expect, test, type Page } from '@playwright/test';

/**
 * Paywall fixtures: pricing checkout calls are routed to mocked 402/429
 * limit responses; the app must show a paywall modal (upgrade CTA to
 * /pricing), never a dead-end error, and fire the documented
 * `usage_limit_paywall_shown` analytics event with no PII.
 */

async function collectPaywallEvents(page: Page): Promise<void> {
	await page.addInitScript(() => {
		const bucket: Array<Record<string, unknown>> = [];
		(window as unknown as { __paywallEvents: typeof bucket }).__paywallEvents = bucket;
		window.addEventListener('usage_limit_paywall_shown', (event) => {
			bucket.push((event as CustomEvent).detail as Record<string, unknown>);
		});
	});
}

async function toCheckoutLimit(
	page: Page,
	status: number,
	headers: Record<string, string>,
	body: unknown
): Promise<void> {
	await collectPaywallEvents(page);
	await page.route('**/v1/billing/checkout', (route) =>
		route.fulfill({
			status,
			headers: { 'content-type': 'application/json', ...headers },
			body: JSON.stringify(body)
		})
	);

	await page.goto('/pricing');
	await page.getByRole('button', { name: 'Choose' }).first().click();
}

test('checkout keeps the limit message usable when its dialog chunk fails', async ({ page }) => {
	let requestedDialog = false;
	await page.route('**/_app/immutable/chunks/*.js', async (route) => {
		const response = await route.fetch();
		// Identify the compiled dialog by its unique DOM hook across asset hashes.
		if ((await response.text()).includes('data-testid="plan-limit-notice"')) {
			requestedDialog = true;
			await route.abort();
		} else {
			await route.fulfill({ response });
		}
	});
	await page.route('**/v1/billing/checkout', (route) =>
		route.fulfill({ status: 402, json: { code: 'plan_limit_exceeded' } })
	);

	await page.goto('/pricing');
	const choose = page.getByRole('button', { name: 'Choose' }).first();
	await expect(choose).toBeEnabled();
	expect(requestedDialog).toBe(false);
	await choose.click();

	const notice = page.getByRole('alert');
	await expect(notice).toBeVisible();
	expect(requestedDialog).toBe(true);
	await expect(page.getByRole('link', { name: /upgrade your plan/i })).toHaveAttribute('href', '/pricing');
	await page.getByRole('button', { name: 'Not now' }).click();
	await expect(notice).toHaveCount(0);
	await expect(choose).toBeFocused();
});

test('pricing checkout limit shows paywall without a duplicate inline alert', async ({ page }) => {
	await collectPaywallEvents(page);
	await page.route('**/v1/billing/checkout', (route) =>
		route.fulfill({
			status: 402,
			headers: { 'content-type': 'application/json' },
			body: JSON.stringify({ code: 'plan_limit_exceeded' })
		})
	);

	await page.goto('/pricing');
	await page.getByRole('button', { name: 'Choose' }).first().click();

	const dialog = page.getByRole('dialog');
	await expect(dialog).toBeVisible();
	await expect(page.getByRole('alert')).toHaveCount(0);
	await expect(dialog.getByRole('link', { name: /upgrade/i })).toHaveAttribute('href', '/pricing');
	await dialog.getByRole('link', { name: /upgrade/i }).click();
	await expect(page).toHaveURL(/\/pricing\/?$/);
	await expect(dialog).toBeHidden();

	const events = await page.evaluate(
		() => (window as unknown as { __paywallEvents: Array<Record<string, unknown>> }).__paywallEvents
	);
	expect(events).toHaveLength(1);
	expect(events[0]).toMatchObject({ kind: 'terminal', status: 402, code: 'plan_limit_exceeded' });
});

test('429 limit shows paywall with Retry-After countdown and upgrade CTA', async ({ page }) => {
	await toCheckoutLimit(
		page,
		429,
		{ 'Retry-After': '45' },
		{ code: 'rate_limited', message: 'limit reached' }
	);

	const dialog = page.getByRole('dialog');
	await expect(dialog).toBeVisible();
	await expect(page.getByRole('alert')).toHaveCount(0);
	await expect(dialog.getByRole('link', { name: /upgrade/i })).toHaveAttribute('href', '/pricing');
	// Countdown ticks once per second: accept the first seconds of the 45s wait.
	await expect(page.getByTestId('paywall-countdown')).toHaveText(
		/Try again in (?:1[5-9]|[2-3]\d|4[0-5]) seconds\.|You can try again now\./
	);

	const events = await page.evaluate(
		() => (window as unknown as { __paywallEvents: Array<Record<string, unknown>> }).__paywallEvents
	);
	expect(events).toHaveLength(1);
	expect(events[0]).toMatchObject({ kind: 'retryable', status: 429, code: 'rate_limited', retryAfterSeconds: 45 });
	const serialized = JSON.stringify(events[0]).toLowerCase();
	for (const forbidden of ['email', 'userid', 'user_id', 'token', 'password', '@']) {
		expect(serialized).not.toContain(forbidden);
	}
});

test('402 limit shows terminal paywall with usage and upgrade CTA, no countdown', async ({ page }) => {
	await toCheckoutLimit(
		page,
		402,
		{ 'x-plan-limit': 'stream_hours_month=100', 'x-plan-reset': 'next-utc-month' },
		{
			code: 'plan_limit_exceeded',
			used_bytes: 2048,
			limit_bytes: 2048,
			plan: 'free'
		}
	);

	const dialog = page.getByRole('dialog');
	await expect(dialog).toBeVisible();
	await expect(page.getByRole('alert')).toHaveCount(0);
	// The at-cap surface (spec §3.3) requires the stream_hours_month
	// dimension on the wire; the byte figures belong to the uncoded
	// generic surface and do not render.
	await expect(dialog).toContainText(/used all your listening hours/i);
	await expect(dialog).toContainText(/track already playing finishes/i);
	await expect(dialog.getByRole('link', { name: /upgrade/i })).toHaveAttribute('href', '/pricing');
	await expect(page.getByTestId('paywall-countdown')).toHaveCount(0);

	// The modal dismisses back to pricing (no dead end).
	await dialog.getByRole('button', { name: /not now/i }).click();
	await expect(dialog).toBeHidden();

	const events = await page.evaluate(
		() => (window as unknown as { __paywallEvents: Array<Record<string, unknown>> }).__paywallEvents
	);
	expect(events).toHaveLength(1);
	expect(events[0]).toMatchObject({ kind: 'terminal', status: 402, code: 'plan_limit_exceeded' });
});

test('upgrade CTA closes the paywall before navigating to pricing', async ({ page }) => {
	await page.route('**/v1/me/subscription', (route) =>
		route.fulfill({
			status: 402,
			contentType: 'application/json',
			body: JSON.stringify({ code: 'plan_limit_exceeded' })
		})
	);
	await page.route('**/v1/me/usage', (route) =>
		route.fulfill({
			status: 500,
			contentType: 'application/json',
			body: JSON.stringify({ code: 'internal' })
		})
	);
	await page.goto('/account/billing');
	await expect(page).toHaveURL(/\/account\/billing$/);

	const dialog = page.getByRole('dialog');
	await expect(dialog).toBeVisible();
	await dialog.getByRole('link', { name: /upgrade/i }).click();

	await expect(page).toHaveURL(/\/pricing\/?$/);
	await expect(dialog).toBeHidden();
});
