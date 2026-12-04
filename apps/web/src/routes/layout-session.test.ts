import { describe, expect, it, vi } from 'vitest';
import { load } from './+layout.server.js';

function request(path: string, routeId: string, cookie?: string, status = 200) {
	const fetch = vi.fn(async () => new Response('{}', { status }));
	const setHeaders = vi.fn();
	const event = {
		route: { id: routeId },
		url: new URL(path, 'https://nntune.com'),
		cookies: { get: vi.fn(() => cookie) },
		platform: { env: { SESSION_API: { fetch } } },
		setHeaders
	} as Parameters<typeof load>[0];
	return { event, fetch, setHeaders };
}

describe('deployed member page sessions', () => {
	it.each(['/library', '/now-playing', '/settings', '/admin/invites'])(
		'redirects an anonymous request for %s before calling the API',
		async (path) => {
			const { event, fetch } = request(path, path);
			await expect(load(event)).rejects.toMatchObject({ status: 303, location: '/login' });
			expect(fetch).not.toHaveBeenCalled();
		}
	);

	it('checks the matched route even when the request path is encoded', async () => {
		const { event } = request('/%6cibrary', '/library');
		await expect(load(event)).rejects.toMatchObject({ status: 303, location: '/login' });
	});

	it('accepts a verified cookie and disables caching', async () => {
		const { event, fetch, setHeaders } = request('/settings', '/settings', 'verified');
		await load(event);
		expect(fetch).toHaveBeenCalledWith(
			new URL('https://nntune.com/v1/me/likes/session'),
			expect.objectContaining({
				headers: { cookie: '__Host-nntune-session=verified' },
				redirect: 'manual'
			})
		);
		expect(setHeaders).toHaveBeenCalledWith({ 'cache-control': 'private, no-store' });
	});

	it.each([[401, 303], [302, 503], [500, 503]])(
		'handles API status %s without serving the member page',
		async (status, decision) => {
			const { event } = request('/library', '/library', 'unverified', status);
			await expect(load(event)).rejects.toMatchObject({ status: decision });
		}
	);

	it('serves public routes without checking a cookie', async () => {
		const { event, fetch } = request('/signup', '/signup');
		await load(event);
		expect(event.cookies.get).not.toHaveBeenCalled();
		expect(fetch).not.toHaveBeenCalled();
	});
});
