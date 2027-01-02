import { afterEach, describe, expect, it, vi } from 'vitest';
import { load } from './+page';
import { useSessionFixture } from './page.fixture.js';
import type { PageData } from './$types';

useSessionFixture();
afterEach(() => vi.unstubAllGlobals());

const PAID_TIME_ENDED = '2026-12-01T00:00:00Z';
const base = { currentPeriodEnd: null, graceUntil: null, cancelAtPeriodEnd: true };
const RESOLVE = /manage billing to resolve/i;
// "once your subscription is active again" is fine. It does not call this one active.
const CALLS_IT_ACTIVE = /subscription is active\b(?! again)/i;

async function shown(subscription: Record<string, unknown>) {
	const usage = { period: '2026-12', streamSecondsMonth: 0, resetsAt: '2027-01-01T00:00:00Z' };
	const fetch = async (url: unknown) =>
		new Response(JSON.stringify(String(url).endsWith('/subscription') ? subscription : usage), { status: 200 });
	const data = (await load({ fetch } as never))!;
	const { render } = await import('svelte/server');
	const { default: Page } = await import('./+page.svelte');
	const html = render(Page, { props: { data: data as PageData } }).body;
	const actions = [...html.matchAll(/<(?:a|button) class="nt-button[^>]*>([^<]*)</g)].map((match) => match[1]!.trim());
	return { actions, notice: data.loadError ?? '' };
}

// Stripe still says "active", but the paid time is over and the subscription was set to end.
// After an ended term either row may answer, so both replies are covered here.
describe('billing for a member whose own "active" subscription has run out', () => {
	it.each([
		['with an open term', { ...base, state: 'active', planId: 'tester', status: 'assigned', billingStatus: 'active' }],
		['with an ended term answering', { ...base, state: 'lapsed', planId: 'tester', status: 'assigned', currentPeriodEnd: PAID_TIME_ENDED, billingStatus: 'active' }],
		['with the paid row answering, after an ended term or with none', { ...base, state: 'lapsed', planId: 'plus', status: 'active', currentPeriodEnd: PAID_TIME_ENDED }]
	])('%s, can manage billing and is not told to resolve an active subscription', async (_who, subscription) => {
		const { actions, notice } = await shown(subscription);
		expect(actions.filter((action) => action.startsWith('Manage billing'))).toHaveLength(1);
		// Checkout refuses while Stripe still holds the subscription.
		expect(actions).not.toContain('See plans');
		expect(notice).not.toMatch(CALLS_IT_ACTIVE);
	});

	it('control: a payment that does need fixing still says so', async () => {
		const { actions, notice } = await shown({ ...base, state: 'active', planId: 'tester', status: 'assigned', billingStatus: 'past_due' });
		expect(actions).toEqual(['Manage billing to resolve']);
		expect(notice).toMatch(RESOLVE);
	});

	it('control: a subscription still paid, even after an ended term, shows billing and no notice', async () => {
		const { actions, notice } = await shown({ ...base, state: 'active', planId: 'max', status: 'active', currentPeriodEnd: '2099-01-01T00:00:00Z' });
		expect(actions).toEqual(['Manage billing']);
		expect(notice).toBe('');
	});
});
