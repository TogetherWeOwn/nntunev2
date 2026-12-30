import { beforeEach, describe, expect, it, vi } from 'vitest';
import { memberPageDenial } from '#lib/server/member-session.js';

const { workerEnv } = vi.hoisted(() => ({
	workerEnv: {
		SESSION_API: undefined as { fetch: typeof fetch } | undefined,
		TEST_SITE_ORIGIN: undefined as string | undefined
	}
}));
vi.mock('$app/env/private', () => ({
	get SESSION_API() {
		return workerEnv.SESSION_API;
	},
	get TEST_SITE_ORIGIN() {
		return workerEnv.TEST_SITE_ORIGIN;
	}
}));

beforeEach(() => {
	workerEnv.SESSION_API = undefined;
	workerEnv.TEST_SITE_ORIGIN = undefined;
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
			expect(response?.headers.get('location')).toBe('/login?next=' + encodeURIComponent(path));
			expect(fetch).not.toHaveBeenCalled();
		}
	);

	it('does not forward an over-limit destination to login', async () => {
		const { event } = request('/track/song?t=90&campaign='.padEnd(2049, 'a'), '/track/[mbid]');
		const denied = await memberPageDenial(event);
		expect(denied?.status).toBe(303);
		expect(denied?.headers.get('location')).toBe('/login');
	});

	it('keeps the query of the page that was asked for', async () => {
		const { event } = request('/search?q=blue%20train&type=album', '/search');
		expect((await memberPageDenial(event))?.headers.get('location'))
			.toBe('/login?next=%2Fsearch%3Fq%3Dblue%2520train%26type%3Dalbum');
	});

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

	describe('a PR preview site', () => {
		const site = 'https://ts-nntunev2-pr1-web.example.workers.dev';

		it('serves member pages on its own origin only, and still verifies the cookie', async () => {
			workerEnv.TEST_SITE_ORIGIN = site;
			const { event, fetch, setHeaders } = request('/library', '/library', 'verified');
			const own = { ...event, url: new URL('/library', site) };
			expect(await memberPageDenial(own)).toBeUndefined();
			expect(fetch).toHaveBeenCalledWith(new URL('/v1/me/likes/session', site), expect.anything());
			expect(setHeaders).toHaveBeenCalled();
			const other = { ...event, url: new URL('https://ts-nntunev2-pr2-web.example.workers.dev/library') };
			expect((await memberPageDenial(other))?.status).toBe(404);
			const anonymous = request('/library', '/library');
			expect((await memberPageDenial({ ...anonymous.event, url: new URL('/library', site) }))?.status).toBe(303);
		});

		it.each([undefined, '', 'https://nntune.com', 'http://x.workers.dev', 'https://evil.example', site + '/'])(
			'keeps refusing member pages when the origin is %s',
			async (value) => {
				workerEnv.TEST_SITE_ORIGIN = value;
				const { event, fetch } = request(site + '/library', '/library', 'verified');
				expect((await memberPageDenial(event))?.status).toBe(404);
				expect(fetch).not.toHaveBeenCalled();
			}
		);

		it('leaves nntune.com and staging behaviour unchanged', async () => {
			workerEnv.TEST_SITE_ORIGIN = site;
			for (const host of ['https://nntune.com', 'https://staging.nntune.com']) {
				const { event } = request('/library', '/library');
				const anonymous = { ...event, url: new URL('/library', host) };
				expect((await memberPageDenial(anonymous))?.status).toBe(303);
			}
		});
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
