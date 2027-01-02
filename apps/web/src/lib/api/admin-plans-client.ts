import { ApiClient, ApiError } from './client.js';

// Owner-only plan calls live apart from ApiClient so they stay out of every member page's initial JS.
// client.ts still marks these routes as session-bound.

export type AdminPlanInput = {
	priceCents: number; streamHoursMonth: number; maxConcurrentStreams: number; hidden: boolean; enabled: boolean;
};
export type AdminPlan = AdminPlanInput & { id: string; members: number };
export type AdminPlanAssignment = {
	userId: string; email: string; planId: string; priceCents: number; assignedAt: number; endsAt: number | null; active: boolean;
	streamSecondsMonth: number; requestsMonth: number;
};
export const ADMIN_PLAN_ID = /^[a-z][a-z0-9-]{1,31}$/;

const ADMIN_PLANS = '/v1/admin/plans';
const ADMIN_MEMBER_PLAN = '/v1/admin/members/plan';
const ADMIN_MEMBER_PLAN_END = '/v1/admin/members/plan/end';
const isPlanId = (value: unknown): value is string => typeof value === 'string' && ADMIN_PLAN_ID.test(value);
const isText = (value: unknown): value is string => typeof value === 'string' && value.length > 0;
const isCount = (value: unknown): value is number => typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
const isEpoch = (value: unknown): value is number => isCount(value) && value <= 8_640_000_000_000;
const invalid = () => new ApiError(200, 'request_failed', 'The server sent an unexpected plans response.', null, false);

function toPlan(value: unknown): AdminPlan | null {
	const row = value as Record<string, unknown> | null;
	if (!row || !isPlanId(row.id) || !isCount(row.priceCents) || !isCount(row.streamHoursMonth) || !isCount(row.maxConcurrentStreams) ||
		typeof row.hidden !== 'boolean' || typeof row.enabled !== 'boolean' || !isCount(row.members)) return null;
	return { id: row.id, priceCents: row.priceCents, streamHoursMonth: row.streamHoursMonth, maxConcurrentStreams: row.maxConcurrentStreams,
		hidden: row.hidden, enabled: row.enabled, members: row.members };
}

// Mutation replies may omit this month's usage; the page reloads the list after every write.
function toAssignment(value: unknown, usage: boolean): AdminPlanAssignment | null {
	const row = value as Record<string, unknown> | null;
	if (!row || !isText(row.userId) || !isText(row.email) || !isPlanId(row.planId) || !isCount(row.priceCents) ||
		!isEpoch(row.assignedAt) || (row.endsAt !== null && !isEpoch(row.endsAt)) || typeof row.active !== 'boolean') return null;
	const seconds = row.streamSecondsMonth ?? (usage ? undefined : 0);
	const requests = row.requestsMonth ?? (usage ? undefined : 0);
	if (!isCount(seconds) || !isCount(requests)) return null;
	return { userId: row.userId, email: row.email, planId: row.planId, priceCents: row.priceCents, assignedAt: row.assignedAt,
		endsAt: row.endsAt as number | null, active: row.active, streamSecondsMonth: seconds, requestsMonth: requests };
}

const json = (method: string, signal: AbortSignal, body?: unknown): RequestInit => ({
	method, cache: 'no-store', redirect: 'error', signal,
	...(body !== undefined && { headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) })
});

export class AdminPlansClient extends ApiClient {
	async readAdminPlans(signal: AbortSignal): Promise<{ plans: AdminPlan[]; assignments: AdminPlanAssignment[] }> {
		const data = await this.request<{ plans?: unknown; assignments?: unknown } | null>(ADMIN_PLANS, json('GET', signal));
		const plans = Array.isArray(data?.plans) && data.plans.length <= 200 ? data.plans.map(toPlan) : null;
		const assignments = Array.isArray(data?.assignments) && data.assignments.length <= 5000
			? data.assignments.map((row) => toAssignment(row, true)) : null;
		if (!plans || !assignments || !plans.every((row): row is AdminPlan => row !== null) ||
			!assignments.every((row): row is AdminPlanAssignment => row !== null) ||
			new Set(plans.map(({ id }) => id)).size !== plans.length || plans.some(({ id }) => id === 'free'))
			throw invalid();
		return { plans, assignments };
	}

	async writeAdminPlan(id: string, input: AdminPlanInput, signal: AbortSignal): Promise<AdminPlan> {
		if (!isPlanId(id) || id === 'free' || !toPlan({ ...input, id, members: 0 })) throw new TypeError('Invalid plan');
		const { priceCents, streamHoursMonth, maxConcurrentStreams, hidden, enabled } = input;
		const plan = toPlan(await this.request<unknown>(`${ADMIN_PLANS}/${id}`,
			json('PUT', signal, { priceCents, streamHoursMonth, maxConcurrentStreams, hidden, enabled })));
		if (!plan || plan.id !== id) throw invalid();
		return plan;
	}

	async assignAdminMemberPlan(input: { email: string; planId: string; endsAt: number | null }, signal: AbortSignal): Promise<AdminPlanAssignment> {
		const { email, planId, endsAt } = input;
		if (!isText(email) || !isPlanId(planId) || planId === 'free' || (endsAt !== null && !isEpoch(endsAt)))
			throw new TypeError('Invalid plan assignment');
		const row = toAssignment(await this.request<unknown>(ADMIN_MEMBER_PLAN, json('PUT', signal, { email, planId, endsAt })), false);
		if (!row || row.planId !== planId) throw invalid();
		return row;
	}

	async endAdminMemberPlan(userId: string, signal: AbortSignal): Promise<AdminPlanAssignment> {
		if (!isText(userId)) throw new TypeError('Invalid member');
		const row = toAssignment(await this.request<unknown>(ADMIN_MEMBER_PLAN_END, json('POST', signal, { userId })), false);
		if (!row || row.userId !== userId) throw invalid();
		return row;
	}
}
