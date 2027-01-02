import { expect, test, type Locator, type Page, type Route } from '@playwright/test';
import { PUBLIC_PLANS, servePublicPlans } from './fixtures/public-plans.js';

const CHECKOUT_ROUTE = '**/v1/billing/checkout';
const MOCKED_CHECKOUT_URL = 'https://checkout.stripe.com/session/fixture';

interface CheckoutRequestRecord {
	method: string;
	pathname: string;
	body: unknown;
}

interface FulfillSpec {
	status: number;
	body: Record<string, unknown>;
	headers?: Record<string, string>;
}

const ORDINARY_FAILURE: FulfillSpec = {
	status: 500,
	body: { code: 'internal_error', message: 'checkout unavailable (fixture)' }
};

const SUCCESS: FulfillSpec = {
	status: 200,
	body: { url: MOCKED_CHECKOUT_URL }
};

function recordFrom(route: Route): CheckoutRequestRecord {
	const request = route.request();
	return {
		method: request.method(),
		pathname: new URL(request.url()).pathname,
		body: request.postDataJSON()
	};
}

async function fulfill(route: Route, spec: FulfillSpec): Promise<void> {
	await route.fulfill({
		status: spec.status,
		headers: { 'content-type': 'application/json', ...spec.headers },
		body: JSON.stringify(spec.body)
	});
}

async function mockCheckoutDestination(page: Page): Promise<void> {
	await page.route('https://checkout.stripe.com/**', (route) =>
		route.fulfill({
			status: 200,
			headers: { 'content-type': 'text/html' },
			body: '<h1>Mocked checkout</h1>'
		})
	);
}

async function holdCheckout(page: Page) {
	const requests: CheckoutRequestRecord[] = [];
	let response: FulfillSpec = ORDINARY_FAILURE;
	let openGate!: () => void;
	const gate = new Promise<void>((resolve) => {
		openGate = resolve;
	});

	await page.route(CHECKOUT_ROUTE, async (route) => {
		requests.push(recordFrom(route));
		await gate;
		await fulfill(route, response);
	});

	return {
		requests,
		setResponse(spec: FulfillSpec) {
			response = spec;
		},
		release(spec: FulfillSpec) {
			response = spec;
			openGate();
		},
		async waitForRequests(count: number) {
			await expect
				.poll(() => requests.length, { message: `expected ${count} checkout request(s)` })
				.toBe(count);
		}
	};
}

async function holdCheckoutDestination(page: Page) {
	let arrivals = 0;
	let openGate!: () => void;
	const gate = new Promise<void>((resolve) => {
		openGate = resolve;
	});

	await page.route('https://checkout.stripe.com/**', async (route) => {
		arrivals += 1;
		await gate;
		await route.fulfill({
			status: 200,
			headers: { 'content-type': 'text/html' },
			body: '<h1>Mocked checkout</h1>'
		});
	});

	return {
		async waitForArrival() {
			await expect
				.poll(() => arrivals, { message: 'expected checkout destination request' })
				.toBe(1);
		},
		release() {
			openGate();
		}
	};
}

async function stubCheckout(page: Page, spec: FulfillSpec) {
	const requests: CheckoutRequestRecord[] = [];
	await page.route(CHECKOUT_ROUTE, async (route) => {
		requests.push(recordFrom(route));
		await fulfill(route, spec);
	});
	return { requests };
}

function planCard(page: Page, name: string): Locator {
	return page
		.getByRole('listitem')
		.filter({ has: page.getByRole('heading', { name, exact: true }) });
}

function planButton(page: Page, name: string): Locator {
	return planCard(page, name).getByRole('button');
}

function paidPlanButtons(page: Page): Record<'plus' | 'pro' | 'max', Locator> {
	return {
		plus: planButton(page, 'Plus'),
		pro: planButton(page, 'Pro'),
		max: planButton(page, 'Max')
	};
}

async function expectAllChoicesRestored(page: Page): Promise<void> {
	for (const button of Object.values(paidPlanButtons(page))) {
		await expect(button).toBeEnabled();
		await expect(button).toHaveText('Choose');
	}
	await expect(page.getByRole('button', { name: /Starting/ })).toHaveCount(0);
}

async function expectExactlyOneRequestAfterSettling(
	page: Page,
	requests: CheckoutRequestRecord[]
): Promise<void> {
	await page.waitForTimeout(300);
	expect(requests, 'exactly one checkout request may be in flight').toHaveLength(1);
}

test.beforeEach(async ({ page }) => {
	await servePublicPlans(page);
});

test('held checkout: mouse activation of another plan issues no second request', async ({
	page
}) => {
	const held = await holdCheckout(page);
	const buttons = paidPlanButtons(page);

	await page.goto('/pricing');
	await buttons.plus.click();
	await held.waitForRequests(1);
	expect(held.requests[0]).toEqual({
		method: 'POST',
		pathname: '/v1/billing/checkout',
		body: { planId: 'plus' }
	});

	await expect(buttons.plus).toHaveText('Starting…');
	await expect(buttons.plus).toBeDisabled();
	await expect(buttons.pro, 'other paid plans disable while a selection is pending').toBeDisabled();
	await expect(buttons.max, 'other paid plans disable while a selection is pending').toBeDisabled();
	await expect(buttons.pro).toHaveText('Choose');
	await expect(buttons.max).toHaveText('Choose');

	await buttons.pro.click({ force: true }).catch(() => {});
	await buttons.max.click({ force: true }).catch(() => {});
	await expectExactlyOneRequestAfterSettling(page, held.requests);
	await expect(buttons.plus, 'pending identity stays on the first plan').toHaveText('Starting…');
	await expect(page.getByRole('button', { name: 'Starting Plus…' })).toHaveCount(1);

	held.release(ORDINARY_FAILURE);
	await expect(page.getByRole('alert')).toContainText('Start checkout failed (500)');
	await expectAllChoicesRestored(page);
	expect(held.requests).toHaveLength(1);
});

test('held checkout: handler refuses re-entry even if a button is re-enabled programmatically', async ({
	page
}) => {
	const held = await holdCheckout(page);
	const buttons = paidPlanButtons(page);

	await page.goto('/pricing');
	await buttons.plus.click();
	await held.waitForRequests(1);
	await expect(buttons.plus).toHaveText('Starting…');

	for (const button of [buttons.pro, buttons.plus]) {
		await button.evaluate((el) => {
			el.removeAttribute('disabled');
			(el as HTMLButtonElement).click();
		});
	}

	await expectExactlyOneRequestAfterSettling(page, held.requests);
	expect(held.requests[0]?.body).toEqual({ planId: 'plus' });
	await expect(buttons.plus, 'pending identity stays on the first plan').toHaveText('Starting…');
	await expect(buttons.pro).toHaveText('Choose');

	held.release(ORDINARY_FAILURE);
	await expect(page.getByRole('alert')).toContainText('Start checkout failed (500)');
	await expectAllChoicesRestored(page);
	expect(held.requests).toHaveLength(1);
});

test('ordinary failure restores choices and a later different selection succeeds', async ({
	page
}) => {
	await mockCheckoutDestination(page);
	const held = await holdCheckout(page);
	const buttons = paidPlanButtons(page);

	await page.goto('/pricing');
	await buttons.plus.click();
	await held.waitForRequests(1);
	held.release(ORDINARY_FAILURE);

	await expect(page.getByRole('alert')).toContainText(
		'Start checkout failed (500): checkout unavailable (fixture)'
	);
	await expectAllChoicesRestored(page);

	held.setResponse(SUCCESS);
	await buttons.pro.click();

	await expect(page).toHaveURL(MOCKED_CHECKOUT_URL);
	await expect(page.getByRole('heading', { name: 'Mocked checkout' })).toBeVisible();
	expect(held.requests).toEqual([
		{ method: 'POST', pathname: '/v1/billing/checkout', body: { planId: 'plus' } },
		{ method: 'POST', pathname: '/v1/billing/checkout', body: { planId: 'pro' } }
	]);
});

test('successful selection navigates to the returned checkout URL with one exact request', async ({
	page
}) => {
	await mockCheckoutDestination(page);
	const stub = await stubCheckout(page, SUCCESS);

	await page.goto('/pricing');
	await paidPlanButtons(page).max.click();

	await expect(page).toHaveURL(MOCKED_CHECKOUT_URL);
	await expect(page.getByRole('heading', { name: 'Mocked checkout' })).toBeVisible();
	expect(stub.requests).toEqual([
		{ method: 'POST', pathname: '/v1/billing/checkout', body: { planId: 'max' } }
	]);
});

test('held checkout destination: success keeps the lock until navigation commits', async ({
	page
}) => {
	const destination = await holdCheckoutDestination(page);
	const stub = await stubCheckout(page, SUCCESS);
	const buttons = paidPlanButtons(page);

	await page.goto('/pricing');
	// Capture the other plan's click point up front: once the redirect
	// starts, locator and evaluate calls block on the pending navigation,
	// but raw mouse input still reaches the still-interactive page
	const proBox = await buttons.pro.boundingBox();
	expect(proBox, 'Pro button is laid out before selection').not.toBeNull();
	await buttons.plus.click({ noWaitAfter: true });

	await destination.waitForArrival();
	await page.mouse.click(proBox!.x + proBox!.width / 2, proBox!.y + proBox!.height / 2);
	await new Promise((resolve) => setTimeout(resolve, 300));
	expect(stub.requests, 'exactly one checkout request may be issued').toHaveLength(1);
	expect(stub.requests[0]?.body).toEqual({ planId: 'plus' });

	destination.release();
	await expect(page).toHaveURL(MOCKED_CHECKOUT_URL);
	await expect(page.getByRole('heading', { name: 'Mocked checkout' })).toBeVisible();
	expect(stub.requests).toEqual([
		{ method: 'POST', pathname: '/v1/billing/checkout', body: { planId: 'plus' } }
	]);
});

test('Back from checkout offers every plan again', async ({ page }) => {
	// A 204 leaves this document in place, as it is when Back restores it.
	await page.route('https://checkout.stripe.com/**', (route) => route.fulfill({ status: 204 }));
	const stub = await stubCheckout(page, SUCCESS);
	const buttons = paidPlanButtons(page);

	await page.goto('/pricing');
	await buttons.plus.click();
	await expect(buttons.plus).toHaveText('Starting…');
	await page.evaluate(() => window.dispatchEvent(new PageTransitionEvent('pageshow', { persisted: true })));
	await expectAllChoicesRestored(page);

	await buttons.pro.click();
	await expect.poll(() => stub.requests.map((request) => request.body)).toEqual([
		{ planId: 'plus' },
		{ planId: 'pro' }
	]);
});

test('402 selection shows the paywall, no inline alert, and restores choices', async ({ page }) => {
	const stub = await stubCheckout(page, {
		status: 402,
		headers: {
			'x-plan-limit': 'stream_hours_month=100',
			'x-plan-reset': 'next-utc-month'
		},
		body: { error: 'plan_limit_exceeded' }
	});

	await page.goto('/pricing');
	await paidPlanButtons(page).plus.click();

	const dialog = page.getByRole('dialog');
	await expect(dialog).toBeVisible();
	await expect(dialog.getByRole('heading')).toHaveText("You've used all your listening hours");
	await expect(page.getByRole('alert')).toHaveCount(0);
	expect(stub.requests).toEqual([
		{ method: 'POST', pathname: '/v1/billing/checkout', body: { planId: 'plus' } }
	]);

	await dialog.getByRole('button', { name: /not now/i }).click();
	await expect(dialog).toBeHidden();
	await expectAllChoicesRestored(page);
});

test('429 selection shows the paywall, no inline alert, and restores choices', async ({ page }) => {
	const stub = await stubCheckout(page, {
		status: 429,
		headers: { 'Retry-After': '45' },
		body: { error: 'rate_limited' }
	});

	await page.goto('/pricing');
	await paidPlanButtons(page).plus.click();

	const dialog = page.getByRole('dialog');
	await expect(dialog).toBeVisible();
	await expect(dialog.getByRole('heading')).toHaveText('Please slow down a little');
	await expect(page.getByRole('alert')).toHaveCount(0);
	expect(stub.requests).toEqual([
		{ method: 'POST', pathname: '/v1/billing/checkout', body: { planId: 'plus' } }
	]);

	await dialog.getByRole('button', { name: /not now/i }).click();
	await expect(dialog).toBeHidden();
	await expectAllChoicesRestored(page);
});

test('an authoritative unmapped plan stays visible without checkout', async ({ page }) => {
	await page.route('**/v1/plans', (route) => route.fulfill({ json: { plans: [
		{ id: 'plus', priceCents: 800, streamHoursMonth: 100, maxConcurrentStreams: 1, selectable: false }
	] } }));
	await page.goto('/pricing');
	const plus = planCard(page, 'Plus');
	await expect(plus.getByText('Unavailable', { exact: true })).toBeVisible();
	await expect(plus.getByRole('button')).toHaveCount(0);
});

async function signIn(page: Page, member: string) {
	await page.context().addCookies([{ name: 'sid', value: member, url: 'http://localhost:4173', httpOnly: true }]);
	await page.addInitScript(() => localStorage.setItem('nntune.auth.generation.v1', crypto.randomUUID()));
}

const closedPlans = [
	{ id: 'plus', priceCents: 800, streamHoursMonth: 100, maxConcurrentStreams: 1, selectable: false },
	{ id: 'pro', priceCents: 1500, streamHoursMonth: 300, maxConcurrentStreams: 1, selectable: false },
	{ id: 'max', priceCents: 2500, streamHoursMonth: 750, maxConcurrentStreams: 1, selectable: false }
];

for (const { member, subscription, explained } of [
	{ member: 'on a plan', subscription: { state: 'active', planId: 'plus', status: 'active' }, explained: true },
	{ member: 'without a plan', subscription: { state: 'no_subscription', planId: null, status: null }, explained: false }
]) {
	test(`closed plans ${explained ? 'explain the restriction' : 'make no claim'} for a member ${member}`, async ({ page }) => {
		await signIn(page, 'member');
		await page.route('**/v1/plans', (route) => route.fulfill({ json: { plans: closedPlans } }));
		await page.route('**/v1/me/subscription', (route) => route.fulfill({ json: {
			...subscription, currentPeriodEnd: null, graceUntil: null, cancelAtPeriodEnd: false, canChangePlan: false
		} }));
		if (!explained) {
			await page.addInitScript(() => {
				const fetchNormally = window.fetch.bind(window);
				window.fetch = async (input, init) => {
					const response = await fetchNormally(input, init);
					if (response.url.endsWith('/v1/me/subscription')) Reflect.set(window, 'subscriptionResponse', response);
					return response;
				};
			});
		}
		const answered = page.waitForResponse('**/v1/me/subscription', { timeout: 5_000 });
		await page.goto('/pricing');
		const response = await answered;
		expect(await response.request().headerValue('cookie')).toContain('sid=member');
		expect(await response.finished()).toBeNull();
		if (!explained) {
			// Headers can arrive before the page reads the body and releases its stream reader.
			await page.waitForFunction(() => {
				const response = Reflect.get(window, 'subscriptionResponse') as Response | undefined;
				return response?.bodyUsed && !response.body?.locked;
			});
		}
		await expect(page.getByText('Unavailable', { exact: true })).toHaveCount(3);
		const reason = page.getByRole('status').filter({ hasText: "changing plans isn't available yet" });
		await expect(reason).toHaveCount(explained ? 1 : 0);
		if (explained) await expect(reason).toContainText('hours reset on the 1st of each month, 00:00 UTC');
		await expect(page.locator('main')).not.toContainText(/upgrade/i);
	});
}

test('one open plan allows checkout without reading the subscription', async ({ page }) => {
	await signIn(page, 'member');
	const plans = [closedPlans[0], { ...closedPlans[1], selectable: true }];
	await page.route('**/v1/plans', (route) => route.fulfill({ json: { plans } }));
	let reads = 0;
	await page.route('**/v1/me/subscription', (route) => {
		reads++;
		return route.abort();
	});
	await page.goto('/pricing');
	await expect(page.getByRole('button', { name: 'Choose Pro' })).toBeEnabled();
	await expect(page.getByText('Unavailable', { exact: true })).toHaveCount(1);
	expect(reads).toBe(0);
});

const lockedSubscription = {
	state: 'active', planId: 'plus', status: 'active', currentPeriodEnd: null,
	graceUntil: null, cancelAtPeriodEnd: false, canChangePlan: false
};

test('empty plans explain the restriction for a signed-in member', async ({ page }) => {
	await signIn(page, 'member');
	await page.route('**/v1/plans', (route) => route.fulfill({ json: { plans: [] } }));
	await page.route('**/v1/me/subscription', (route) => route.fulfill({ json: lockedSubscription }));
	await page.goto('/pricing');
	await expect(page.getByText('Unavailable', { exact: true }).first()).toBeVisible();
	await expect(page.getByText(/changing plans isn't available yet/)).toBeVisible();
});

test('closed plans follow the current member across repeated account changes', async ({ page }) => {
	await signIn(page, 'A');
	await page.route('**/v1/plans', (route) => route.fulfill({ json: { plans: closedPlans } }));
	let release!: () => void;
	const gate = new Promise<void>((resolve) => { release = resolve; });
	await page.route('**/v1/me/subscription', async (route) => {
		const cookie = await route.request().headerValue('cookie');
		const firstMember = cookie?.includes('sid=A');
		if (firstMember) await gate;
		await route.fulfill({ json: { ...lockedSubscription, canChangePlan: firstMember } });
	});
	const initial = page.waitForRequest('**/v1/me/subscription');
	await page.goto('/pricing');
	const earlier = await initial;
	const interrupted = page.waitForEvent('requestfailed', (request) => request === earlier);
	const reason = page.getByText(/changing plans isn't available yet/);
	for (const member of ['B', 'A', 'B']) {
		await page.context().addCookies([{ name: 'sid', value: member, url: new URL(page.url()).origin, httpOnly: true }]);
		const refreshed = page.waitForResponse('**/v1/me/subscription', { timeout: 5000 });
		await page.evaluate(() => {
			const key = 'nntune.auth.generation.v1';
			localStorage.setItem(key, crypto.randomUUID());
			window.dispatchEvent(new StorageEvent('storage', { key }));
		});
		expect(await (await refreshed).request().headerValue('cookie')).toContain('sid=' + member);
		await expect(reason).toHaveCount(member === 'B' ? 1 : 0);
		await interrupted;
		release();
	}
});

// A disabled plan must never appear, even briefly: /pricing shows nothing until /v1/plans answers.
test('while plans load, no plan card or checkout button is shown', async ({ page }) => {
	let answer!: () => void;
	const held = new Promise<void>((resolve) => { answer = resolve; });
	await page.route('**/v1/plans', async (route) => {
		await held;
		await route.fulfill({ json: { plans: PUBLIC_PLANS } });
	});
	await page.goto('/pricing');
	await expect(page.getByRole('heading', { name: 'Plans and pricing', level: 1 })).toBeVisible();
	await expect(page.locator('.plan-card')).toHaveCount(0);
	await expect(page.getByRole('button', { name: /^Choose / })).toHaveCount(0);
	await expect(page.getByRole('alert')).toHaveCount(0);
	answer();
	await expect(page.locator('.plan-card')).toHaveCount(3);
});

test('an empty plan list says no plans are open and offers no checkout', async ({ page }) => {
	await servePublicPlans(page, []);
	await page.goto('/pricing');
	await expect(page.getByRole('status').filter({ hasText: 'No plans are open right now.' })).toBeVisible();
	await expect(page.locator('.plan-card')).toHaveCount(0);
	await expect(page.getByRole('button', { name: /^Choose / })).toHaveCount(0);
});

test('a plans API error shows the error and offers no checkout', async ({ page }) => {
	await page.route('**/v1/plans', (route) => route.fulfill({ status: 503, json: { code: 'unavailable' } }));
	await page.goto('/pricing');
	await expect(page.getByRole('alert')).toHaveText('Could not load plans. Try again in a moment.');
	await expect(page.locator('.plan-card')).toHaveCount(0);
	await expect(page.getByRole('button', { name: /^Choose / })).toHaveCount(0);
});
