import { afterEach, describe, expect, it, vi } from 'vitest';
import { load } from './+page';
import { useSessionFixture } from './page.fixture.js';
import type { PageData } from './$types';

useSessionFixture();

afterEach(() => vi.unstubAllGlobals());

const USAGE_HEAVY = {
	period: '2026-10',
	streamSecondsMonth: 50 * 3600,
	resetsAt: '2026-11-01T00:00:00Z'
};

const DAY = 24 * 3600 * 1000;
const futureIso = () => new Date(Date.now() + DAY).toISOString();

interface RecordedCall {
	url: string;
	method: string;
}

function loaderFetch(subscriptionBody: unknown, calls: RecordedCall[]): typeof fetch {
	const routes: Record<string, { status: number; body: unknown }> = {
		'/v1/me/subscription': { status: 200, body: subscriptionBody },
		'/v1/me/usage': { status: 200, body: USAGE_HEAVY }
	};
	return (async (input: unknown, init?: { method?: string }) => {
		const url = typeof input === 'string' ? input : (input as URL).toString();
		calls.push({ url, method: init?.method ?? 'GET' });
		const route = routes[url];
		if (!route) return new Response('not found', { status: 404 });
		return new Response(JSON.stringify(route.body), { status: route.status });
	}) as typeof fetch;
}

async function loadPage(fetchFn: typeof fetch) {
	const data = await load({ fetch: fetchFn } as never);
	expect(data).toBeDefined();
	return data!;
}

async function renderPage(data: Awaited<ReturnType<typeof loadPage>>): Promise<string> {
	const { render } = await import('svelte/server');
	const { default: BillingPage } = await import('./+page.svelte');
	return render(BillingPage, { props: { data: data as PageData } }).body;
}

function expectReadOnlyBillingCalls(calls: RecordedCall[]) {
	expect(calls.map((c) => c.url).sort()).toEqual(['/v1/me/subscription', '/v1/me/usage']);
	for (const call of calls) expect(call.method).toBe('GET');
}

describe('billing loader with no subscription (never subscribed)', () => {
	it('does not confirm a plan, scores no usage, and points at plans', async () => {
		const subscription = {
			state: 'no_subscription',
			planId: null,
			status: null,
			currentPeriodEnd: null,
			graceUntil: null,
			cancelAtPeriodEnd: false
		};
		const calls: RecordedCall[] = [];
		const data = await loadPage(loaderFetch(subscription, calls));

		expect(data.subscription).toEqual(subscription);
		expect(data.planUnknown).toBe(true);
		expect(data.planId).toBe('free');
		expect(data.usageStatus).toBeNull();
		expect(data.hadFetchError).toBe(false);
		expect(data.signedOut).toBe(false);
		expect(data.manageBillingOnly).toBe(false);
		expect(data.loadError).toMatch(/don't have a subscription yet/i);
		expect(data.loadError).toMatch(/browsing and your library are fully usable/i);
		expectReadOnlyBillingCalls(calls);

		const body = await renderPage(data);
		expect(body).toMatch(/couldn't confirm an active plan/i);
		expect(body).toContain('Current plan: No plan');
		expect(body).toContain('Compare all plans');
		expect(body).toContain('See plans');
		expect(body).not.toContain('Manage billing');
		expect(body).not.toContain('Upgrade to');
		expect(body).not.toContain('Retry');
		expect(body).not.toContain('Usage for 2026-10');
		expect(body).not.toContain('Invalid Date');
	});
});

describe('billing loader with a lapsed subscription', () => {
	it.each([
		['canceled', 'canceled'],
		['unpaid', 'unpaid'],
		['legacy stored trialing', 'trialing']
	] as const)(
		'does not confirm %s, scores no usage, and guides recovery via Manage billing',
		async (_label, status) => {
			const subscription = {
				state: 'lapsed',
				planId: 'pro',
				status,
				currentPeriodEnd: null,
				graceUntil: null,
				cancelAtPeriodEnd: false
			};
			const calls: RecordedCall[] = [];
			const data = await loadPage(loaderFetch(subscription, calls));

			expect(data.subscription).toEqual(subscription);
			expect(data.planUnknown).toBe(true);
			expect(data.manageBillingOnly).toBe(true);
			expect(data.usageStatus).toBeNull();
			expect(data.hadFetchError).toBe(false);
			expect(data.signedOut).toBe(false);
			expect(data.loadError).toMatch(/manage billing to resolve/i);
			expect(data.loadError).toContain('your library, the catalogue and playback resume once');
			expectReadOnlyBillingCalls(calls);

			const body = await renderPage(data);
			expect(body).toMatch(/couldn't confirm an active plan/i);
			expect(body).toContain('Manage billing to resolve');
			expect(body).not.toContain('Upgrade to');
			expect(body).not.toContain('Retry');
			expect(body).not.toContain('Usage for 2026-10');
			expect(body).not.toContain('Invalid Date');
		}
	);

	it('offers plans to a member whose subscription has ended (no live row)', async () => {
		const subscription = {
			state: 'lapsed',
			planId: null,
			status: null,
			currentPeriodEnd: null,
			graceUntil: null,
			cancelAtPeriodEnd: false
		};
		const calls: RecordedCall[] = [];
		const data = await loadPage(loaderFetch(subscription, calls));

		expect(data.canResubscribe).toBe(true);
		expect(data.planUnknown).toBe(true);
		expect(data.usageStatus).toBeNull();
		expect(data.loadError).toMatch(/subscription has ended/i);
		expect(data.loadError).toMatch(/see plans to subscribe again/i);
		expect(data.loadError).toContain('Your library and catalogue stay unavailable until you do');
		expectReadOnlyBillingCalls(calls);

		const body = await renderPage(data);
		expect(body).toContain('See plans');
		expect(body).toContain('Manage billing');
		expect(body).not.toContain('Manage billing to resolve');
		expect(body).not.toContain('Upgrade to');
	});

	it.each(['past_due', 'unpaid', 'paused', 'incomplete'] as const)(
		'keeps a %s subscription portal-only with no resubscribe path',
		async (status) => {
			const subscription = {
				state: 'lapsed',
				planId: 'pro',
				status,
				currentPeriodEnd: null,
				graceUntil: null,
				cancelAtPeriodEnd: false
			};
			const data = await loadPage(loaderFetch(subscription, []));

			// A first payment that never finished closes nothing, so the notice must not say so.
			expect(data.loadError?.includes('library')).toBe(status !== 'incomplete');
			expect(data.canResubscribe).toBe(false);
			const body = await renderPage(data);
			expect(body).not.toContain('See plans');
			expect(body).toContain('Manage billing to resolve');
		}
	);

	it('does not confirm active free as a forever tier', async () => {
		const subscription = {
			state: 'lapsed',
			planId: 'free',
			status: 'active',
			currentPeriodEnd: null,
			graceUntil: null,
			cancelAtPeriodEnd: false
		};
		const calls: RecordedCall[] = [];
		const data = await loadPage(loaderFetch(subscription, calls));

		expect(data.subscription).toEqual(subscription);
		expect(data.planUnknown).toBe(true);
		expect(data.planId).toBe('free');
		expect(data.usageStatus).toBeNull();
		expect(data.hadFetchError).toBe(false);
		expect(data.signedOut).toBe(false);
		expectReadOnlyBillingCalls(calls);

		const body = await renderPage(data);
		expect(body).not.toContain('Upgrade to');
		expect(body).not.toContain('Usage for 2026-10');
	});
});

describe('billing loader controls around server state', () => {
	it('confirms an active paid tier and scores usage against its caps', async () => {
		const subscription = {
			state: 'active',
			planId: 'plus',
			status: 'active',
			currentPeriodEnd: null,
			graceUntil: null,
			cancelAtPeriodEnd: false
		};
		const calls: RecordedCall[] = [];
		const data = await loadPage(loaderFetch(subscription, calls));

		expect(data.subscription).toEqual(subscription);
		expect(data.planUnknown).toBe(false);
		expect(data.planId).toBe('plus');
		expect(data.usageStatus).not.toBeNull();
		expect(data.usageStatus?.state).toBe('ok');
		expect(data.usageStatus?.streamFraction).toBeCloseTo(0.5);
		expect(data.usageStatus?.upgradeTo).toBe('pro');
		expect(data.loadError).toBeNull();
		expect(data.hadFetchError).toBe(false);
		expect(data.manageBillingOnly).toBe(false);
		expectReadOnlyBillingCalls(calls);
	});

	it('paid-coverage past_due (graceUntil null) gets payment copy that names no grace period', async () => {
		const subscription = {
			state: 'active',
			planId: 'pro',
			status: 'past_due',
			currentPeriodEnd: futureIso(),
			graceUntil: null,
			cancelAtPeriodEnd: false
		};
		const calls: RecordedCall[] = [];
		const data = await loadPage(loaderFetch(subscription, calls));

		expect(data.planUnknown).toBe(false);
		expect(data.planId).toBe('pro');
		expect(data.manageBillingOnly).toBe(true);
		expect(data.loadError).toMatch(/payment failed/i);
		expect(data.loadError).toMatch(/paid period/i);
		expect(data.loadError).not.toMatch(/grace/i);
		expectReadOnlyBillingCalls(calls);
	});
});

describe('billing for a member on an owner-assigned plan', () => {
	const term = (state: 'active' | 'lapsed', billingStatus?: string, planId = 'tester') => ({
		state, planId, status: 'assigned', currentPeriodEnd: state === 'lapsed' ? '2026-12-01T00:00:00Z' : null,
		graceUntil: null, cancelAtPeriodEnd: true, ...(billingStatus && { billingStatus })
	});
	const shown = async (subscription: ReturnType<typeof term>) => {
		const data = await loadPage(loaderFetch(subscription, []));
		const html = await renderPage(data);
		const actions = [...html.matchAll(/<(?:a|button) class="nt-button[^>]*>([^<]*)</g)].map((match) => match[1]!.trim());
		return { actions, notice: data.loadError };
	};

	it.each(['past_due', 'unpaid', 'paused', 'incomplete'])(
		'an open term still lets the member fix their own %s subscription', async (status) => {
			const { actions, notice } = await shown(term('active', status));
			expect(actions).toEqual(['Manage billing to resolve']);
			expect(notice).toContain(`Your own subscription is ${status.replace('_', ' ')}`);
			expect(notice).toContain('The plan set by the owner is not affected');
		}
	);

	it.each(['unpaid', 'paused', 'incomplete'])(
		'an ended term sends a member whose own subscription is %s to billing, not to a checkout that refuses them', async (status) => {
			const { actions, notice } = await shown(term('lapsed', status));
			expect(actions).toEqual(['Manage billing to resolve']);
			expect(notice).toContain(`your own subscription is ${status}`);
			expect(notice).not.toContain('choose a plan');
		}
	);

	it('offers no upgrade while the member’s own payment is unresolved', async () => {
		expect((await shown(term('active', undefined, 'plus'))).actions).toEqual(['Upgrade to pro']);
		expect((await shown(term('active', 'past_due', 'plus'))).actions).toEqual(['Manage billing to resolve']);
	});

	it('keeps billing open to a member whose own subscription is over', async () => {
		expect((await shown(term('active', 'canceled'))).actions).toEqual(['Manage billing']);
		expect((await shown(term('lapsed', 'canceled'))).actions).toEqual(['See plans', 'Manage billing']);
	});

	it('never offers billing to a member who only has the owner’s plan', async () => {
		expect((await shown(term('active'))).actions).toEqual([]);
		expect((await shown(term('lapsed'))).actions).toEqual(['See plans']);
	});
});
