import { pushToast, readToasts } from '#lib/shell/toasts.js';

export const REQUEST_ID_HEADER = 'x-request-id';

export function rayReference(value: string | null): string | undefined {
	return /^([\da-f]{16})-[a-z]{3}$/i.exec(value ?? '')?.[1]?.toLowerCase();
}

export function responseReference(headers: Headers, body?: unknown): string | undefined {
	const fromBody = body && typeof body === 'object' && Object.hasOwn(body, 'request_id')
		? (body as { request_id: unknown }).request_id
		: undefined;
	return [headers.get(REQUEST_ID_HEADER), fromBody].find(
		(value): value is string => typeof value === 'string' && value.length === 16 && /^[\da-f]+$/.test(value)
	) ?? rayReference(headers.get('cf-ray'));
}

export function showRequestReference(requestId: string | undefined): void {
	if (!requestId || typeof window === 'undefined') return;
	if (readToasts().some((toast) => toast.requestId === requestId)) return;
	pushToast('', { requestId });
}
