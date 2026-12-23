export interface Plan {
	id: string;
	name: string;
	priceCents: number;
	streamHoursMonth: number;
	maxConcurrentStreams: number;
	selectable: boolean;
	blurb: string;
}

export type PlanDTO = Omit<Plan, 'name' | 'blurb'>;

function isNonNegativeSafeInteger(value: unknown): value is number {
	return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}

export function isValidPlanRow(value: unknown): value is PlanDTO {
	if (typeof value !== 'object' || value === null || Array.isArray(value)) return false;
	const row = value as Record<string, unknown>;
	return (
		typeof row.id === 'string' && /^[a-z0-9-]+$/.test(row.id) &&
		isNonNegativeSafeInteger(row.priceCents) &&
		isNonNegativeSafeInteger(row.streamHoursMonth) &&
		Number.isSafeInteger(streamCapSeconds({ streamHoursMonth: row.streamHoursMonth })) &&
		isNonNegativeSafeInteger(row.maxConcurrentStreams) &&
		typeof row.selectable === 'boolean'
	);
}

function maxBlurb(streamHoursMonth: number): string {
	return streamHoursMonth >= 744
		? `Unlimited listening — ${streamHoursMonth} hours a month, every hour there is.`
		: `${streamHoursMonth} hours a month of listening.`;
}

export const PLANS: Plan[] = [
	{
		id: 'free',
		name: 'No plan',
		priceCents: 0,
		streamHoursMonth: 0,
		maxConcurrentStreams: 1,
		selectable: false,
		blurb: 'Reserved row — browsing only, no playback.'
	},
	{
		id: 'plus',
		name: 'Plus',
		priceCents: 800,
		streamHoursMonth: 100,
		maxConcurrentStreams: 1,
		selectable: true,
		blurb: 'Everyday listening — about 3 hours a day.'
	},
	{
		id: 'pro',
		name: 'Pro',
		priceCents: 1500,
		streamHoursMonth: 300,
		maxConcurrentStreams: 1,
		selectable: true,
		blurb: 'Long days of listening — about 10 hours a day.'
	},
	{
		id: 'max',
		name: 'Max',
		priceCents: 2500,
		streamHoursMonth: 750,
		maxConcurrentStreams: 1,
		selectable: true,
		blurb: maxBlurb(750)
	}
];

export function getPlan(id: string): Plan | undefined {
	return PLANS.find((p) => p.id === id);
}

// Owner-created plans ("tester", "friends") have no client copy: the id is the name.
export function customPlan(id: string, numbers?: Pick<Plan, 'priceCents' | 'streamHoursMonth' | 'maxConcurrentStreams'> & { selectable?: boolean }): Plan {
	const { priceCents, streamHoursMonth, maxConcurrentStreams, selectable } =
		numbers ?? { priceCents: 0, streamHoursMonth: 0, maxConcurrentStreams: 1 };
	return {
		id,
		name: id,
		priceCents,
		streamHoursMonth,
		maxConcurrentStreams,
		selectable: selectable ?? false,
		blurb: numbers ? maxBlurb(streamHoursMonth) : ''
	};
}

export const isBuiltInPlan = (id: string): boolean => getPlan(id) !== undefined;

export function planOrCustom(id: string): Plan {
	return getPlan(id) ?? customPlan(id);
}

export function listPlans(): Plan[] {
	return [...PLANS];
}

export function listSelectablePlans(): Plan[] {
	return PLANS.filter((p) => p.selectable);
}

export function planFromDTO(dto: PlanDTO): Plan | undefined {
	if (!isValidPlanRow(dto)) return undefined;
	const base = getPlan(dto.id);
	if (!base) return customPlan(dto.id, dto);
	return {
		...base,
		priceCents: dto.priceCents,
		streamHoursMonth: dto.streamHoursMonth,
		maxConcurrentStreams: dto.maxConcurrentStreams,
		selectable: base.selectable && dto.selectable,
		blurb: dto.id === 'max' ? maxBlurb(dto.streamHoursMonth) : base.blurb
	};
}

export function formatPrice(plan: Plan): string {
	if (plan.priceCents === 0) return '$0';
	return `$${plan.priceCents / 100}`;
}

export function formatPricePerMonth(plan: Plan): string {
	if (plan.priceCents === 0) return '$0';
	return `$${plan.priceCents / 100}/mo`;
}

export function planButtonName(plan: Plan, pendingPlanId: string | null): string {
	return pendingPlanId === plan.id ? `Starting ${plan.name}…` : `Choose ${plan.name}`;
}

export function streamCapSeconds(plan: Pick<Plan, 'streamHoursMonth'>): number {
	return plan.streamHoursMonth * 3600;
}

const BILLING_DATE_RE =
	/^(\d{4})-(0[1-9]|1[0-2])-(0[1-9]|[12]\d|3[01])(?:T(?:[01]\d|2[0-3]):[0-5]\d(?::[0-5]\d(?:\.\d{1,9})?)?(?:Z|[+-](?:[01]\d|2[0-3]):?[0-5]\d))?$/;

export function parseBillingDate(value: unknown): number | null {
	if (typeof value !== 'string') return null;
	const match = BILLING_DATE_RE.exec(value);
	if (!match) return null;
	const [, year, month, day] = match;
	// Date.UTC treats years 00–99 as 1900–1999.
	const calendar = new Date(0);
	calendar.setUTCFullYear(Number(year), Number(month) - 1, Number(day));
	if (calendar.getUTCDate() !== Number(day)) return null;
	const instant = Date.parse(value);
	return Number.isFinite(instant) ? instant : null;
}

export interface SubscriptionRef {
	planId: string | null;
	status: string | null;
	state?: 'no_subscription' | 'active' | 'lapsed';
	graceUntil?: string | null;
}

export interface EffectivePlan {
	plan: Plan;
	planUnknown: boolean;
}

function inGraceWindow(subscription: SubscriptionRef, now: Date): boolean {
	if (subscription.status !== 'past_due') return false;
	const graceEnd = parseBillingDate(subscription.graceUntil);
	return graceEnd !== null && graceEnd > now.getTime();
}

export function resolveEffectivePlan(
	subscription: SubscriptionRef | null,
	now: Date = new Date()
): EffectivePlan {
	const plan = subscription?.planId ? planOrCustom(subscription.planId) : undefined;
	if (
		subscription &&
		plan &&
		plan.id !== 'free' &&
		(subscription.state === 'active' ||
			(subscription.state === undefined &&
				(subscription.status === 'active' || subscription.status === 'assigned' ||
					inGraceWindow(subscription, now))))
	) {
		return { plan, planUnknown: false };
	}
	return { plan: getPlan('free')!, planUnknown: true };
}

export function nextPlan(id: string): Plan | undefined {
	const order = ['free', 'plus', 'pro', 'max'];
	const idx = order.indexOf(id);
	if (idx < 0 || idx >= order.length - 1) return undefined;
	return getPlan(order[idx + 1]);
}
