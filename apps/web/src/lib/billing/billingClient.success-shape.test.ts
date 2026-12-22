import { describe, expect, it, vi } from 'vitest';

import {
	BillingApiError,
	fetchPlans,
	fetchSubscription,
	startCheckout
} from './billingClient';
import { MAX_JSON_BODY_BYTES } from '../api/cappedJson';
import { onPaywall, type PaywallModel } from './planLimit';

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

	it('throws BillingApiError for a 200 HTML body without leaking markup (fetchSubscription)', async () => {
		const failure = await fetchSubscription(
			fetching(responseWith(HTML_SENTINEL, 200, 'text/html'))
		).catch((error: unknown) => error);

		expectTypedSuccessFailure(failure, 200, 'Load subscription');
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

	it.each([200, 402, 503])('rejects an over-cap %i checkout body unread: no retry, no paywall', async (status) => {
		const pad = 'OVER-CAP-7f1d'.repeat(MAX_JSON_BODY_BYTES / 13 + 1);
		const body = JSON.stringify({ url: 'https://checkout.stripe.com/c/pay_fixture', code: 'rate_limited', retryable: true, pad });
		const failure = await startCheckout('plus', fetching(responseWith(body, status, 'application/json')))
			.catch((error: unknown) => error);

		expect(failure).toBeInstanceOf(BillingApiError);
		expect(failure).toMatchObject({ status, retryable: false, paywall: null });
		expect((failure as Error).message).not.toContain('OVER-CAP-7f1d');
	});
});
