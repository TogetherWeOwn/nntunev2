import { beforeEach, describe, expect, it, vi } from 'vitest';
import { memberPageDenial } from '#lib/server/member-session.js';

const { workerEnv } = vi.hoisted(() => ({
	workerEnv: { SESSION_API: undefined as { fetch: typeof fetch } | undefined }
}));
vi.mock('$app/env/private', () => ({
	get SESSION_API() {
		return workerEnv.SESSION_API;
	}
}));

beforeEach(() => {
	workerEnv.SESSION_API = undefined;
});

function request(path: string, routeId: string, cookie?: string, status = 200) {
	const fetch = vi.fn(async () => new Response('{}', { status }));
	workerEnv.SESSION_API = { fetch };
	const setHeaders = vi.fn();
	const event = {
		route: { id: routeId },
		url: new URL(path, 'https://nntune.com'),
		cookies: { get: vi.fn(() => cookie) },
		locals: { traceId: '0123456789abcdef0123456789abcdef' },
		setHeaders
	} as unknown as Parameters<typeof memberPageDenial>[0];
	return { event, fetch, setHeaders };
}

describe('deployed member page sessions', () => {
	it.each(['/library', '/now-playing', '/settings', '/admin/invites', '/account/security', '/home', '/search'])(
		'redirects an anonymous request for %s before calling the API',
		async (path) => {
			const { event, fetch } = request(path, path);
			const response = await memberPageDenial(event);
			expect(response?.status).toBe(303);
			expect(response?.headers.get('location')).toBe('/login');
			expect(fetch).not.toHaveBeenCalled();
		}
	);

	it('checks the matched route even when the request path is encoded', async () => {
		const { event } = request('/%6cibrary', '/library');
		expect((await memberPageDenial(event))?.status).toBe(303);
	});

	it('accepts a verified cookie and disables caching', async () => {
		const { event, fetch, setHeaders } = request('/settings', '/settings', 'verified');
		expect(await memberPageDenial(event)).toBeUndefined();
		expect(fetch).toHaveBeenCalledWith(
			new URL('https://nntune.com/v1/me/likes/session'),
			expect.objectContaining({
				headers: { cookie: '__Host-nntune-session=verified' },
				redirect: 'manual'
			})
		);
		expect(setHeaders).toHaveBeenCalledWith({ 'cache-control': 'private, no-store' });
	});

	it('accepts a verified staging cookie from the Worker binding without event.platform', async () => {
		const { event, fetch, setHeaders } = request('/library', '/library', 'verified');
		const stagingEvent = { ...event, url: new URL('https://staging.nntune.com/library') };
		expect(await memberPageDenial(stagingEvent)).toBeUndefined();
		expect(fetch).toHaveBeenCalledWith(
			new URL('https://staging.nntune.com/v1/me/likes/session'),
			expect.objectContaining({ headers: { cookie: '__Host-nntune-session=verified' } })
		);
		expect(setHeaders).toHaveBeenCalledWith({ 'cache-control': 'private, no-store' });
	});

	it.each([[401, 303], [302, 503], [500, 503]])(
		'handles API status %s without serving the member page',
		async (status, decision) => {
			const { event } = request('/library', '/library', 'unverified', status);
			expect((await memberPageDenial(event))?.status).toBe(decision);
		}
	);

	it('fails closed if the deployed binding is missing or rejects the request', async () => {
		const { event, fetch } = request('/settings', '/settings', 'unverified');
		workerEnv.SESSION_API = undefined;
		expect((await memberPageDenial(event))?.status).toBe(503);
		workerEnv.SESSION_API = { fetch };
		fetch.mockRejectedValueOnce(new Error('unavailable'));
		expect((await memberPageDenial(event))?.status).toBe(503);
	});

	it('refuses private pages on an unexpected host', async () => {
		const { event, fetch } = request('https://nntune-web.example.workers.dev/library', '/library');
		expect((await memberPageDenial(event))?.status).toBe(404);
		expect(fetch).not.toHaveBeenCalled();
	});

	it.each(['/', '/login', '/signup', '/api/health', '/manifest.webmanifest', '/.well-known/security.txt'])(
		'serves public route %s without checking a cookie',
		async (path) => {
			const { event, fetch } = request(path, path);
			expect(await memberPageDenial(event)).toBeUndefined();
			expect(event.cookies.get).not.toHaveBeenCalled();
			expect(fetch).not.toHaveBeenCalled();
		}
	);
});
