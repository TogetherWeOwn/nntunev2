import type { PaywallModel } from './planLimit.js';
import { PAGE, type AccountSession } from '../auth-fence.js';
import { isJsonBodyTooLarge, readCappedJson } from '../api/cappedJson.js';
import { parseErrorBody, responseReference } from '../api/errors.js';
import { showRequestReference } from '#lib/shell/toasts.js';
import { isValidPlanRow, parseBillingDate, type PlanDTO } from './plans';
import { isNonNegativeFiniteNumber, isUsagePeriod, type UsageSnapshot } from './usage';

export type { PlanDTO } from './plans';

export type SubscriptionState = 'no_subscription' | 'active' | 'lapsed';

export interface SubscriptionDTO {
	state: SubscriptionState;
	planId: string | null;
	status:
		| 'trialing'
		| 'active'
		| 'past_due'
		| 'canceled'
		| 'unpaid'
		| 'paused'
		| 'incomplete'
		| 'incomplete_expired'
		| 'assigned'
		| null;
	currentPeriodEnd: string | null;
	graceUntil: string | null;
	cancelAtPeriodEnd: boolean;
	canChangePlan?: boolean;
	/** Status of the member's own paid subscription, sent only while `status` is `assigned`. */
	billingStatus?: string;
}

export class BillingApiError extends Error {
	readonly status: number;
	readonly paywall: PaywallModel | null;
	readonly code: string;
	readonly retryable: boolean;
	requestId?: string;

	constructor(
		status: number,
		label: string,
		hint = '',
		code = 'request_failed',
		retryable = false,
		paywall: PaywallModel | null = null
	) {
		super(`${label} failed (${status})${hint}`);
		this.name = 'BillingApiError';
		this.status = status;
		this.code = code;
		this.retryable = retryable;
		this.paywall = paywall;
	}
}

function isValidUsagePayload(
	data: unknown
): data is UsageSnapshot & { period: string; resetsAt: string } {
	if (typeof data !== 'object' || data === null || Array.isArray(data)) return false;
	const record = data as Record<string, unknown>;
	if (!isUsagePeriod(record.period) || !isNonNegativeFiniteNumber(record.streamSecondsMonth)) {
		return false;
	}
	const nextMonth = new Date(0);
	nextMonth.setUTCFullYear(Number(record.period.slice(0, 4)), Number(record.period.slice(5)), 1);
	return parseBillingDate(record.resetsAt) === nextMonth.getTime();
}

const SUBSCRIPTION_STATUSES = [
	'trialing',
	'active',
	'past_due',
	'canceled',
	'unpaid',
	'paused',
	'incomplete',
	'incomplete_expired',
	'assigned'
] as const;

const SUBSCRIPTION_STATES = ['no_subscription', 'active', 'lapsed'] as const;

function isValidSubscriptionPayload(data: unknown): data is SubscriptionDTO {
	if (typeof data !== 'object' || data === null || Array.isArray(data)) return false;
	const record = data as Record<string, unknown>;
	if (
		typeof record.state !== 'string' ||
		!(SUBSCRIPTION_STATES as readonly string[]).includes(record.state)
	)
		return false;
	if (
		record.planId !== null &&
		(typeof record.planId !== 'string' || record.planId.length === 0)
	)
		return false;
	if (
		record.status !== null &&
		(typeof record.status !== 'string' ||
			!(SUBSCRIPTION_STATUSES as readonly string[]).includes(record.status))
	)
		return false;
	if (record.currentPeriodEnd !== null && parseBillingDate(record.currentPeriodEnd) === null)
		return false;
	if ('graceUntil' in record) {
		const graceUntil = record.graceUntil;
		if (graceUntil !== undefined && graceUntil !== null && parseBillingDate(graceUntil) === null)
			return false;
	}
	if (typeof record.cancelAtPeriodEnd !== 'boolean') return false;
	if (record.billingStatus !== undefined && (typeof record.billingStatus !== 'string' || !record.billingStatus)) return false;
	return record.canChangePlan === undefined || typeof record.canChangePlan === 'boolean';
}

function isValidPlansPayload(data: unknown): data is { plans: PlanDTO[] } {
	if (typeof data !== 'object' || data === null || Array.isArray(data)) return false;
	const plans = (data as Record<string, unknown>).plans;
	if (!Array.isArray(plans)) return false;
	const ids = new Set<string>();
	for (const row of plans) {
		if (!isValidPlanRow(row) || ids.has(row.id)) return false;
		ids.add(row.id);
	}
	return true;
}

const BILLING_REQUEST_TIMEOUT_MS = 30_000;
type Feedback = 'interactive' | 'silent';

async function requestJson<T>(
	path: string,
	label: string,
	fetchFn: typeof fetch,
	init: RequestInit = {},
	owner?: AccountSession,
	feedback: Feedback = 'interactive'
): Promise<{ data: T; status: number }> {
	const controller = new AbortController();
	let timedOut = false;
	let requestId: string | undefined;
	const timeoutError = () => new BillingApiError(
		504,
		label,
		`: request timed out after ${BILLING_REQUEST_TIMEOUT_MS}ms deadline`,
		'request_timeout',
		true
	);
	let rejectDeadline!: (error: Error) => void;
	const deadline = new Promise<never>((_resolve, reject) => { rejectDeadline = reject; });
	const timer = setTimeout(() => {
		timedOut = true;
		const error = timeoutError();
		rejectDeadline(error);
		controller.abort(error);
	}, BILLING_REQUEST_TIMEOUT_MS);
	const stale = () => new DOMException('Account session ended', 'AbortError');
	const assertCurrent = () => {
		if (owner && !owner.isCurrent()) throw stale();
	};
	const onRetire = () => {
		const error = stale();
		rejectDeadline(error);
		controller.abort(error);
	};
	owner?.signal.addEventListener('abort', onRetire, { once: true });

	try {
		assertCurrent();
		const headers = fetchFn(path, {
			...init,
			headers: { ...init.headers as Record<string, string> | undefined, ...PAGE },
			...(owner && { cache: 'no-store', redirect: 'error' } as const),
			credentials: 'include',
			signal: controller.signal
		}).then((res) => {
			if (timedOut || (owner && !owner.isCurrent())) {
				void res.body?.cancel().catch(() => {});
				throw timedOut ? timeoutError() : stale();
			}
			return res;
		});
		const res = await Promise.race([headers, deadline]);
		assertCurrent();
		requestId = responseReference(res.headers);
		if (!res.ok) {
			const limits = feedback === 'interactive' && (res.status === 402 || res.status === 429)
				? import('./planLimit.js').catch(() => null) : null;
			let body: unknown = null;
			try {
				body = await Promise.race([readCappedJson(res), deadline]);
			} catch (error) {
				assertCurrent();
				if (timedOut) throw timeoutError();
				if (isJsonBodyTooLarge(error)) {
					const parsed = parseErrorBody(null, res.status);
					const hint = parsed.message ? `: ${parsed.message}` : '';
					throw new BillingApiError(res.status, label, hint, parsed.code, false, null);
				}
				if (!(error instanceof SyntaxError)) throw error;
			}
			assertCurrent();
			requestId ??= responseReference(res.headers, body);
			const parsed = parseErrorBody(body, res.status);
			const paywall = (await limits)?.paywallFromResponse({ status: res.status, headers: res.headers, body }) ?? null;
			assertCurrent();
			const hint = parsed.message ? `: ${parsed.message}` : '';
			throw new BillingApiError(res.status, label, hint, parsed.code, parsed.retryable, paywall);
		}
		try {
			const data = (await Promise.race([readCappedJson(res), deadline])) as T;
			assertCurrent();
			return { data, status: res.status };
		} catch (error) {
			assertCurrent();
			if (timedOut) throw timeoutError();
			if (isJsonBodyTooLarge(error)) {
				const parsed = parseErrorBody(null, res.status);
				const hint = parsed.message ? `: ${parsed.message}` : '';
				throw new BillingApiError(res.status, label, hint, parsed.code, false, null);
			}
			if (!(error instanceof SyntaxError)) throw error;
			const parsed = parseErrorBody(null, res.status);
			const hint = parsed.message ? `: ${parsed.message}` : '';
			throw new BillingApiError(res.status, label, hint, parsed.code, false, null);
		}
	} catch (error) {
		if (error instanceof BillingApiError) {
			error.requestId = requestId;
			if (feedback === 'interactive' && error.status >= 500) showRequestReference(requestId);
		}
		throw error;
	} finally {
		clearTimeout(timer);
		owner?.signal.removeEventListener('abort', onRetire);
	}
}

export async function fetchPlans(fetchFn: typeof fetch = fetch): Promise<PlanDTO[]> {
	const { data } = await requestJson<unknown>('/v1/plans', 'Load plans', fetchFn);
	if (!isValidPlansPayload(data)) throw new Error('Invalid plans payload');
	return data.plans;
}

export async function fetchUsage(
	fetchFn: typeof fetch = fetch,
	owner?: AccountSession
): Promise<UsageSnapshot & { period: string; resetsAt: string }> {
	const { data } = await requestJson<unknown>('/v1/me/usage', 'Load usage', fetchFn, {}, owner);
	if (!isValidUsagePayload(data)) throw new Error('Invalid usage payload');
	return data;
}

export async function fetchSubscription(
	fetchFn: typeof fetch = fetch,
	owner?: AccountSession,
	feedback?: Feedback
): Promise<SubscriptionDTO> {
	const { data } = await requestJson<unknown>('/v1/me/subscription', 'Load subscription', fetchFn, {}, owner, feedback);
	if (!isValidSubscriptionPayload(data)) throw new Error('Invalid subscription payload');
	return data;
}

function isAllowedRedirectUrl(value: unknown, origin: string): value is string {
	if (typeof value !== 'string') return false;
	// WHATWG URL parsing recovers an allowlisted host from a scheme without
	// an explicit authority (`https:checkout.stripe.com/...` parses with
	// hostname checkout.stripe.com), but a `window.location.href` assignment
	// of that same string resolves against the app origin instead — so the
	// raw string must carry the explicit `https://` authority up front.
	if (!/^https:\/\/[^/\\?#@\s]+(?=[/?#]|$)/.test(value)) return false;
	let parsed: URL;
	try {
		parsed = new URL(value);
	} catch {
		return false;
	}
	return parsed.origin === origin;
}

function redirectUrlOrThrow(
	data: unknown,
	status: number,
	label: string,
	hint: string,
	origin: string
): string {
	if (typeof data === 'object' && data !== null && !Array.isArray(data)) {
		const url = (data as Record<string, unknown>).url;
		if (isAllowedRedirectUrl(url, origin)) return url;
	}
	throw new BillingApiError(status, label, hint);
}

export async function startCheckout(
	planId: string,
	fetchFn: typeof fetch = fetch,
	owner?: AccountSession
): Promise<string> {
	if (!planId || /[^a-z0-9-]/.test(planId)) throw new Error('Invalid plan');
	const { data, status } = await requestJson<unknown>('/v1/billing/checkout', 'Start checkout', fetchFn, {
		method: 'POST',
		redirect: 'error',
		headers: { 'content-type': 'application/json' },
		body: JSON.stringify({ planId })
	}, owner);
	return redirectUrlOrThrow(data, status, 'Start checkout', ': Invalid checkout URL', 'https://checkout.stripe.com');
}

export function signupUrlForCheckoutFailure(planId: string, err: unknown): string | null {
	if (err instanceof BillingApiError && err.status === 401) {
		return `/signup?plan=${encodeURIComponent(planId)}`;
	}
	return null;
}

export async function openPortal(fetchFn: typeof fetch = fetch, owner?: AccountSession): Promise<string> {
	const { data, status } = await requestJson<unknown>('/v1/billing/portal', 'Open billing portal', fetchFn, {
		method: 'POST',
		redirect: 'error',
		headers: { 'content-type': 'application/json' },
		body: '{}'
	}, owner);
	return redirectUrlOrThrow(data, status, 'Open billing portal', ': Invalid portal URL', 'https://billing.stripe.com');
}

/** Call right before a redirect to payment, which locks the page. False: a playlist edit is unsent and the member stays, or someone else signed in while they were asked. */
export async function mayLeave(): Promise<boolean> {
	const detail: WindowEventMap['nntune:leave']['detail'] = {};
	window.dispatchEvent(new CustomEvent('nntune:leave', { detail }));
	return await detail.may ?? true;
}
