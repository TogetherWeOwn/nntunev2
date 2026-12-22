export function readyResponse(): Response {
	return Response.json(
		{ ok: true },
		{ status: 200, headers: { 'cache-control': 'no-store' } }
	);
}

export function notReadyResponse(retryAfterSeconds: number): Response {
	return Response.json(
		{ ok: false },
		{
			status: 503,
			headers: {
				'cache-control': 'no-store',
				'retry-after': String(Math.max(0, Math.floor(retryAfterSeconds)))
			}
		}
	);
}
