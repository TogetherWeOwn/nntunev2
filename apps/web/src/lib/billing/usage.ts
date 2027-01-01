import { nextPlan, parseBillingDate, streamCapSeconds, type Plan } from './plans';

export interface UsageSnapshot {
	streamSecondsMonth: number;
}

export type LimitState = 'ok' | 'soft' | 'hard';

export interface LimitStatus {
	state: LimitState;
	streamFraction: number;
	streamHardCapped: boolean;
	upgradeTo: string | null;
	headline: string;
	detail: string;
}

const SOFT_AT = 0.8;
const USAGE_PERIOD_RE = /^\d{4}-(0[1-9]|1[0-2])$/;

export function isUsagePeriod(value: unknown): value is string {
	return typeof value === 'string' && USAGE_PERIOD_RE.test(value);
}

export function isNonNegativeFiniteNumber(value: unknown): value is number {
	return typeof value === 'number' && Number.isFinite(value) && value >= 0;
}

function hasValidUsageInputs(cap: number, usedSeconds: number): boolean {
	return Number.isSafeInteger(cap) && cap >= 0 && isNonNegativeFiniteNumber(usedSeconds);
}

function pct(fraction: number): string {
	return `${Math.min(999, Math.round(fraction * 100))}%`;
}

export function evaluateUsage(plan: Plan, usage: UsageSnapshot, canUpgrade = true): LimitStatus {
	const cap = streamCapSeconds(plan);
	if (!hasValidUsageInputs(cap, usage.streamSecondsMonth)) {
		return {
			state: 'hard',
			streamFraction: 0,
			streamHardCapped: true,
			upgradeTo: null,
			headline: 'Listening usage is unavailable.',
			detail: ''
		};
	}
	const streamFraction = cap > 0 ? usage.streamSecondsMonth / cap : 0;
	const streamHardCapped = usage.streamSecondsMonth >= cap;

	const upgrade = canUpgrade ? nextPlan(plan.id) : undefined;
	const upgradeTo = upgrade ? upgrade.id : null;

	if (streamHardCapped) {
		return {
			state: 'hard',
			streamFraction,
			streamHardCapped,
			upgradeTo,
			headline: `You've used ${pct(streamFraction)} of your ${plan.name} listening hours.`,
			detail:
				`New playback pauses until your hours reset — a track already playing finishes. ` +
				`No surprise bills, ever.` +
				(upgrade ? ` Upgrade to ${upgrade.name} for ${upgrade.streamHoursMonth} hrs/mo.` : '')
		};
	}

	if (streamFraction >= SOFT_AT) {
		return {
			state: 'soft',
			streamFraction,
			streamHardCapped,
			upgradeTo,
			headline: `You're at ${pct(streamFraction)} of your ${plan.name} listening hours.`,
			detail: upgrade
				? `Heads up before you reach the cap: ${upgrade.name} raises your hours.`
				: `Heads up before you reach the cap.`
		};
	}

	return {
		state: 'ok',
		streamFraction,
		streamHardCapped: false,
		upgradeTo,
		headline: `${pct(streamFraction)} of ${plan.name} listening hours used.`,
		detail: ''
	};
}

export function remainingStreamMinutes(plan: Plan, usedSeconds: number): number {
	const cap = streamCapSeconds(plan);
	if (!hasValidUsageInputs(cap, usedSeconds)) return 0;
	return Math.max(0, Math.floor((cap - usedSeconds) / 60));
}

const MONTH_NAMES_SHORT = [
	'Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun',
	'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'
];

export function formatResetInstant(resetsAt: string | null | undefined): string {
	const instant = parseBillingDate(resetsAt);
	if (instant === null) return '';
	const at = new Date(instant);
	const day = at.getUTCDate();
	const month = MONTH_NAMES_SHORT[at.getUTCMonth()];
	const hh = String(at.getUTCHours()).padStart(2, '0');
	const mm = String(at.getUTCMinutes()).padStart(2, '0');
	return `Resets ${day} ${month}, ${hh}:${mm} UTC`;
}
