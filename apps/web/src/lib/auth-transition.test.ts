import { describe, expect, it, vi } from 'vitest';
import { notifyLocalAuthTransition, subscribeLocalAuthTransition } from './auth-transition.js';

describe('subscribeLocalAuthTransition', () => {
	it('stops delivering after unsubscribe', () => {
		const listener = vi.fn();
		const unsubscribe = subscribeLocalAuthTransition(listener);
		unsubscribe();
		notifyLocalAuthTransition();
		expect(listener).not.toHaveBeenCalled();
	});
});

describe('notifyLocalAuthTransition', () => {
	it('is a no-op without subscribers and never throws', () => {
		expect(() => notifyLocalAuthTransition()).not.toThrow();
	});

	it('isolates a throwing listener so later subscribers still reset', () => {
		const calls: string[] = [];
		const offBad = subscribeLocalAuthTransition(() => {
			calls.push('bad');
			throw new Error('fixture listener failure');
		});
		const offGood = subscribeLocalAuthTransition(() => {
			calls.push('good');
		});
		try {
			expect(() => notifyLocalAuthTransition()).not.toThrow();
			expect(calls).toEqual(['bad', 'good']);
		} finally {
			offBad();
			offGood();
		}
	});

	it('repeated notification settles without duplicating subscriptions', () => {
		const listener = vi.fn();
		const unsubscribe = subscribeLocalAuthTransition(listener);
		try {
			notifyLocalAuthTransition();
			notifyLocalAuthTransition();
			expect(listener).toHaveBeenCalledTimes(2);
		} finally {
			unsubscribe();
		}
	});
});
