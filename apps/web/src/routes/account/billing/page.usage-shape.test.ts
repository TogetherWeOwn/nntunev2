import { describe, expect, it } from 'vitest';
import { load } from './+page';
import { useSessionFixture } from './page.fixture.js';
import type { PageData } from './$types';

useSessionFixture();

/**
 * Protected acceptance surface: a valid subscription plus a malformed
 * successful (HTTP 200) usage payload must land on the billing page's
 * existing recoverable loader path — notice + Retry, no usage scoring,
 * no NaN output, no render failure — and a later valid payload recovers.
 */

const ACTIVE_SUBSCRIPTION = {
	state: 'active',
	planId: 'plus',
	status: 'active',
	currentPeriodEnd: null,
	graceUntil: null,
	cancelAtPeriodEnd: false
};

const VALID_USAGE = {
	period: '2026-10',
	streamSecondsMonth: 3600,
	resetsAt: '2026-11-01T00:00:00Z'
};

const ZERO_USAGE = {
	period: '2026-10',
	streamSecondsMonth: 0,
	resetsAt: '2026-11-01T00:00:00Z'
};

function mockFetch(
	routes: Record<string, { status: number; body: unknown; headers?: HeadersInit }>
): typeof fetch {
	return (async (input: unknown) => {
		const url = typeof input === 'string' ? input : (input as URL).toString();
		const route = routes[url];
		if (!route) return new Response('not found', { status: 404 });
		return new Response(JSON.stringify(route.body), { status: route.status, headers: route.headers });
	}) as typeof fetch;
}

function fetchWithUsage(usageBody: unknown, usageStatus = 200): typeof fetch {
	return mockFetch({
		'/v1/me/subscription': { status: 200, body: ACTIVE_SUBSCRIPTION },
		'/v1/me/usage': { status: usageStatus, body: usageBody }
	});
}

/** The loader never returns void; assert it so svelte-check narrows the type. */
async function loadPage(fetchFn: typeof fetch) {
	const data = await load({ fetch: fetchFn } as never);
	expect(data).toBeDefined();
	return data!;
}

async function renderPage(fetchFn: typeof fetch): Promise<string> {
	const { render } = await import('svelte/server');
	const { default: BillingPage } = await import('./+page.svelte');
	const data = await loadPage(fetchFn);
	const { body } = render(BillingPage, { props: { data: data as PageData } });
	return body;
}

describe('billing loader with malformed successful usage', () => {
	it.each([
		['empty object', {}],
		['null', null],
		['missing resetsAt', { period: '2026-10', streamSecondsMonth: 0 }],
		['missing streamSecondsMonth', { period: '2026-10', resetsAt: '2026-11-01T00:00:00Z' }],
		['garbage resetsAt', { ...VALID_USAGE, resetsAt: 'garbage' }],
		['string streamSecondsMonth', { ...VALID_USAGE, streamSecondsMonth: '3600' }],
		['negative streamSecondsMonth', { ...VALID_USAGE, streamSecondsMonth: -1 }],
		['bad period', { ...VALID_USAGE, period: '2026-13' }]
	])(
		'treats %s as a recoverable usage failure, never as scored usage',
		async (_label, usageBody) => {
			const data = await loadPage(fetchWithUsage(usageBody));

			// The confirmed plan is untouched; only usage failed.
			expect(data.planUnknown).toBe(false);
			expect(data.signedOut).toBe(false);
			// Malformed data reaches neither evaluation nor rendering, and
			// no zero usage is fabricated in its place.
			expect(data.usage).toBeNull();
			expect(data.usageStatus).toBeNull();
			// Existing recoverable path: notice + Retry.
			expect(data.loadError).toMatch(/could not load usage/i);
			expect(data.hadFetchError).toBe(true);
		}
	);

	it('renders the notice and Retry without NaN for a wrong-typed streamSecondsMonth', async () => {
		const body = await renderPage(fetchWithUsage({ ...VALID_USAGE, streamSecondsMonth: 'many' }));

		expect(body).toContain('Could not load usage.');
		expect(body).toContain('Retry');
		expect(body).not.toContain('NaN');
		expect(body).not.toContain('Usage for');
	});

	it('preserves valid zero usage: scored, rendered, and error-free', async () => {
		const data = await loadPage(fetchWithUsage(ZERO_USAGE));

		expect(data.usage).toEqual(ZERO_USAGE);
		expect(data.usageStatus).not.toBeNull();
		expect(data.usageStatus?.state).toBe('ok');
		expect(data.usageStatus?.streamFraction).toBe(0);
		expect(data.loadError).toBeNull();
		expect(data.hadFetchError).toBe(false);

		const body = await renderPage(fetchWithUsage(ZERO_USAGE));
		expect(body).toContain('Usage for 2026-10');
		expect(body).not.toContain('NaN');
		expect(body).not.toContain('Retry');
	});

	it('accepts a valid usage payload carrying unknown extra fields', async () => {
		const data = await loadPage(fetchWithUsage({ ...VALID_USAGE, futureField: 1 }));

		expect(data.usage).toMatchObject(VALID_USAGE);
		expect(data.usageStatus).not.toBeNull();
		expect(data.loadError).toBeNull();
	});
});

describe('billing loader keeps existing usage-endpoint status semantics', () => {
	it('keeps a 404 usage response as a fresh account: no failure, no retry', async () => {
		const data = await loadPage(fetchWithUsage({ error: 'not found' }, 404));

		expect(data.usage).toBeNull();
		expect(data.usageStatus).toBeNull();
		expect(data.hadFetchError).toBe(false);
		expect(data.loadError).toBeNull();
	});
});
