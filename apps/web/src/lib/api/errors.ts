import type { PaywallModel } from '../billing/planLimit.js';

export class ApiError extends Error {
	readonly status: number;
	readonly code: string;
	readonly paywall: PaywallModel | null;
	readonly retryable: boolean;
	retryAfterSeconds?: number;
	requestId?: string;
	siteKey?: string;
	/** The decoded error body, unvalidated, for callers that read a typed reason from it. */
	body?: unknown;
	/** The API refused a request that named no sign-in. */
	needsReload?: boolean;

	constructor(
		status: number,
		code: string,
		message: string,
		paywall: PaywallModel | null = null,
		retryable = false
	) {
		super(message);
		this.name = 'ApiError';
		this.status = status;
		this.code = code;
		this.paywall = paywall;
		this.retryable = retryable;
	}
}

/** The private-listening refusal only. Every other 403 means something else and keeps its own message. */
export function isPrivateListeningRefusal(cause: unknown): boolean {
	return cause instanceof ApiError && cause.status === 403 && cause.code === 'forbidden' &&
		(cause.body as { reason?: unknown } | null | undefined)?.reason === 'private_listening';
}

export const KNOWN_ERROR_CODES = new Set([
	'unauthorized',
	'invalid_invite',
	'reauth_required',
	'provider_auth_expired',
	'plan_limit_exceeded',
	'subscription_required',
	'forbidden',
	'turnstile_required',
	'api_playback_not_approved',
	'not_found',
	'conflict',
	'account_deleting',
	'invalid_request',
	'MB_SEARCH_EMPTY_QUERY',
	'payload_too_large',
	'range_not_satisfiable',
	'validation_failed',
	'rate_limited',
	'internal_error',
	'corrupt_content',
	'upstream_unavailable',
	'upstream_circuit_open',
	'transport_port_not_allowed',
	'service_unavailable',
	'library_full',
	'superseded',
	'piece_budget_exhausted'
]);

export const CLIENT_LOCAL_ERROR_CODES = new Set(['request_timeout']);

export interface ParsedApiError {
	code: string;
	message: string;
	retryable: boolean;
}

export function codeFromStatus(status: number): string {
	if (status === 400) return 'invalid_request';
	if (status === 401) return 'unauthorized';
	if (status === 402) return 'plan_limit_exceeded';
	if (status === 403) return 'forbidden';
	if (status === 404) return 'not_found';
	if (status === 409) return 'conflict';
	if (status === 413) return 'payload_too_large';
	if (status === 416) return 'range_not_satisfiable';
	if (status === 422) return 'validation_failed';
	if (status === 429) return 'rate_limited';
	if (status === 503) return 'service_unavailable';
	return 'request_failed';
}

export function retryableFromStatus(status: number): boolean {
	return status === 429 || status >= 500;
}

export function parseErrorBody(body: unknown, status: number): ParsedApiError {
	const fallback: ParsedApiError = {
		code: codeFromStatus(status),
		message: `request failed with status ${status}`,
		retryable: retryableFromStatus(status)
	};
	if (!body || typeof body !== 'object' || Array.isArray(body)) return fallback;
	const record = body as { code?: unknown; message?: unknown; retryable?: unknown; error?: unknown };
	const detail = Object.hasOwn(record, 'message') ? record.message : undefined;
	const legacy = Object.hasOwn(record, 'error') ? record.error : undefined;
	const message =
		typeof detail === 'string' && detail.length > 0
			? detail
			: typeof legacy === 'string' && legacy.length > 0
				? legacy
				: fallback.message;
	const code = Object.hasOwn(record, 'code') ? record.code : undefined;
	const retryable = Object.hasOwn(record, 'retryable') && typeof record.retryable === 'boolean'
		? record.retryable : fallback.retryable;
	if (typeof code === 'string') {
		const known = KNOWN_ERROR_CODES.has(code) || CLIENT_LOCAL_ERROR_CODES.has(code) ||
			code === 'indexer_auth_expired';
		const authCode = code === 'unauthorized' || code === 'reauth_required' ||
			code === 'provider_auth_expired' || code === 'indexer_auth_expired';
		return { code: known && (!authCode || status === 401) ? code : 'request_failed', message, retryable };
	}
	if (status === 401 && (legacy === 'provider_auth_expired' || legacy === 'indexer_auth_expired')) {
		return { code: legacy, message, retryable };
	}
	return { code: fallback.code, message, retryable: fallback.retryable };
}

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
