import { BUILD_SHA } from '#lib/build.js';
import { addWebErrorReference, finishWebRequest, startWebRequest } from '#lib/observability/web-request.js';
import { allowFraming, EMBED_ROUTE, withProtectedPlayerCsp } from '#lib/security/headers.js';
import { webAnalyticsBeacon, withWebAnalytics } from '#lib/observability/web-analytics.js';
import { withFirstLoadTitle } from '#lib/shell/first-load-titles.js';
import { memberPageDenial } from '#lib/server/member-session.js';
import { building } from '$app/env';
import { CF_WEB_ANALYTICS_TOKEN, PROTECTED_PLAYER } from '$app/env/private';

import type { Handle, HandleServerError } from '@sveltejs/kit/hooks';

declare global {
	namespace App {
		interface Error { request_id?: string }
		interface Locals { traceId?: string }
	}
}

export const handleError: HandleServerError = ({ event }) => ({
	request_id: event.locals.traceId?.slice(0, 16)
});

function needsErrorReference(response: Response): boolean {
	// SvelteKit's method error bypasses handleError and can omit Content-Type.
	const contentType = response.headers.get('content-type');
	const methodError = response.status === 405 && response.headers.has('allow') &&
		(contentType === null || contentType.startsWith('text/plain'));
	return response.body === null || methodError;
}

export const handle: Handle = async ({ event, resolve }) => {
	if (building) return resolve(event);
	const request = startWebRequest(event.request);
	event.locals.traceId = request.traceId;
	const beacon = webAnalyticsBeacon(CF_WEB_ANALYTICS_TOKEN);
	const canonical = event.url.hostname === 'www.nntune.com' &&
		event.url.pathname !== '/' && event.route.id !== '/manifest.webmanifest';
	const denial = canonical
		? new Response(null, { status: 308, headers: { location: 'https://nntune.com' + event.url.pathname + event.url.search } })
		: await memberPageDenial(event);
	let response = denial ?? await resolve(event, {
		transformPageChunk: ({ html }) => {
			const titled = withFirstLoadTitle(html, event.route.id);
			return beacon ? withWebAnalytics(titled, beacon) : titled;
		}
	});
	const csp = response.headers.get('content-security-policy');
	if (csp) response.headers.set('content-security-policy', withProtectedPlayerCsp(csp, PROTECTED_PLAYER));
	if (response.status >= 400 && event.request.method !== 'HEAD' && needsErrorReference(response)) {
		response = await addWebErrorReference(response, request.traceId.slice(0, 16));
	}
	const finished = finishWebRequest(response, request, event.route.id ?? 'unknown', BUILD_SHA);
	return event.route.id === EMBED_ROUTE ? allowFraming(finished) : finished;
};
