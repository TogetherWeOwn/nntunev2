import { describe, expect, it, vi } from 'vitest';

import { ApiClient, ApiError } from './client.js';
import { BillingApiError, fetchPlans, startCheckout } from '../billing/billingClient.js';

const CAP = 1024 * 1024;
const MARKER = 'BODY-CAP-7f3a';

function jsonBodyOfExactBytes(totalBytes: number): string {
	const prefix = `{"data":"${MARKER}`;
	const suffix = '"}';
	const body = prefix + 'x'.repeat(totalBytes - prefix.length - suffix.length) + suffix;
	expect(new TextEncoder().encode(body).length).toBe(totalBytes);
	return body;
}

function errorBodyOfExactBytes(totalBytes: number): string {
	const prefix = `{"error":"boom","pad":"${MARKER}`;
	const suffix = '"}';
	const body = prefix + 'x'.repeat(totalBytes - prefix.length - suffix.length) + suffix;
	expect(new TextEncoder().encode(body).length).toBe(totalBytes);
	return body;
}

function responseWith(body: string, status: number): Response {
	return new Response(body, { status, headers: { 'content-type': 'application/json' } });
}

function clientReturning(response: Response): ApiClient {
	const fetchFn = vi.fn(async () => response);
	return new ApiClient({ baseUrl: 'https://api.example.com', fetchFn });
}

function fetching(response: Response): typeof fetch {
	return vi.fn(async () => response) as unknown as typeof fetch;
}

function expectApiOverCap(failure: unknown, status: number): ApiError {
	expect(failure).toBeInstanceOf(ApiError);
	expect(failure).not.toBeInstanceOf(SyntaxError);
	const apiError = failure as ApiError;
	expect(apiError.name).toBe('ApiError');
	expect(apiError.status).toBe(status);
	expect(apiError.code).toBe('request_failed');
	expect(apiError.retryable).toBe(false);
	expect(apiError.paywall).toBeNull();
	expect(apiError.message.length).toBeGreaterThan(0);
	expect(apiError.message).not.toContain(MARKER);
	expect(apiError.message).not.toContain('Unexpected');
	return apiError;
}

function expectBillingOverCap(failure: unknown, status: number, label: string): BillingApiError {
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
	expect(billingError.message).not.toContain(MARKER);
	expect(billingError.message).not.toContain('Unexpected');
	return billingError;
}

describe('ApiClient JSON body cap (1 MiB)', () => {
	it('rejects a 200 body one byte over the cap instead of resolving it', async () => {
		const client = clientReturning(responseWith(jsonBodyOfExactBytes(CAP + 1), 200));

		const failure = await client.get('/me').catch((error: unknown) => error);

		expectApiOverCap(failure, 200);
	});

	it('counts bytes, not characters: a body under 1M chars but over 1 MiB rejects', async () => {
		// 'é' is 2 bytes in UTF-8: ~600k chars is ~1.2 MB on the wire.
		const body = JSON.stringify({ data: MARKER + 'é'.repeat(600_000) });
		expect(body.length).toBeLessThan(CAP);
		expect(new TextEncoder().encode(body).length).toBeGreaterThan(CAP);
		const client = clientReturning(responseWith(body, 200));

		const failure = await client.get('/me').catch((error: unknown) => error);

		expectApiOverCap(failure, 200);
	});

	it('stops reading an over-cap stream early and cancels it', async () => {
		const encoder = new TextEncoder();
		const chunk = encoder.encode('x'.repeat(128 * 1024));
		let pulls = 0;
		let cancelled = false;
		const stream = new ReadableStream<Uint8Array>({
			start(controller) {
				controller.enqueue(encoder.encode(`{"data":"${MARKER}`));
			},
			pull(controller) {
				pulls += 1;
				if (pulls > 40) {
					controller.enqueue(encoder.encode('"}'));
					controller.close();
				} else {
					controller.enqueue(chunk);
				}
			},
			cancel() {
				cancelled = true;
			}
		});
		const response = new Response(stream, {
			status: 200,
			headers: { 'content-type': 'application/json' }
		});
		const client = clientReturning(response);

		const failure = await client.get('/me').catch((error: unknown) => error);

		expectApiOverCap(failure, 200);
		expect(pulls).toBeLessThanOrEqual(12);
		expect(cancelled).toBe(true);
	});

	it('rejects an over-cap streamed body that declares a small Content-Length', async () => {
		const body = jsonBodyOfExactBytes(CAP + 8192);
		const response = new Response(body, {
			status: 200,
			headers: { 'content-type': 'application/json', 'content-length': '64' }
		});
		const client = clientReturning(response);

		const failure = await client.get('/me').catch((error: unknown) => error);

		expectApiOverCap(failure, 200);
	});

	it('does not parse an over-cap error body: generic fallback, not retryable', async () => {
		const client = clientReturning(responseWith(errorBodyOfExactBytes(CAP + 1), 500));

		const failure = await client.get('/me').catch((error: unknown) => error);

		const apiError = expectApiOverCap(failure, 500);
		expect(apiError.message).toBe('request failed with status 500');
		expect(apiError.message).not.toContain('boom');
	});
});

describe('billingClient JSON body cap (1 MiB)', () => {
	it('rejects an over-cap 200 checkout body instead of reading a url from it', async () => {
		const prefix = `{"url":"https://checkout.stripe.com/c/pay_123","pad":"${MARKER}`;
		const suffix = '"}';
		const body = prefix + 'x'.repeat(CAP + 1 - prefix.length - suffix.length) + suffix;
		expect(new TextEncoder().encode(body).length).toBe(CAP + 1);

		const failure = await startCheckout('plus', fetching(responseWith(body, 200))).catch(
			(error: unknown) => error
		);

		expectBillingOverCap(failure, 200, 'Start checkout');
	});

	it('does not parse an over-cap billing error body: generic fallback, not retryable', async () => {
		const failure = await fetchPlans(
			fetching(responseWith(errorBodyOfExactBytes(CAP + 1), 502))
		).catch((error: unknown) => error);

		const billingError = expectBillingOverCap(failure, 502, 'Load plans');
		expect(billingError.message).toBe('Load plans failed (502): request failed with status 502');
		expect(billingError.message).not.toContain('boom');
	});
});

describe('body-cap controls (at/under the cap, adjacent paths unchanged)', () => {
	it('api: a body of exactly 1 MiB still parses', async () => {
		const body = jsonBodyOfExactBytes(CAP);
		const client = clientReturning(responseWith(body, 200));

		await expect(client.get('/me')).resolves.toEqual(JSON.parse(body));
	});

	it('billing: a small valid checkout body still resolves the url', async () => {
		await expect(
			startCheckout(
				'plus',
				fetching(
					responseWith(JSON.stringify({ url: 'https://checkout.stripe.com/c/pay_123' }), 200)
				)
			)
		).resolves.toBe('https://checkout.stripe.com/c/pay_123');
	});
});
