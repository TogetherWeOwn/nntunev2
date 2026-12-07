import { SECURITY_HEADERS } from '../security/headers.js';
import { rayReference, REQUEST_ID_HEADER } from '../shell/toasts.js';

export function startWebRequest(request: Request, start = Date.now()) {
	const ray = rayReference(request.headers.get('cf-ray'));
	const traceId = ray ? ray + '0000000000000000' : crypto.randomUUID().replaceAll('-', '');
	return { start, traceId };
}

export async function addWebErrorReference(response: Response, requestId: string): Promise<Response> {
	const headers = new Headers(response.headers);
	headers.delete('content-length');
	headers.delete('content-encoding');
	headers.delete('etag');
	const { status, statusText } = response;
	const init = { headers, status, statusText };

	if (response.body !== null && !response.headers.has('content-encoding')) {
		const mediaType = headers.get('content-type')?.split(';', 1)[0]?.trim().toLowerCase();
		if (!mediaType || mediaType === 'text/plain') {
			return new Response(`${await response.text()} (reference ${requestId})`, init);
		}
		if (mediaType === 'application/json') {
			const details: unknown = await response.json().catch(() => null);
			if (details && typeof details === 'object' && !Array.isArray(details)) {
				return Response.json({ ...details, request_id: requestId }, init);
			}
		}
	}

	headers.delete('content-type');
	return Response.json({ request_id: requestId }, init);
}

export async function finishUnreferencedWebError(
	response: Response,
	request: Request,
	start: number,
	buildSha: string
): Promise<Response> {
	// Kit can reject requests before calling the hook. Its adapter also serves assets.
	if (response.status < 400 || response.headers.has(REQUEST_ID_HEADER)) return response;

	const trace = startWebRequest(request, start);
	const error = request.method === 'HEAD'
		? new Response(null, response)
		: await addWebErrorReference(response, trace.traceId.slice(0, 16));
	return finishWebRequest(error, trace, 'unknown', buildSha);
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
