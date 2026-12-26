import { describe, expect, it, vi } from 'vitest';

import { ApiClient, ApiError } from './client.js';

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

	it('rejects truncated JSON with ApiError and accepts complete JSON on 201', async () => {
		const postWithResponse = (body: string) =>
			clientReturning(responseWith(body, 201, 'application/json')).post('/messages', {});
		const body = JSON.stringify({ message: HTML_SENTINEL });

		await postWithResponse(body.slice(0, -1)).then(
			() => expect.fail('Truncated JSON resolved'),
			(error: unknown) => expectTypedSuccessFailure(error, 201)
		);
		await expect(postWithResponse(body)).resolves.toEqual({ message: HTML_SENTINEL });
	});
});
