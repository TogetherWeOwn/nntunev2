import { afterEach, describe, expect, it, vi } from 'vitest';
import { nextUtcMonthStart, onPaywall, showPaywall, toPaywallModel, trackRequestsSpentMessage, withdrawPaywall } from './planLimit.js';

afterEach(() => vi.useRealTimers());

describe('track_requests_month plan limit', () => {
	it('names the spent monthly track-request quota with a pricing CTA and the next UTC month', () => {
		vi.useFakeTimers();
		vi.setSystemTime(new Date('2026-12-31T23:30:00Z'));
		const model = toPaywallModel({
			status: 402,
			headers: new Headers({ 'x-plan-limit': 'track_requests_month=5', 'x-plan-reset': 'next-utc-month' }),
			body: { code: 'plan_limit_exceeded', message: 'limit', retryable: false }
		});
		expect(model).toMatchObject({
			kind: 'terminal',
			code: 'plan_limit_exceeded',
			ctaHref: '/pricing',
			headline: "You've used this month's track requests",
			detail: "You've used this month's requests. They reset on 1 January 2027.",
			retryAfterSeconds: null
		});
	});

	it('computes the next UTC month start across a year boundary', () => {
		expect(nextUtcMonthStart(new Date('2026-12-15T00:00:00Z')).toISOString()).toBe('2027-01-01T00:00:00.000Z');
		expect(trackRequestsSpentMessage(new Date('2027-02-01T00:00:00Z')))
			.toBe("You've used this month's requests. They reset on 1 February 2027.");
	});

	it('withdraws a shown or pending paywall when the page sees its session replaced', () => {
		const model = toPaywallModel({ status: 402, headers: new Headers({ 'x-plan-limit': 'track_requests_month=5' }),
			body: { code: 'plan_limit_exceeded' } })!;
		const withdrawn = vi.fn(), shown = vi.fn();
		const stop = onPaywall(shown, withdrawn);
		withdrawPaywall();
		stop();
		withdrawPaywall();
		expect(withdrawn).toHaveBeenCalledTimes(1);
		vi.stubGlobal('window', {});
		showPaywall(model);
		withdrawPaywall();
		vi.unstubAllGlobals();
		const late = vi.fn();
		onPaywall(late)();
		expect(late).not.toHaveBeenCalled();
	});
});
