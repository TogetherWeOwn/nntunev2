import { SECURITY_HEADERS } from '#lib/security/headers.js';
import { BUILD_SHA } from '#lib/build.js';
import { rayReference, REQUEST_ID_HEADER } from '#lib/shell/toasts.js';
import { webAnalyticsBeacon, withWebAnalytics } from '#lib/observability/web-analytics.js';
import { memberPageDenial } from '#lib/server/member-session.js';
import { CF_WEB_ANALYTICS_TOKEN } from '$app/env/private';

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

/**
 * Apply the security headers to every response — pages, `+server` endpoints
 * under `/api/*`, redirects, and SvelteKit's built-in error responses all
 * flow back through `resolve`. The Content-Security-Policy header itself is
 * emitted by SvelteKit's `csp` option (see `vite.config.ts`), which owns
 * the per-request nonces; only the static headers belong here. `set` (not
 * `append`) so a route can never weaken or duplicate them, and per-route
 * cache headers (demo audio/artwork, no-store operational endpoints) are
 * left untouched. Rendered pages also get the Cloudflare Web Analytics
 * beacon when `CF_WEB_ANALYTICS_TOKEN` holds a site token.
 */
export const handle: Handle = async ({ event, resolve }) => {
	const start = Date.now();
	const ray = rayReference(event.request.headers.get('cf-ray'));
	const traceId = ray ? ray + '0000000000000000' : crypto.randomUUID().replaceAll('-', '');
	const requestId = traceId.slice(0, 16);
	event.locals.traceId = traceId;
	const beacon = webAnalyticsBeacon(CF_WEB_ANALYTICS_TOKEN);
	const denial = await memberPageDenial(event);
	const response = denial ?? (beacon
		? await resolve(event, { transformPageChunk: ({ html }) => withWebAnalytics(html, beacon) })
		: await resolve(event));
	for (const [name, value] of Object.entries(SECURITY_HEADERS)) {
		response.headers.set(name, value);
	}
	response.headers.set(REQUEST_ID_HEADER, requestId);
	const status = response.status;
	if (status >= 400) response.headers.set('cache-control', 'no-store');
	const end = Date.now();
	console.log({
		ts: new Date(end).toISOString(),
		level: status >= 500 ? 'error' : status >= 400 ? 'warn' : 'info',
		worker: 'web',
		trace_id: traceId,
		event: 'web.request.served',
		fields: {
			request_id: requestId,
			route: event.route.id ?? 'unknown',
			build_sha: BUILD_SHA,
			status_code: status,
			duration_ms: end - start,
			error_class: status >= 500 ? 'server_error' : status >= 400 ? 'client_error' : null
		}
	});
	return response;
};
