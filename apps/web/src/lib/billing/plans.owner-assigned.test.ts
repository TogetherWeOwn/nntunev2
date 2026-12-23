import { describe, expect, it } from 'vitest';
import { fetchSubscription } from './billingClient';
import { resolveEffectivePlan } from './plans';

const subscription = (over: Record<string, unknown> = {}) => ({
	state: 'active', planId: 'tester', status: 'assigned', currentPeriodEnd: null, graceUntil: null, cancelAtPeriodEnd: false, ...over
});
const reply = (body: unknown) =>
	(async () => new Response(JSON.stringify(body), { headers: { 'content-type': 'application/json' } })) as typeof fetch;

describe('owner-assigned plans', () => {
	it('accepts the assigned status and a plan id the client has no copy for', async () => {
		await expect(fetchSubscription(reply(subscription()))).resolves.toMatchObject({ planId: 'tester', status: 'assigned' });
	});

	it('still rejects a status the server does not define', async () => {
		await expect(fetchSubscription(reply(subscription({ status: 'gifted' })))).rejects.toThrow('Invalid subscription payload');
	});

	it('reads the member’s own subscription status behind a term, and rejects one that is not text', async () => {
		await expect(fetchSubscription(reply(subscription({ billingStatus: 'past_due' })))).resolves.toMatchObject({ billingStatus: 'past_due' });
		for (const billingStatus of [null, '', 1])
			await expect(fetchSubscription(reply(subscription({ billingStatus })))).rejects.toThrow('Invalid subscription payload');
	});

	it('resolves an active assigned plan to itself, named by its id, not to Free', () => {
		const { plan, planUnknown } = resolveEffectivePlan({ planId: 'tester', status: 'assigned', state: 'active' });
		expect(plan).toMatchObject({ id: 'tester', name: 'tester' });
		expect(planUnknown).toBe(false);
	});

	it('does not entitle an ended term', () => {
		const ended = resolveEffectivePlan({ planId: 'tester', status: 'assigned', state: 'lapsed' });
		expect([ended.plan.id, ended.planUnknown]).toEqual(['free', true]);
	});
});
