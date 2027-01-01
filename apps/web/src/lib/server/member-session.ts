import { signInHref } from '#lib/return-path.js';
import { isGuestRoute } from '#lib/shell/public-routes.js';
import { SESSION_API, TEST_SITE_ORIGIN } from '$app/env/private';
import type { RequestEvent } from '@sveltejs/kit';

const deployedOrigins = new Set(['https://nntune.com', 'https://staging.nntune.com']);
const loopbackHosts = new Set(['localhost', '127.0.0.1', '[::1]']);
const sessionCookie = '__Host-nntune-session';

export async function memberPageDenial({ route, url, cookies, setHeaders, locals }: RequestEvent) {
	if (isGuestRoute(route.id)) return;

	const api = SESSION_API;
	const denied = (status: number, location?: string) => {
		const headers = new Headers({ 'cache-control': 'private, no-store' });
		if (location) headers.set('location', location);
		return new Response(null, { status, headers });
	};
	const unauthenticated = () => url.pathname.startsWith('/api/')
		? Response.json(
			{
				code: 'unauthorized',
				message: 'unauthorized',
				retryable: false,
				request_id: locals.traceId?.slice(0, 16)
			},
			{ status: 401, headers: { 'cache-control': 'private, no-store' } }
		)
		: denied(303, signInHref(url));
	if (!deployedOrigins.has(url.origin) && !(TEST_SITE_ORIGIN && url.origin === TEST_SITE_ORIGIN)) {
		if (!api && loopbackHosts.has(url.hostname)) return;
		return denied(404);
	}

	const session = cookies.get(sessionCookie, { decode: (value) => value });
	if (!session) return unauthenticated();
	if (!api) return denied(503);

	const response = await api.fetch(new URL('/v1/me/likes/session', url.origin), {
		headers: { cookie: `${sessionCookie}=${session}` },
		redirect: 'manual',
		signal: AbortSignal.timeout(5_000)
	}).catch(() => null);
	await response?.body?.cancel().catch(() => {});
	if (response?.status === 401) return unauthenticated();
	if (response?.status !== 200) return denied(503);
	if (url.pathname === '/admin') return denied(303, '/admin/invites');
	setHeaders({ 'cache-control': 'private, no-store' });
}
