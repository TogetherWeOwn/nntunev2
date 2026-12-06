import { describe, expect, it, vi } from 'vitest';

import { ApiClient, ApiError } from './client.js';

// Protected acceptance spec: a 2xx response whose body cannot be decoded as
// JSON must surface as the typed `ApiError` — never a bare `SyntaxError`
// escaping `response.json()` on the success path. The typed error keeps the
// real HTTP status, uses the generic documented fallback code
// (`request_failed`, as for undecodable error bodies), is not retryable and
// carries no paywall. Its message must not leak the raw body or the decode
// failure. Valid-JSON success and the existing error path are unchanged.
// Shape validation of well-formed JSON is out of scope.

const HTML_SENTINEL = '<html><body>gateway sentinel SUCCESS-SHAPE-4b8d</body></html>';

function responseWith(body: string | null, status: number, contentType?: string): Response {
	return new Response(body, {
		status,
		headers: contentType ? { 'content-type': contentType } : undefined
	});
}

function clientReturning(response: Response): ApiClient {
	const fetchFn = vi.fn(async () => response);
	return new ApiClient({ baseUrl: 'https://api.example.com', fetchFn });
}

function expectTypedSuccessFailure(failure: unknown, status: number): ApiError {
	expect(failure).toBeInstanceOf(ApiError);
	expect(failure).not.toBeInstanceOf(SyntaxError);
	const apiError = failure as ApiError;
	expect(apiError.name).toBe('ApiError');
	expect(apiError.status).toBe(status);
	expect(apiError.code).toBe('request_failed');
	expect(apiError.retryable).toBe(false);
	expect(apiError.paywall).toBeNull();
	expect(apiError.message.length).toBeGreaterThan(0);
	expect(apiError.message).not.toContain('SUCCESS-SHAPE-4b8d');
	expect(apiError.message).not.toContain('<');
	expect(apiError.message).not.toContain('Unexpected');
	return apiError;
}

describe('ApiClient non-JSON success responses', () => {
	it('throws ApiError for a 200 HTML body without leaking markup', async () => {
		const client = clientReturning(responseWith(HTML_SENTINEL, 200, 'text/html'));

		const failure = await client.get('/me').catch((error: unknown) => error);

		expectTypedSuccessFailure(failure, 200);
	});

	it('throws ApiError for truncated JSON on a 200 labelled application/json', async () => {
		const client = clientReturning(responseWith('{"user":', 200, 'application/json'));

		const failure = await client.get('/me').catch((error: unknown) => error);

		expectTypedSuccessFailure(failure, 200);
	});
});
