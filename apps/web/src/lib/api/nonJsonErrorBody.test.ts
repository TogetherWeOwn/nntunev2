import { describe, expect, it, vi } from 'vitest';

import { ApiClient, ApiError } from './client.js';
import { parseErrorBody } from './errors.js';
import { responseReference } from '#lib/shell/toasts.js';
import { onPaywall } from '../billing/planLimit.js';

const HTML_SENTINEL = '<html><body>gateway sentinel UNDECODABLE-BODY-7f3a</body></html>';

function htmlResponse(body: string, status: number): Response {
	return new Response(body, {
		status,
		headers: { 'content-type': 'text/html' }
	});
}

describe('ApiClient non-JSON error bodies', () => {
	it('accepts a Ray reference from gateway headers and drops invalid values', () => {
		const headers = new Headers({ 'cf-ray': '9abe527c11fdcd10-FRA', 'x-request-id': 'token=invalid' });
		expect(responseReference(headers)).toBe('9abe527c11fdcd10');
		expect(responseReference(new Headers(), { request_id: 'raw input' })).toBeUndefined();
	});

	it('retains ApiError for an HTML gateway body without leaking markup', async () => {
		const response = htmlResponse(HTML_SENTINEL, 502);
		response.headers.set('cf-ray', '9abe527c11fdcd10-FRA');
		const fetchFn = vi.fn(async () => response);
		const client = new ApiClient({ baseUrl: 'https://api.example.com', fetchFn });

		const failure = await client.get('/me').catch((error: unknown) => error);

		expect(failure).toBeInstanceOf(ApiError);
		expect(failure).not.toBeInstanceOf(SyntaxError);
		const apiError = failure as ApiError;
		expect(apiError.status).toBe(502);
		expect(apiError.requestId).toBe('9abe527c11fdcd10');
		expect(apiError.code).toBe('request_failed');
		expect(apiError.message).toBe('request failed with status 502');
		expect(apiError.retryable).toBe(true);
		expect(apiError.paywall).toBeNull();
		expect(apiError.message).not.toContain('UNDECODABLE-BODY-7f3a');
		expect(apiError.message).not.toContain('<html>');
		expect(apiError.message).not.toContain('Unexpected token');
	});

	it('derives the 401 code from an HTML body without leaking markup', async () => {
		const fetchFn = vi.fn(async () => htmlResponse(HTML_SENTINEL, 401));
		const client = new ApiClient({ baseUrl: 'https://api.example.com', fetchFn });

		const failure = await client.get('/me').catch((error: unknown) => error);

		expect(failure).toBeInstanceOf(ApiError);
		const apiError = failure as ApiError;
		expect(apiError.code).toBe('unauthorized');
		expect(apiError.message).toBe('request failed with status 401');
		expect(apiError.retryable).toBe(false);
		expect(apiError.message).not.toContain('UNDECODABLE-BODY-7f3a');
	});

	it('keeps the terminal paywall for an HTML 402 without leaking markup', async () => {
		const models: { kind: string; status: number }[] = [];
		const unsubscribe = onPaywall((model) => models.push(model));
		const fetchFn = vi.fn(async () => htmlResponse(HTML_SENTINEL, 402));
		const client = new ApiClient({ baseUrl: 'https://api.example.com', fetchFn });

		const failure = await client.get('/me').catch((error: unknown) => error);
		unsubscribe();

		expect(failure).toBeInstanceOf(ApiError);
		const apiError = failure as ApiError;
		expect(apiError.code).toBe('plan_limit_exceeded');
		expect(apiError.message).toBe('request failed with status 402');
		expect(apiError.retryable).toBe(false);
		expect(apiError.paywall?.kind).toBe('terminal');
		expect(apiError.paywall?.status).toBe(402);
		expect(apiError.message).not.toContain('UNDECODABLE-BODY-7f3a');
		expect(models).toHaveLength(1);
	});
});

describe('parseErrorBody scalar and wrong-field-type fallback', () => {
	it('returns the status fallback for scalar bodies', () => {
		expect(parseErrorBody(null, 500)).toEqual({
			code: 'request_failed',
			message: 'request failed with status 500',
			retryable: true
		});
		expect(parseErrorBody(undefined, 404)).toEqual({
			code: 'not_found',
			message: 'request failed with status 404',
			retryable: false
		});
		expect(parseErrorBody('oops', 500)).toEqual({
			code: 'request_failed',
			message: 'request failed with status 500',
			retryable: true
		});
		expect(parseErrorBody(42, 500)).toEqual({
			code: 'request_failed',
			message: 'request failed with status 500',
			retryable: true
		});
		expect(parseErrorBody(true, 500)).toEqual({
			code: 'request_failed',
			message: 'request failed with status 500',
			retryable: true
		});
	});

	it('ignores wrong-field-type code, message and retryable', () => {
		expect(parseErrorBody({ code: 42, message: 42, retryable: 'yes' }, 400)).toEqual(
			{
				code: 'invalid_request',
				message: 'request failed with status 400',
				retryable: false
			}
		);
	});

	it('keeps the re-auth signal from the error field when the code field is mistyped', () => {
		expect(
			parseErrorBody(
				{ code: 123, error: 'provider_auth_expired', message: 'creds expired' },
				401
			)
		).toEqual({
			code: 'provider_auth_expired',
			message: 'creds expired',
			retryable: false
		});
	});
});
