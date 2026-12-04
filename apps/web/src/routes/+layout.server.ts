import { error, redirect } from '@sveltejs/kit';
import { matchesBoundary } from '#lib/shell/public-routes.js';
import type { LayoutServerLoad } from './$types';

const privateRoutes = ['/library', '/now-playing', '/settings', '/admin'];
const deployedOrigins = new Set(['https://nntune.com', 'https://staging.nntune.com']);
const sessionCookie = '__Host-nntune-session';

export const load: LayoutServerLoad = async ({ route, url, cookies, platform, setHeaders }) => {
	if (!privateRoutes.some((path) => matchesBoundary(route.id ?? '', path))) return;
	// Local web fixtures run without a deployed API service.
	if (!deployedOrigins.has(url.origin)) return;
	setHeaders({ 'cache-control': 'private, no-store' });

	const session = cookies.get(sessionCookie, { decode: (value) => value });
	if (!session) redirect(303, '/login');
	const api = platform?.env?.SESSION_API;
	if (!api) error(503, 'Sign-in verification unavailable');

	// The API checks signature, expiry, revocation and account deletion. Send
	// only the app cookie to the fixed service binding and discard the body.
	const response = await api.fetch(new URL('/v1/me/likes/session', url.origin), {
		headers: { cookie: `${sessionCookie}=${session}` },
		redirect: 'manual',
		signal: AbortSignal.timeout(5_000)
	}).catch(() => null);
	await response?.body?.cancel().catch(() => {});
	if (response?.status === 401) redirect(303, '/login');
	if (response?.status !== 200) error(503, 'Sign-in verification unavailable');
};
