import { KNOWN_ERROR_CODES } from '../api/errors.js';
import { formatResetInstant, isNonNegativeFiniteNumber } from './usage';

/**
 * Plan-limit (402/429) handling: turn a limit response into a paywall model
 * instead of a dead-end error toast.
 *
 * Server-side limit codes are owned by the API (see `e2e/helpers/contract.ts`
 * `PLAN_LIMIT_STATUSES`); this module consumes them, it does not redefine
 * them:
 *
 * - 402 -> terminal: the plan limit is exhausted for the period. The only
 *   way forward is an upgrade, so the paywall shows current usage and an
 *   upgrade CTA to `/pricing`.
 * - 402 `subscription_required` (spec §4): playback-only gate — browsing,
 *   search and library stay usable. `reason: never_subscribed` routes to
 *   `/pricing`; `reason: lapsed` routes to `/account/billing` (portal).
 * - 402 `plan_limit_exceeded` (spec §3.3): the monthly cap surface, but
 *   only when `x-plan-limit` names the `stream_hours_month` dimension —
 *   the same code covers other caps (the daily ingest guard sends
 *   `ingest_today=5`), and those get the generic plan-limit copy rather
 *   than exhausted-listening-hours wording. `x-plan-reset` carries the
 *   server's static `next-utc-month` hint, rendered as the next UTC
 *   month start. `track_requests_month` names the spent monthly
 *   missing-track request quota and gets its own copy.
 * - 429 -> retryable: the same paywall, plus a retry countdown parsed from
 *   the `Retry-After` header (delta-seconds or HTTP-date). The user can wait
 *   out the countdown or upgrade immediately. `x-plan-limit:
 *   concurrent_streams=<cap>` names the other-device surface (spec §3.4's
 *   two-level truth: the other device pauses itself within ~15 s, its
 *   next track is refused, already-delivered audio is not recalled). The
 *   lease is not plan-raisable — every plan allows one concurrent stream —
 *   so that model explains the other device and omits the upgrade CTA.
 *
 * The wire shape of the limit headers is `x-plan-limit: <dimension>=<cap>`
 * (server `Denial::headers`); the cap is validated before matching the dimension.
 *
 * Analytics: when the paywall is displayed, `trackPaywallShown` fires the
 * event {@link PAYWALL_SHOWN_EVENT} (`usage_limit_paywall_shown`) exactly
 * once with coarse limit facts only — `{ kind, status, code,
 * retryAfterSeconds }`. Never PII: no email, user id, token, or password.
 * The default sink in the app layout re-dispatches it as a same-named
 * `CustomEvent` on `window` for whatever analytics host is attached.
 *
 * Display plumbing: API clients call {@link paywallFromResponse} on any
 * non-OK response; it builds the model (null for non-limit statuses) and
 * notifies listeners registered via {@link onPaywall}. The root layout is
 * the listener and renders `PaywallModal`. In the browser, a response received
 * before the root layout subscribes is retained and replayed to the first
 * listener so cold-load failures cannot disappear; SSR calls remain a no-op.
 */

/** Documented analytics event fired once per paywall display. No PII. */
export const PAYWALL_SHOWN_EVENT = 'usage_limit_paywall_shown';

/** The upgrade CTA lands on pricing; the page owns plan selection. */
export const PRICING_HREF = '/pricing';

/** Lapsed subscriptions manage payment on the billing page (portal). */
export const BILLING_HREF = '/account/billing';

export interface PaywallModel {
	/** `terminal` (402: upgrade is the only path) or `retryable` (429: wait or upgrade). */
	kind: 'terminal' | 'retryable';
	/** HTTP status that produced this model (402 or 429). */
	status: number;
	/** Server limit code (`plan_limit_exceeded`, `subscription_required`, `rate_limited`, ...) when the body named one. */
	code: string | null;
	/**
	 * CTA destination (pricing, or the billing page for lapsed
	 * subscriptions), or null when no plan change can help (the
	 * concurrent-stream lease: every plan plays on one device at a
	 * time, so the modal omits the upgrade action instead of promising
	 * one that changes nothing).
	 */
	ctaHref: '/pricing' | '/account/billing' | null;
	/** CTA link text; the modal falls back to its upgrade wording when omitted. */
	ctaLabel?: string;
	headline: string;
	/** Names the current usage (exact figures when the body carried them). */
	detail: string;
	/** Seconds until retry may succeed; null when unknown or not applicable. */
	retryAfterSeconds: number | null;
	/** Human countdown line for `retryAfterSeconds`; null when there is nothing to count. */
	countdownText: string | null;
	/** Explicit UI retry only; omitted when dismissal should just restore focus. Never analytics. */
	retry?: () => void;
	/** `x-plan-limit` dimension, set only where a page may withdraw its own prompt. */
	dimension?: string;
}

export interface LimitResponseLike {
	status: number;
	headers: Headers;
	/** Parsed JSON body when the caller already read it; tolerated in any shape. */
	body?: unknown;
}

export type TrackFn = (name: string, props: Record<string, unknown>) => void;

function asRecord(value: unknown): Record<string, unknown> | null {
	return typeof value === 'object' && value !== null && !Array.isArray(value)
		? (value as Record<string, unknown>)
		: null;
}

/** Look for usage counts on the body or in one of the supported direct wrappers. */
function pickNumber(record: Record<string, unknown>, keys: string[]): number | null {
	for (const source of [record, asRecord(record.usage), asRecord(record.data)]) {
		if (!source) continue;
		for (const key of keys) {
			const value = source[key];
			if (isNonNegativeFiniteNumber(value)) return value;
		}
	}
	return null;
}

function pickString(record: Record<string, unknown>, keys: string[]): string | null {
	for (const key of keys) {
		const value = record[key];
		if (typeof value === 'string' && value.length > 0) return value;
	}
	return null;
}

/** Server limit code from `{ code }`, `{ error: "code" }`, or `{ error: { code } }`. */
function isKnownErrorCode(code: string): boolean {
	return KNOWN_ERROR_CODES.has(code) || code === 'indexer_auth_expired';
}

function bodyCode(body: unknown): string | null {
	const record = asRecord(body);
	if (!record) return null;
	const direct = pickString(record, ['code']);
	if (direct && isKnownErrorCode(direct)) return direct;
	// A string `error` only counts as a code when it is registered; a prose
	// message or unknown legacy value is not an analytics code.
	if (typeof record.error === 'string' && isKnownErrorCode(record.error)) {
		return record.error;
	}
	const nested = pickString(asRecord(record.error) ?? {}, ['code']);
	return nested && isKnownErrorCode(nested) ? nested : null;
}

/** One named string field from the error body (`reason`), tolerated in any shape. */
function bodyField(body: unknown, key: string): string | null {
	const record = asRecord(body);
	return record ? pickString(record, [key]) : null;
}

/**
 * Limit dimension from `x-plan-limit: <dimension>=<cap>` (the server's
 * `Denial::headers` shape). Bare dimension names are tolerated; an absent
 * or blank header yields null, which never picks a dimensioned surface.
 */
function limitDimension(headers: Headers): string | null {
	const raw = headers.get('x-plan-limit');
	if (raw === null) return null;
	return /^([a-z_]+)(?:=\d+)?$/.exec(raw.trim())?.[1] ?? null;
}

/**
 * At-cap detail (spec §3.3): new playback pauses until the reset instant
 * or an upgrade; a track already playing finishes. `x-plan-reset` is the
 * server's static `next-utc-month` hint (never a timestamp to parse), so
 * the instant rendered is the next UTC month start computed from `now`
 * via the §3.2 reset formatter; a literal date value still renders as-is.
 */
function atCapDetail(headers: Headers, now: Date = new Date()): string {
	const hint = headers.get('x-plan-reset')?.trim();
	const resetsAt =
		hint === 'next-utc-month'
			? new Date(Date.UTC(now.getUTCFullYear(), now.getUTCMonth() + 1, 1)).toISOString()
			: hint;
	const reset = formatResetInstant(resetsAt);
	const resetClause = reset ? ` Your hours ${reset.replace(/^Resets/, 'reset')}.` : '';
	return (
		`New playback pauses until your hours reset or you upgrade — ` +
		`a track already playing finishes.${resetClause}`
	);
}

/** `x-plan-limit` dimension of the monthly missing-track request quota. */
export const TRACK_REQUESTS_DIMENSION = 'track_requests_month';

/** First instant of the next UTC calendar month after `now`. */
export function nextUtcMonthStart(now: Date = new Date()): Date {
	return new Date(Date.UTC(now.getUTCFullYear(), now.getUTCMonth() + 1, 1));
}

/** UTC calendar date, e.g. "1 December 2026" (quota windows are UTC months). */
export function formatUtcDate(at: Date): string {
	return new Intl.DateTimeFormat('en-GB', { day: 'numeric', month: 'long', year: 'numeric', timeZone: 'UTC' }).format(at);
}

/** Shared copy for a spent monthly track-request quota. */
export function trackRequestsSpentMessage(resetsAt: Date): string {
	return `You've used this month's requests. They reset on ${formatUtcDate(resetsAt)}.`;
}

/**
 * Other-device detail (spec §3.4, two-level truth — never promise an
 * instant stop): the web player on the other device pauses itself within
 * about 15 s via its heartbeat; the hard guarantee is that its next track
 * cannot start; audio already delivered to it cannot be recalled.
 */
const OTHER_DEVICE_DETAIL =
	`Give it a moment: the other device pauses itself within about 15 seconds. ` +
	`If it can't check in, its next track can't start — audio already delivered ` +
	`to it can't be recalled.`;

/**
 * "Current usage: X of Y on the Free plan." when the body carried figures
 * (key names mirror `extractPlanMeta` in the e2e contract); otherwise a
 * generic line that still names the usage rather than a bare error.
 */
function usageDetail(body: unknown, terminal: boolean): string {
	const record = asRecord(body);
	if (record) {
		const used = pickNumber(record, ['used_bytes', 'usage_bytes', 'used']);
		const limit = pickNumber(record, ['limit_bytes', 'plan_limit_bytes', 'limit']);
		const tier = pickString(record, ['plan', 'plan_tier', 'tier']);
		if (used !== null && limit !== null) {
			const plan = tier ? ` on the ${tier} plan` : ' on your current plan';
			return (
				`Current usage: ${used.toLocaleString()} of ${limit.toLocaleString()}${plan}. ` +
				(terminal
					? 'Upgrade to keep going now, or wait for the next period.'
					: 'Wait for the countdown, or upgrade to keep going now.')
			);
		}
	}
	return terminal
		? "Your current usage has reached your plan's limit. Upgrade to keep going now, or wait for the next period."
		: "Your current usage is at your plan's limit for now. Wait for the countdown, or upgrade to keep going now.";
}

/**
 * Upper bound (one hour) for any `Retry-After` wait. The server should never
 * send a longer wait, but a stale cache, a misbehaving proxy, or a far-future
 * HTTP-date could; without a cap the paywall countdown would render a
 * non-finite wait (`Infinity minutes NaN seconds`) and its per-second timer
 * would never reach try-again-now. Every parsed wait above this clamps to it.
 */
export const MAX_RETRY_AFTER_SECONDS = 3600;

// HTTP-date uses IMF-fixdate or one of the two obsolete HTTP date forms.
// Each pattern captures the day so we can detect a calendar rollover.
const IMF_FIXDATE =
	/^(?:Mon|Tue|Wed|Thu|Fri|Sat|Sun), (\d{2}) [A-Z][a-z]{2} \d{4} (?:[01]\d|2[0-3]):[0-5]\d:[0-5]\d GMT$/;
const RFC850_DATE =
	/^(?:Monday|Tuesday|Wednesday|Thursday|Friday|Saturday|Sunday), (\d{2})-[A-Z][a-z]{2}-\d{2} (?:[01]\d|2[0-3]):[0-5]\d:[0-5]\d GMT$/;
const ASCTIME_DATE =
	/^(?:Mon|Tue|Wed|Thu|Fri|Sat|Sun) [A-Z][a-z]{2} ([ \d]\d) (?:[01]\d|2[0-3]):[0-5]\d:[0-5]\d \d{4}$/;

/**
 * Parse `Retry-After` (delta-seconds or HTTP-date) into whole seconds from
 * `nowMs`. Returns null when the header is absent or unparseable; a date in
 * the past clamps to 0 (retry immediately). Waits above
 * {@link MAX_RETRY_AFTER_SECONDS} clamp to it so the countdown text stays
 * finite and the per-second timer always terminates.
 */
export function parseRetryAfter(headers: Headers, nowMs: number = Date.now()): number | null {
	const raw = headers.get('Retry-After');
	if (raw === null) return null;
	const trimmed = raw.trim();
	if (/^\d+$/.test(trimmed)) return Math.min(Number.parseInt(trimmed, 10), MAX_RETRY_AFTER_SECONDS);
	const asctime = ASCTIME_DATE.exec(trimmed);
	const date = asctime ?? IMF_FIXDATE.exec(trimmed) ?? RFC850_DATE.exec(trimmed);
	if (!date || !Number.isFinite(nowMs)) return null;
	const at = new Date(asctime ? `${trimmed} GMT` : trimmed);
	if (at.getUTCDate() !== Number(date[1])) return null;
	return Math.min(MAX_RETRY_AFTER_SECONDS, Math.max(0, Math.ceil((at.getTime() - nowMs) / 1000)));
}

/** `45` -> "Try again in 45 seconds."; `125` -> minutes + seconds; `0` -> now. */
export function formatCountdown(totalSeconds: number): string {
	const seconds = Math.max(0, Math.floor(totalSeconds));
	if (seconds === 0) return 'You can try again now.';
	if (seconds < 60) return `Try again in ${seconds} second${seconds === 1 ? '' : 's'}.`;
	const minutes = Math.floor(seconds / 60);
	const rest = seconds % 60;
	const minutePart = `${minutes} minute${minutes === 1 ? '' : 's'}`;
	return rest === 0
		? `Try again in ${minutePart}.`
		: `Try again in ${minutePart} ${rest} second${rest === 1 ? '' : 's'}.`;
}

/**
 * Build the paywall model for a 402/429 limit response, or null for any
 * other status (those keep their existing error handling). A limit status
 * always yields a model — never null, never a dead-end toast.
 *
 * The registered billing codes pick the surface (spec §4/§3.3/§3.4):
 * `subscription_required` distinguishes never-subscribed (→ pricing) from
 * lapsed (→ billing page / portal); `plan_limit_exceeded` is the at-cap
 * surface only for the `stream_hours_month` dimension (the same code
 * covers the daily ingest cap); a 429 naming `concurrent_streams` is the
 * other-device surface, with no upgrade CTA (`ctaHref: null`) because no
 * plan raises that allowance. Every other limit response — other
 * dimensions, a missing dimension, uncoded bodies — keeps the generic
 * copy, so a non-playback refusal never claims listening hours are
 * exhausted.
 */
export function toPaywallModel(res: LimitResponseLike): PaywallModel | null {
	if (res.status !== 402 && res.status !== 429) return null;
	const terminal = res.status === 402;
	const retryAfterSeconds = terminal ? null : parseRetryAfter(res.headers);
	const code = bodyCode(res.body);
	const base: Omit<PaywallModel, 'ctaHref' | 'headline' | 'detail'> = {
		kind: terminal ? 'terminal' : 'retryable',
		status: res.status,
		code,
		retryAfterSeconds,
		countdownText: retryAfterSeconds === null ? null : formatCountdown(retryAfterSeconds)
	};

	if (terminal && code === 'subscription_required') {
		if (bodyField(res.body, 'reason') === 'lapsed') {
			return {
				...base,
				ctaHref: BILLING_HREF,
				ctaLabel: 'Manage billing',
				headline: 'Your subscription has lapsed',
				detail:
					'Playback is paused until your subscription is active again. ' +
					'Browsing and your library are unaffected.'
			};
		}
		// `never_subscribed` — and any future/unknown reason — lands on the
		// subscribe surface: pricing is the only way forward either way.
		return {
			...base,
			ctaHref: PRICING_HREF,
			ctaLabel: 'See plans',
			headline: 'Subscribe to start listening',
			detail:
				'Browsing and your library are free to use — playback needs a plan.'
		};
	}

	const dimension = limitDimension(res.headers);

	if (terminal && code === 'plan_limit_exceeded' && dimension === 'stream_hours_month') {
		return {
			...base,
			ctaHref: PRICING_HREF,
			headline: "You've used all your listening hours",
			detail: atCapDetail(res.headers)
		};
	}

	if (terminal && code === 'plan_limit_exceeded' && dimension === TRACK_REQUESTS_DIMENSION) {
		return {
			...base,
			ctaHref: PRICING_HREF,
			ctaLabel: 'See plans',
			dimension: TRACK_REQUESTS_DIMENSION,
			headline: "You've used this month's track requests",
			detail: trackRequestsSpentMessage(nextUtcMonthStart())
		};
	}

	if (!terminal && dimension === 'concurrent_streams') {
		return {
			...base,
			// No plan raises the concurrent allowance (every plan seeds
			// one stream), so no upgrade CTA: it would promise a fix
			// pricing cannot deliver.
			ctaHref: null,
			headline: 'Playing on another device',
			detail: OTHER_DEVICE_DETAIL
		};
	}

	return {
		...base,
		ctaHref: PRICING_HREF,
		headline: terminal ? "You've reached your plan limit" : 'Please slow down a little',
		detail: usageDetail(res.body, terminal)
	};
}

/**
 * Fire {@link PAYWALL_SHOWN_EVENT} exactly once for a displayed paywall.
 * Props are coarse limit facts only (`kind`, `status`, `code`,
 * `retryAfterSeconds`) — never PII.
 */
export function trackPaywallShown(track: TrackFn, model: PaywallModel): void {
	track(PAYWALL_SHOWN_EVENT, {
		kind: model.kind,
		status: model.status,
		code: model.code,
		retryAfterSeconds: model.retryAfterSeconds
	});
}

type PaywallListener = (model: PaywallModel) => void;

const listeners = new Set<PaywallListener>();
const withdrawals = new Set<(dimension?: string) => void>();
let pendingModel: PaywallModel | null = null;

/** Subscribe to paywall displays (root layout), and with `withdraw` to {@link withdrawPaywall}. Returns the unsubscribe. */
export function onPaywall(listener: PaywallListener, withdraw?: (dimension?: string) => void): () => void {
	listeners.add(listener);
	if (withdraw) withdrawals.add(withdraw);
	if (pendingModel !== null) {
		const pending = pendingModel;
		pendingModel = null;
		notifyListener(listener, pending);
	}
	return () => {
		listeners.delete(listener);
		if (withdraw) withdrawals.delete(withdraw);
	};
}

/** Close a shown or pending paywall the caller owns: any, or only one for `dimension`. */
export function withdrawPaywall(dimension?: string): void {
	if (!dimension || pendingModel?.dimension === dimension) pendingModel = null;
	for (const withdraw of withdrawals) withdraw(dimension);
}

function notifyListener(listener: PaywallListener, model: PaywallModel): void {
	try {
		listener(model);
	} catch {
		/* display is best-effort; the API error still propagates */
	}
}

/** Notify display listeners, retaining the latest model until one subscribes. */
export function showPaywall(model: PaywallModel): void {
	if (listeners.size === 0) {
		if (typeof window !== 'undefined') pendingModel = model;
		return;
	}
	for (const listener of listeners) notifyListener(listener, model);
}

/**
 * Client entry point: build the model for a response and, when it is a
 * limit response, notify the display listener. Returns the model (or null)
 * so callers can also attach it to their typed error.
 */
export function paywallFromResponse(res: LimitResponseLike, retry?: () => void): PaywallModel | null {
	const model = toPaywallModel(res);
	if (model !== null) {
		if (model.kind === 'retryable' && retry) model.retry = retry;
		showPaywall(model);
	}
	return model;
}
