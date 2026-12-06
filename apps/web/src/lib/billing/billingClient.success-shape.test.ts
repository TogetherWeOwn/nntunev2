import { describe, expect, it, vi } from 'vitest';

import {
	BillingApiError,
	fetchPlans,
	fetchSubscription
} from './billingClient';
import { onPaywall, type PaywallModel } from './planLimit';

// Protected acceptance spec: a 2xx response whose body cannot be decoded as
// JSON must surface as the typed `BillingApiError` — never a bare
// `SyntaxError` escaping `readJson`'s success path, and never a downstream
// `TypeError` from reading fields off an undecodable body. The typed error
// keeps the real HTTP status and the caller's label in its message, uses the
// generic documented fallback code (`request_failed`, as for undecodable
// error bodies), is not retryable and carries no paywall. Its message must
// not leak the raw body or the decode failure. Valid-JSON success and the
// existing error path are unchanged. Shape validation of well-formed JSON
// is out of scope.

const HTML_SENTINEL = '<html><body>gateway sentinel SUCCESS-SHAPE-6e2c</body></html>';

function responseWith(body: string | null, status: number, contentType?: string): Response {
	return new Response(body, {
		status,
		headers: contentType ? { 'content-type': contentType } : undefined
	});
}

function fetching(response: Response): typeof fetch {
	return vi.fn(async () => response) as unknown as typeof fetch;
}

function expectTypedSuccessFailure(
	failure: unknown,
	status: number,
	label: string
): BillingApiError {
	expect(failure).toBeInstanceOf(BillingApiError);
	expect(failure).not.toBeInstanceOf(SyntaxError);
	expect(failure).not.toBeInstanceOf(TypeError);
	const billingError = failure as BillingApiError;
	expect(billingError.name).toBe('BillingApiError');
	expect(billingError.status).toBe(status);
	expect(billingError.code).toBe('request_failed');
	expect(billingError.retryable).toBe(false);
	expect(billingError.paywall).toBeNull();
	expect(billingError.message.startsWith(`${label} failed (${status})`)).toBe(true);
	expect(billingError.message).not.toContain('SUCCESS-SHAPE-6e2c');
	expect(billingError.message).not.toContain('<');
	expect(billingError.message).not.toContain('Unexpected');
	return billingError;
}

describe('billingClient non-JSON success responses', () => {
	it('throws BillingApiError for a 200 with an empty body (fetchPlans)', async () => {
		const failure = await fetchPlans(fetching(responseWith('', 200, 'application/json'))).catch(
			(error: unknown) => error
		);

		expectTypedSuccessFailure(failure, 200, 'Load plans');
	});

	it('throws BillingApiError for a 200 HTML body without leaking markup (fetchSubscription)', async () => {
		const failure = await fetchSubscription(
			fetching(responseWith(HTML_SENTINEL, 200, 'text/html'))
		).catch((error: unknown) => error);

		expectTypedSuccessFailure(failure, 200, 'Load subscription');
	});

	it('throws BillingApiError when success decoding rejects, without leaking the reason', async () => {
		// Dual-shape stub: whichever reader the implementation uses, the body
		// is undecodable and its contents must stay out of the error.
		const response = {
			ok: true,
			status: 200,
			headers: new Headers({ 'content-type': 'text/html' }),
			json: async () => {
				throw new SyntaxError('Unexpected token < SUCCESS-SHAPE-6e2c');
			},
			text: async () => HTML_SENTINEL
		} as unknown as Response;

		const failure = await fetchPlans(fetching(response)).catch((error: unknown) => error);

		expectTypedSuccessFailure(failure, 200, 'Load plans');
	});

	it('does not emit a paywall model for a non-JSON 2xx', async () => {
		const models: PaywallModel[] = [];
		const unsubscribe = onPaywall((model) => models.push(model));

		const failure = await fetchPlans(
			fetching(responseWith(HTML_SENTINEL, 200, 'text/html'))
		).catch((error: unknown) => error);
		unsubscribe();

		expectTypedSuccessFailure(failure, 200, 'Load plans');
		expect(models).toEqual([]);
	});
});
