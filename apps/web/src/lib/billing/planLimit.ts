import { KNOWN_ERROR_CODES } from '../api/errors.js';
import { formatResetInstant, isNonNegativeFiniteNumber } from './usage';
import { showPaywall } from './paywall-bus.js';

export const PAYWALL_SHOWN_EVENT = 'usage_limit_paywall_shown';

export const PRICING_HREF = '/pricing';

export const BILLING_HREF = '/account/billing';

export interface PaywallModel {
	kind: 'terminal' | 'retryable';
	status: number;
	code: string | null;
	ctaHref: '/pricing' | '/account/billing' | null;
	ctaLabel?: string;
	headline: string;
	detail: string;
	retryAfterSeconds: number | null;
	countdownText: string | null;
	retry?: () => void;
	dimension?: string;
	nonModal?: boolean;
}

export interface LimitResponseLike {
	status: number;
	headers: Headers;
	body?: unknown;
	piecePlaying?: boolean;
}

export type TrackFn = (name: string, props: Record<string, unknown>) => void;

function asRecord(value: unknown): Record<string, unknown> | null {
	return typeof value === 'object' && value !== null && !Array.isArray(value)
		? (value as Record<string, unknown>)
		: null;
}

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

function isKnownErrorCode(code: string): boolean {
	return KNOWN_ERROR_CODES.has(code) || code === 'indexer_auth_expired';
}

function bodyCode(body: unknown): string | null {
	const record = asRecord(body);
	if (!record) return null;
	const direct = pickString(record, ['code']);
	if (direct && isKnownErrorCode(direct)) return direct;
	if (typeof record.error === 'string' && isKnownErrorCode(record.error)) {
		return record.error;
	}
	const nested = pickString(asRecord(record.error) ?? {}, ['code']);
	return nested && isKnownErrorCode(nested) ? nested : null;
}

function bodyField(body: unknown, key: string): string | null {
	const record = asRecord(body);
	return record ? pickString(record, [key]) : null;
}

function limitDimension(headers: Headers): string | null {
	const raw = headers.get('x-plan-limit');
	if (raw === null) return null;
	return /^([a-z_]+)(?:=\d+)?$/.exec(raw.trim())?.[1] ?? null;
}

function atCapDetail(headers: Headers, now: Date = new Date()): string {
	const hint = headers.get('x-plan-reset')?.trim();
	const resetsAt =
		hint === 'next-utc-month'
			? new Date(Date.UTC(now.getUTCFullYear(), now.getUTCMonth() + 1, 1)).toISOString()
			: hint;
	const reset = formatResetInstant(resetsAt);
	const resetClause = reset ? ` Your hours ${reset.replace(/^Resets/, 'reset')}.` : '';
	return (
		`New playback pauses until your hours reset — ` +
		`a track already playing finishes.${resetClause}`
	);
}

export const TRACK_REQUESTS_DIMENSION = 'track_requests_month';
export const PIECE_LIMIT_DIMENSION = 'play_piece';

export function nextUtcMonthStart(now: Date = new Date()): Date {
	return new Date(Date.UTC(now.getUTCFullYear(), now.getUTCMonth() + 1, 1));
}

export function formatUtcDate(at: Date): string {
	return new Intl.DateTimeFormat('en-GB', { day: 'numeric', month: 'long', year: 'numeric', timeZone: 'UTC' }).format(at);
}

export function trackRequestsSpentMessage(resetsAt: Date): string {
	return `You've used this month's requests. They reset on ${formatUtcDate(resetsAt)}.`;
}

const OTHER_DEVICE_DETAIL =
	`Give it a moment: the other device pauses itself within about 15 seconds. ` +
	`If it can't check in, its next track can't start — audio already delivered ` +
	`to it can't be recalled.`;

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

export const MAX_RETRY_AFTER_SECONDS = 3600;

const IMF_FIXDATE =
	/^(?:Mon|Tue|Wed|Thu|Fri|Sat|Sun), (\d{2}) [A-Z][a-z]{2} \d{4} (?:[01]\d|2[0-3]):[0-5]\d:[0-5]\d GMT$/;
const RFC850_DATE =
	/^(?:Monday|Tuesday|Wednesday|Thursday|Friday|Saturday|Sunday), (\d{2})-[A-Z][a-z]{2}-\d{2} (?:[01]\d|2[0-3]):[0-5]\d:[0-5]\d GMT$/;
const ASCTIME_DATE =
	/^(?:Mon|Tue|Wed|Thu|Fri|Sat|Sun) [A-Z][a-z]{2} ([ \d]\d) (?:[01]\d|2[0-3]):[0-5]\d:[0-5]\d \d{4}$/;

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
			// The billing page offers an upgrade only to a member who can change plans.
			ctaHref: BILLING_HREF,
			ctaLabel: 'Check your usage',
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

export function trackPaywallShown(track: TrackFn, model: PaywallModel): void {
	track(PAYWALL_SHOWN_EVENT, {
		kind: model.kind,
		status: model.status,
		code: model.code,
		retryAfterSeconds: model.retryAfterSeconds
	});
}


export { onPaywall, showPaywall, withdrawPaywall } from './paywall-bus.js';
export function paywallFromResponse(res: LimitResponseLike, retry?: () => void): PaywallModel | null {
	const model = toPaywallModel(res);
	if (model !== null) {
		if (res.piecePlaying) model.nonModal = true;
		if (res.piecePlaying !== undefined) model.dimension = PIECE_LIMIT_DIMENSION;
		if (model.kind === 'retryable' && retry) model.retry = retry;
		showPaywall(model);
	}
	return model;
}
