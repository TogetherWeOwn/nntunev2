import { describe, expect, it, vi } from 'vitest';
import {
	BillingApiError,
	openPortal,
	signupUrlForCheckoutFailure,
	startCheckout
} from './billingClient';

function ok(body: unknown): Response {
	return new Response(JSON.stringify(body), { status: 200 });
}

describe('billingClient redirects', () => {
	it('says that a page of now sends the request', async () => {
		const fetchFn = vi.fn(async (_url: RequestInfo | URL, _init?: RequestInit) => ok({ url: 'https://checkout.stripe.com/c/pay_1' }));
		await startCheckout('plus', fetchFn);
		expect(new Headers(fetchFn.mock.calls[0]![1]?.headers).get('x-nntune-page')).toBe('1');
	});

	it('rejects invalid plan ids before any request', async () => {
		const fetchFn = vi.fn();
		await expect(startCheckout('../etc', fetchFn as typeof fetch)).rejects.toThrow('Invalid plan');
		expect(fetchFn).not.toHaveBeenCalled();
	});

	it('rejects scheme-without-authority URLs that parse to an allowlisted host', async () => {
		// `new URL('https:checkout.stripe.com/...')` reports the allowlisted host,
		// but assigning that string to location.href resolves against the app
		// origin — so it must reject before any redirect assignment happens.
		const fetchFn = vi.fn(async () => ok({ url: 'https:checkout.stripe.com/c/pay_1' }));
		const location = { href: 'https://app.example/pricing' };
		const attempt = (async () => {
			location.href = await startCheckout('plus', fetchFn as typeof fetch);
		})();
		const failure: unknown = await attempt.then(
			() => location.href,
			(e: unknown) => e
		);
		expect(failure).toBeInstanceOf(BillingApiError);
		expect((failure as BillingApiError).retryable).toBe(false);
		expect((failure as BillingApiError).message).toContain('Invalid checkout URL');
		expect(location.href).toBe('https://app.example/pricing');
	});

	it('carries envelope code and retryable on billing failures', async () => {
		const fetchFn = vi.fn(
			async () =>
				new Response(
					JSON.stringify({ code: 'plan_limit_exceeded', message: 'plan limit reached', retryable: false }),
					{ status: 402 }
				)
		);
		const failure = await openPortal(fetchFn as typeof fetch).catch((e: unknown) => e);
		expect(failure).toBeInstanceOf(BillingApiError);
		expect((failure as BillingApiError).code).toBe('plan_limit_exceeded');
		expect((failure as BillingApiError).retryable).toBe(false);
		expect((failure as BillingApiError).status).toBe(402);
	});

	it('surfaces server errors without leaking bodies', async () => {
		const fetchFn = vi.fn(
			async () => new Response(JSON.stringify({ error: 'no such subscription' }), { status: 404 })
		);
		await expect(openPortal(fetchFn as typeof fetch)).rejects.toThrow('404');
	});
});

describe('signupUrlForCheckoutFailure', () => {

	it('returns null for non-401 failures and non-API errors', () => {
		expect(signupUrlForCheckoutFailure('plus', new BillingApiError(500, 'Start checkout'))).toBeNull();
		expect(signupUrlForCheckoutFailure('plus', new Error('nope'))).toBeNull();
	});
});
