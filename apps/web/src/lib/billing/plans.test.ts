import { describe, expect, it } from 'vitest';
import {
	formatPricePerMonth,
	getPlan,
	listPlans,
	
	nextPlan,
	
	planFromDTO,
	resolveEffectivePlan,
	streamCapSeconds
} from './plans';

describe('plan matrix', () => {

	it('caps match the accepted matrix (migration 0026 / spec §2.1)', () => {
		expect(getPlan('free')?.streamHoursMonth).toBe(0);
		expect(getPlan('plus')?.streamHoursMonth).toBe(100);
		expect(getPlan('pro')?.streamHoursMonth).toBe(300);
		expect(getPlan('max')?.streamHoursMonth).toBe(750);
		for (const plan of listPlans()) expect(plan.maxConcurrentStreams).toBe(1);
	});

	it('formats prices from plan data', () => {
		expect(formatPricePerMonth(getPlan('free')!)).toBe('$0');
		expect(formatPricePerMonth(getPlan('plus')!)).toBe('$8/mo');
		expect(formatPricePerMonth(getPlan('pro')!)).toBe('$15/mo');
		expect(formatPricePerMonth(getPlan('max')!)).toBe('$25/mo');
	});

	it('converts hours to seconds for ledger comparison', () => {
		expect(streamCapSeconds(getPlan('plus')!)).toBe(100 * 3600);
	});

	it('walks the upgrade ladder and stops at the top', () => {
		expect(nextPlan('free')?.id).toBe('plus');
		expect(nextPlan('plus')?.id).toBe('pro');
		expect(nextPlan('pro')?.id).toBe('max');
		expect(nextPlan('max')).toBeUndefined();
	});
});

describe('planFromDTO', () => {
	it('takes numbers and selectability from plan data, copy from the mirror', () => {
		const merged = planFromDTO({
			id: 'plus',
			priceCents: 900,
			streamHoursMonth: 120,
			maxConcurrentStreams: 1,
			selectable: true
		});
		expect(merged?.priceCents).toBe(900);
		expect(merged?.streamHoursMonth).toBe(120);
		expect(merged?.name).toBe('Plus');
		expect(merged?.blurb).toBe(getPlan('plus')?.blurb);
	});

	it('names a plan the client has no copy for by its id and takes its numbers from plan data', () => {
		const custom = planFromDTO({
			id: 'ultra',
			priceCents: 9900,
			streamHoursMonth: 200,
			maxConcurrentStreams: 2,
			selectable: true
		});
		expect(custom).toMatchObject({ id: 'ultra', name: 'ultra', priceCents: 9900, streamHoursMonth: 200, maxConcurrentStreams: 2, selectable: true });
	});

	it.each([
		[750, 'Unlimited listening — 750 hours a month, every hour there is.'],
		[500, '500 hours a month of listening.']
	])('quotes the live Max cap of %i hours and says unlimited only above a full month', (hours, blurb) => {
		const max = planFromDTO({ id: 'max', priceCents: 2500, streamHoursMonth: hours, maxConcurrentStreams: 1, selectable: true });
		expect(max?.blurb).toBe(blurb);
	});
});

describe('resolveEffectivePlan', () => {
	it('uses the subscription plan when the server state is active', () => {
		expect(
			resolveEffectivePlan({ planId: 'plus', status: 'active', state: 'active' })
		).toEqual({ plan: getPlan('plus'), planUnknown: false });
	});

	it('never confirms a stored trialing status (no trial product state)', () => {
		const r = resolveEffectivePlan({ planId: 'pro', status: 'trialing', state: 'lapsed' });
		expect(r.plan.id).toBe('free');
		expect(r.planUnknown).toBe(true);
	});

	it('falls back to the reserved row when there is no subscription', () => {
		const r = resolveEffectivePlan(null);
		expect(r.plan.id).toBe('free');
		expect(r.planUnknown).toBe(true);
	});

	it('keeps an owner-created plan id the client has no copy for, named by its id', () => {
		const r = resolveEffectivePlan({ planId: 'legacy-2019', status: 'active', state: 'active' });
		expect(r.plan).toMatchObject({ id: 'legacy-2019', name: 'legacy-2019' });
		expect(r.planUnknown).toBe(false);
	});

	it.each(['past_due', 'canceled', 'expired', 'incomplete'] as const)(
		'falls back to the reserved row when status is %s (stateless payload)',
		(status) => {
			const r = resolveEffectivePlan({ planId: 'pro', status });
			expect(r.plan.id).toBe('free');
			expect(r.planUnknown).toBe(true);
		}
	);

	it('keeps the real plan for past_due inside the grace window (stateless payload)', () => {
		const now = new Date('2026-10-15T12:00:00Z');
		const r = resolveEffectivePlan(
			{ planId: 'pro', status: 'past_due', graceUntil: '2026-10-20T00:00:00Z' },
			now
		);
		expect(r.plan.id).toBe('pro');
		expect(r.planUnknown).toBe(false);
	});

	it('treats past_due past the grace window (or with none) as lapsed', () => {
		const now = new Date('2026-10-15T12:00:00Z');
		for (const sub of [
			{ planId: 'pro', status: 'past_due', graceUntil: '2026-10-10T00:00:00Z' },
			{ planId: 'pro', status: 'past_due', graceUntil: null },
			{ planId: 'pro', status: 'past_due' }
		] as const) {
			const r = resolveEffectivePlan(sub, now);
			expect(r.plan.id).toBe('free');
			expect(r.planUnknown).toBe(true);
		}
	});
});
