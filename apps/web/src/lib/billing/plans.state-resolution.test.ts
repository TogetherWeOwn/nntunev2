import { describe, expect, it } from 'vitest';
import {  resolveEffectivePlan, type SubscriptionRef } from './plans';

const GRACE_END = '2026-10-29T12:00:00.000Z';
const BEFORE = new Date('2026-10-29T11:59:59.999Z');
const AT = new Date('2026-10-29T12:00:00.000Z');
const AFTER = new Date('2026-10-29T12:00:00.001Z');

describe('server state is authoritative when present', () => {
	it('confirms a paid tier on state active, whatever the stored status', () => {
		for (const status of ['active', 'past_due', 'trialing'] as const) {
			const r = resolveEffectivePlan({ planId: 'pro', status, state: 'active' }, AFTER);
			expect(r.plan.id, `status=${status}`).toBe('pro');
			expect(r.planUnknown, `status=${status}`).toBe(false);
		}
	});

	it.each([
		['lapsed', 'active'],
		['lapsed', 'trialing'],
		['no_subscription', null]
	] as const)(
		'does not confirm on state %s even with stored status %s',
		(state, status) => {
			const r = resolveEffectivePlan(
				{ planId: status === null ? null : 'pro', status, state },
				BEFORE
			);
			expect(r.planUnknown).toBe(true);
			expect(r.plan.id).toBe('free');
		}
	);
});

describe('active free is not an entitled tier', () => {
	it.each([
		['with server state', { planId: 'free', status: 'active', state: 'active' }],
		['stateless', { planId: 'free', status: 'active' }]
	] as const)('does not confirm active free %s', (_label, sub: SubscriptionRef) => {
		const r = resolveEffectivePlan(sub, BEFORE);
		expect(r.planUnknown).toBe(true);
		expect(r.plan.id).toBe('free');
	});
});

describe('stateless refs: stored trialing fails closed like an expired trial', () => {
	it.each([BEFORE, AT, AFTER, new Date('2027-10-29T12:00:00.000Z')])(
		'never confirms trialing, at any injected instant (%s)',
		(now) => {
			for (const planId of ['free', 'pro'] as const) {
				const r = resolveEffectivePlan({ planId, status: 'trialing' }, now);
				expect(r.planUnknown, `planId=${planId}`).toBe(true);
				expect(r.plan.id, `planId=${planId}`).toBe('free');
			}
		}
	);

	it('ignores stray legacy trial fields on the payload', () => {
		const sub = {
			planId: 'pro',
			status: 'trialing',
			trialEndsAt: '2099-01-01T00:00:00.000Z'
		} as SubscriptionRef;
		const r = resolveEffectivePlan(sub, BEFORE);
		expect(r.planUnknown).toBe(true);
		expect(r.plan.id).toBe('free');
	});
});

describe('stateless refs: grace window is a pure function of the injected clock', () => {
	const sub: SubscriptionRef = { planId: 'pro', status: 'past_due', graceUntil: GRACE_END };

	it('confirms one millisecond before the window closes, not at/after it', () => {
		expect(resolveEffectivePlan(sub, BEFORE).planUnknown).toBe(false);
		expect(resolveEffectivePlan(sub, AT).planUnknown).toBe(true);
		expect(resolveEffectivePlan(sub, AFTER).planUnknown).toBe(true);
		expect(resolveEffectivePlan(sub, BEFORE)).toEqual(resolveEffectivePlan(sub, BEFORE));
		expect(resolveEffectivePlan(sub, AT)).toEqual(resolveEffectivePlan(sub, AT));
	});
});

describe('controls: confirmed states keep their existing display behavior', () => {
	it('still confirms an active paid tier (stateless)', () => {
		const r = resolveEffectivePlan({ planId: 'plus', status: 'active' }, AFTER);
		expect(r.plan.id).toBe('plus');
		expect(r.planUnknown).toBe(false);
	});
});
