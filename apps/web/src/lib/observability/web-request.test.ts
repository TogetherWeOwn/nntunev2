import { text } from '@sveltejs/kit';
import { afterEach, expect, it, vi } from 'vitest';
import { finishUnreferencedWebError, finishWebRequest, startWebRequest } from './web-request.js';

const requestId = 'abcdef0123456789';
const buildSha = 'a'.repeat(40);
const request = new Request('https://nntune.com/api/ready', {
	method: 'POST',
	headers: { 'cf-ray': `${requestId}-CDG` }
});
const message = 'Cross-site POST form submissions are forbidden';

afterEach(() => vi.restoreAllMocks());

it.each([
	['JSON', () => Response.json({ message }, { status: 403 }), { message, request_id: requestId }],
	['text without a media type', () => text(message, { status: 403 }), `${message} (reference ${requestId})`]
] as const)('adds the same reference to a pre-hook %s error and its log', async (_, original, expected) => {
	const log = vi.spyOn(console, 'log').mockImplementation(() => {});
	const response = await finishUnreferencedWebError(original(), request, Date.now(), buildSha);

	expect(response.status).toBe(403);
	expect(response.headers.get('x-request-id')).toBe(requestId);
	expect(response.headers.get('cache-control')).toBe('no-store');
	expect(response.headers.get('x-content-type-options')).toBe('nosniff');
	expect(response.headers.get('content-length')).toBeNull();
	expect(await (typeof expected === 'string' ? response.text() : response.json())).toEqual(expected);
	expect(log).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
		fields: expect.objectContaining({ request_id: requestId, status_code: 403, build_sha: buildSha })
	}));
});

it('gives a pre-hook HEAD error a header reference and an empty body', async () => {
	vi.spyOn(console, 'log').mockImplementation(() => {});
	const head = new Request(request.url, { method: 'HEAD', headers: request.headers });
	const response = await finishUnreferencedWebError(text(message, { status: 400 }), head, Date.now(), buildSha);

	expect(response.status).toBe(400);
	expect(response.headers.get('x-request-id')).toBe(requestId);
	expect(response.body).toBeNull();
});

it('passes successful asset responses and errors already handled by the hook through unchanged', async () => {
	const log = vi.spyOn(console, 'log').mockImplementation(() => {});
	const responses = [
		new Response('asset'),
		Response.json({ request_id: requestId }, { status: 404, headers: { 'x-request-id': requestId } })
	];
	for (const response of responses) {
		expect(await finishUnreferencedWebError(response, request, Date.now(), buildSha)).toBe(response);
	}
	expect(log).not.toHaveBeenCalled();
});

it('adds a reference and logs a text server error only once across two passes', async () => {
	const log = vi.spyOn(console, 'log').mockImplementation(() => {});
	const start = Date.now();
	const original = new Response('Service unavailable', { status: 503 });
	const first = await finishUnreferencedWebError(original, request, start, buildSha);
	const second = await finishUnreferencedWebError(first, request, start, buildSha);

	expect(second.status).toBe(503);
	expect(second.headers.get('x-request-id')).toBe(requestId);
	expect(await second.text()).toBe(`Service unavailable (reference ${requestId})`);
	expect(second).toBe(first);
	expect(log).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
		fields: expect.objectContaining({ request_id: requestId, status_code: 503 })
	}));
});

it('overrides weaker security headers a route set', () => {
	vi.spyOn(console, 'log').mockImplementation(() => {});
	const routeHeaders = {
		'referrer-policy': 'unsafe-url', 'x-frame-options': 'SAMEORIGIN', 'strict-transport-security': 'max-age=0',
		'permissions-policy': 'publickey-credentials-get=()'
	};
	const { headers } = finishWebRequest(new Response('page', { headers: routeHeaders }), startWebRequest(request), '/', buildSha);

	expect(headers.get('referrer-policy')).toBe('no-referrer');
	expect(headers.get('x-frame-options')).toBe('DENY');
	expect(headers.get('strict-transport-security')).toMatch(/^max-age=31536000;/);
	expect(headers.get('strict-transport-security')).not.toMatch(/preload/);
	expect(headers.get('permissions-policy')).not.toMatch(/publickey-credentials/);
});
