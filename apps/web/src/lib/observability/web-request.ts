import { SECURITY_HEADERS } from '../security/headers.js';
import { rayReference, REQUEST_ID_HEADER } from '../shell/toasts.js';

export function startWebRequest(request: Request) {
	const start = Date.now();
	const ray = rayReference(request.headers.get('cf-ray'));
	const traceId = ray ? ray + '0000000000000000' : crypto.randomUUID().replaceAll('-', '');
	return { start, traceId };
}

const securityHeaders = Object.entries(SECURITY_HEADERS);

export function finishWebRequest(
	response: Response,
	{ start, traceId }: ReturnType<typeof startWebRequest>,
	route: string,
	buildSha: string
): Response {
	const requestId = traceId.slice(0, 16);
	for (const [name, value] of securityHeaders) response.headers.set(name, value);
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
			route,
			build_sha: buildSha,
			status_code: status,
			duration_ms: end - start,
			error_class: status >= 500 ? 'server_error' : status >= 400 ? 'client_error' : null
		}
	});
	return response;
}
