import { afterEach, describe, expect, it, vi } from 'vitest';
import { formatCountdown, parseRetryAfter, toPaywallModel } from './planLimit.js';

const CAP = 3600;

const NOW = Date.parse('2026-10-15T12:00:00Z');

const HUGE_DELTA = '9'.repeat(400);
const FAR_FUTURE_DATE = 'Fri, 15 Oct 2126 12:00:00 GMT';

function retryAfter(value: string): Headers {
	return new Headers({ 'Retry-After': value });
}

function httpDateSecondsFromNow(seconds: number): string {
	return new Date(NOW + seconds * 1000).toUTCString();
}

afterEach(() => {
	vi.clearAllTimers();
	vi.useRealTimers();
});

describe('parseRetryAfter clamps waits above the cap', () => {
	it.each(['3601', '86400', '100000'])('clamps delta-seconds %s to the cap', (value) => {
		expect(parseRetryAfter(retryAfter(value), NOW)).toBe(CAP);
	});

	it('clamps a 400-digit delta (parseInt overflow) to the finite cap', () => {
		const wait = parseRetryAfter(retryAfter(HUGE_DELTA), NOW);
		expect(wait).toBe(CAP);
		expect(Number.isFinite(wait)).toBe(true);
	});

	it('clamps an HTTP-date one second past the cap to the cap', () => {
		expect(parseRetryAfter(retryAfter(httpDateSecondsFromNow(CAP + 1)), NOW)).toBe(CAP);
	});
});

describe('parseRetryAfter preserves at/below-cap and legacy semantics', () => {
	it('returns waits at or below the cap unchanged', () => {
		expect(parseRetryAfter(retryAfter('45'), NOW)).toBe(45);
		expect(parseRetryAfter(retryAfter('3599'), NOW)).toBe(3599);
		expect(parseRetryAfter(retryAfter('3600'), NOW)).toBe(CAP);
		expect(parseRetryAfter(retryAfter(httpDateSecondsFromNow(30)), NOW)).toBe(30);
		expect(parseRetryAfter(retryAfter(httpDateSecondsFromNow(CAP)), NOW)).toBe(CAP);
	});
});

describe('toPaywallModel carries the capped wait', () => {
	it.each([
		['400-digit delta', HUGE_DELTA],
		['far-future HTTP-date', FAR_FUTURE_DATE],
		['delta above the cap', '86400']
	])('429 with %s yields the cap and finite countdown text', (_label, header) => {
		vi.setSystemTime(NOW);
		try {
			const model = toPaywallModel({ status: 429, headers: retryAfter(header) });
			expect(model?.kind).toBe('retryable');
			expect(model?.retryAfterSeconds).toBe(CAP);
			expect(model?.countdownText).toBe(formatCountdown(CAP));
			expect(model?.countdownText).not.toContain('Infinity');
			expect(model?.countdownText).not.toContain('NaN');
		} finally {
			vi.useRealTimers();
		}
	});
});
