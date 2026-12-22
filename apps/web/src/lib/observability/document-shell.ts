import { withProtectedPlayerCsp } from '../security/headers.js';
import { webAnalyticsBeacon, withWebAnalytics } from './web-analytics.js';
import { finishWebRequest, startWebRequest } from './web-request.js';

export type DocumentShell = { html: string; csp: string };

export function serveDocumentShell(
	request: Request,
	shells: Record<string, DocumentShell>,
	buildSha: string,
	analyticsToken: string | undefined,
	protectedPlayer?: string
): Response | undefined {
	if (request.method !== 'GET' && request.method !== 'HEAD') return;
	const path = new URL(request.url).pathname;
	if (!Object.hasOwn(shells, path)) return;

	const trace = startWebRequest(request);
	const shell = shells[path]!;
	const body = request.method === 'HEAD' ? null : withWebAnalytics(shell.html, webAnalyticsBeacon(analyticsToken));
	const response = new Response(body, {
		headers: {
			'content-type': 'text/html; charset=utf-8',
			'content-security-policy': withProtectedPlayerCsp(shell.csp, protectedPlayer),
			'cache-control': 'no-cache'
		}
	});
	return finishWebRequest(response, trace, path, buildSha);
}
