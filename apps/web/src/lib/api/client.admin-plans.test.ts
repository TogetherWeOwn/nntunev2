import { describe, expect, it, vi } from 'vitest';
import { ApiError } from './client.js';
import { AdminPlansClient } from './admin-plans-client.js';

const BINDING = `${'b'.repeat(42)}A`;
const owner = { generation: 'test', signal: new AbortController().signal, isCurrent: () => true, run: async <T,>(work: () => T) => work() };
const signal = () => new AbortController().signal;

function client(status: number, body: unknown) {
	const calls: { url: string; init: RequestInit }[] = [];
	const fetchFn = vi.fn(async (url: RequestInfo | URL, init?: RequestInit) => {
		calls.push({ url: String(url), init: init ?? {} });
		return new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });
	});
	return { api: new AdminPlansClient({ baseUrl: 'https://api.example.com', fetchFn, session: { owner, binding: BINDING } }), calls };
}

const plan = (over: Record<string, unknown> = {}) => ({
	id: 'tester', priceCents: 0, streamHoursMonth: 100, maxConcurrentStreams: 1, hidden: true, enabled: true, members: 2, ...over
});
const assignment = (over: Record<string, unknown> = {}) => ({
	userId: 'u1', email: 'a@example.com', planId: 'tester', priceCents: 0, assignedAt: 1_790_000_000, endsAt: null,
	active: true, streamSecondsMonth: 3600, requestsMonth: 1, ...over
});
const bindingOf = (call: { init: RequestInit }) => new Headers(call.init.headers).get('x-nntune-session-binding');

describe('admin plans reader', () => {
	it('returns plans and assignments from a session-bound GET', async () => {
		const { api, calls } = client(200, { plans: [plan()], assignments: [assignment(), assignment({ userId: 'u2', endsAt: 1_800_000_000, active: false })] });
		const read = await api.readAdminPlans(signal());
		expect(read.plans).toEqual([plan()]);
		expect(read.assignments.map((row) => [row.userId, row.endsAt, row.active])).toEqual([['u1', null, true], ['u2', 1_800_000_000, false]]);
		expect(calls[0].url).toBe('https://api.example.com/v1/admin/plans');
		expect(bindingOf(calls[0])).toBe(BINDING);
	});

	it.each([
		['a non-boolean hidden flag', { plans: [plan({ hidden: 'yes' })], assignments: [] }],
		['a fractional price', { plans: [plan({ priceCents: 8.5 })], assignments: [] }],
		['a plan id that breaks the format', { plans: [plan({ id: 'Tester' })], assignments: [] }],
		['the reserved free plan', { plans: [plan({ id: 'free' })], assignments: [] }],
		['duplicate plan ids', { plans: [plan(), plan()], assignments: [] }],
		['an assignment without usage counters', { plans: [], assignments: [assignment({ requestsMonth: undefined })] }],
		['an end date that is not a time or null', { plans: [], assignments: [assignment({ endsAt: 'never' })] }],
		['missing assignments', { plans: [] }]
	])('rejects %s', async (_label, body) => {
		const error = await client(200, body).api.readAdminPlans(signal()).catch((cause: unknown) => cause);
		expect(error).toBeInstanceOf(ApiError);
		expect(error).toMatchObject({ code: 'request_failed' });
	});
});

describe('admin plan writes', () => {
	it('sends the plan as a session-bound PUT and returns the saved plan', async () => {
		const input = { priceCents: 0, streamHoursMonth: 100, maxConcurrentStreams: 1, hidden: true, enabled: true };
		const { api, calls } = client(200, plan());
		await expect(api.writeAdminPlan('tester', input, signal())).resolves.toEqual(plan());
		expect(calls[0].url).toBe('https://api.example.com/v1/admin/plans/tester');
		expect([calls[0].init.method, bindingOf(calls[0]), JSON.parse(String(calls[0].init.body))]).toEqual(['PUT', BINDING, input]);
	});

	it('refuses the reserved free plan and a reply for a different plan', async () => {
		const input = { priceCents: 0, streamHoursMonth: 1, maxConcurrentStreams: 1, hidden: false, enabled: true };
		const { api, calls } = client(200, plan({ id: 'other' }));
		await expect(api.writeAdminPlan('free', input, signal())).rejects.toThrow(TypeError);
		await expect(api.writeAdminPlan('tester', input, signal())).rejects.toBeInstanceOf(ApiError);
		expect(calls).toHaveLength(1);
	});

	it('assigns a plan with a session-bound PUT, null end date meaning no end', async () => {
		const { api, calls } = client(200, assignment());
		await expect(api.assignAdminMemberPlan({ email: 'a@example.com', planId: 'tester', endsAt: null }, signal()))
			.resolves.toMatchObject({ userId: 'u1', endsAt: null, active: true });
		expect(calls[0].url).toBe('https://api.example.com/v1/admin/members/plan');
		expect([calls[0].init.method, bindingOf(calls[0]), JSON.parse(String(calls[0].init.body))])
			.toEqual(['PUT', BINDING, { email: 'a@example.com', planId: 'tester', endsAt: null }]);
	});

	it('ends a term with a session-bound POST and checks the reply is for that member', async () => {
		const { api, calls } = client(200, assignment({ active: false, streamSecondsMonth: undefined, requestsMonth: undefined }));
		await expect(api.endAdminMemberPlan('u1', signal())).resolves.toMatchObject({ userId: 'u1', active: false });
		expect(calls[0].url).toBe('https://api.example.com/v1/admin/members/plan/end');
		expect([calls[0].init.method, bindingOf(calls[0])]).toEqual(['POST', BINDING]);
		await expect(client(200, assignment({ userId: 'u9' })).api.endAdminMemberPlan('u1', signal())).rejects.toBeInstanceOf(ApiError);
	});
});
