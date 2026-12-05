import { isPublicPath } from '#lib/shell/public-routes.js';
import { SESSION_API } from '$app/env/private';
import type { RequestEvent } from '@sveltejs/kit';

const deployedOrigins = new Set(['https://nntune.com', 'https://staging.nntune.com']);
const loopbackHosts = new Set(['localhost', '127.0.0.1', '[::1]']);
const sessionCookie = '__Host-nntune-session';

export async function memberPageDenial({ route, url, cookies, setHeaders }: RequestEvent) {
	const memberPage = route.id !== null && !isPublicPath(route.id) &&
		!route.id.startsWith('/api/') && route.id !== '/manifest.webmanifest' &&
		route.id !== '/.well-known/security.txt';
	if (!memberPage && url.pathname !== '/admin') return;

	const api = SESSION_API;
	const denied = (status: number, location?: string) => {
		const headers = new Headers({ 'cache-control': 'private, no-store' });
		if (location) headers.set('location', location);
		return new Response(null, { status, headers });
	};
	if (!deployedOrigins.has(url.origin)) {
		// Local web fixtures run without a deployed API service.
		if (!api && loopbackHosts.has(url.hostname)) return;
		return denied(404);
	}

	const session = cookies.get(sessionCookie, { decode: (value) => value });
	if (!session) return denied(303, '/login');
	if (!api) return denied(503);

	// The API checks signature, expiry, revocation and account deletion. Send
	// only the app cookie to the fixed service binding and discard the body.
	const response = await api.fetch(new URL('/v1/me/likes/session', url.origin), {
		headers: { cookie: `${sessionCookie}=${session}` },
		redirect: 'manual',
		signal: AbortSignal.timeout(5_000)
	}).catch(() => null);
	await response?.body?.cancel().catch(() => {});
	if (response?.status === 401) return denied(303, '/login');
	if (response?.status !== 200) return denied(503);
	if (url.pathname === '/admin') return denied(303, '/admin/invites');
	setHeaders({ 'cache-control': 'private, no-store' });
}
