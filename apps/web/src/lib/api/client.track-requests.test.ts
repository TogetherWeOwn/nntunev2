import { afterEach, describe, expect, it, vi } from 'vitest';

import { ApiClient, ApiError, isTrackRequestQuery } from './client.js';
import { onPaywall, type PaywallModel } from '../billing/planLimit.js';

const RELEASE = '0f2b8e5c-1c2d-4e3f-9a8b-7c6d5e4f3a21';
const RECORDING = 'a1b2c3d4-e5f6-4789-8abc-def012345678';
const ID = 'AbCdEfGhIjKlMnOpQrStUv';

type Call = { url: string; init: RequestInit };
const BINDING = `${'b'.repeat(42)}A`;
const owner = { generation: 'test', signal: new AbortController().signal, isCurrent: () => true, run: async <T,>(work: () => T) => work() };
const bindingOf = (call: Call) => new Headers(call.init.headers).get('x-nntune-session-binding');

function client(status: number, body: unknown, headers: Record<string, string> = {}, binding: string | null = BINDING) {
	const calls: Call[] = [];
	const fetchFn = vi.fn(async (url: RequestInfo | URL, init?: RequestInit) => {
		calls.push({ url: String(url), init: init ?? {} });
		return new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json', ...headers } });
	});
	return { api: new ApiClient({ baseUrl: 'https://api.example.com', fetchFn, session: { owner, binding: binding ?? undefined } }), calls, fetchFn };
}

const signal = () => new AbortController().signal;
const row = (over: Record<string, unknown> = {}) => ({
	id: ID, kind: 'release', mbid: RELEASE, title: 'Album', artist_name: 'Artist', status: 'open',
	created_at: 1_790_000_000, resolved_at: null, supporters: 2, ...over
});
const notice = (over: Record<string, unknown> = {}) => ({
	request_id: ID, kind: 'recording', mbid: RECORDING, title: 'Song', artist_name: null, outcome: 'ready',
	created_at: 1_790_000_100, ...over
});
const expectInvalid = async (promise: Promise<unknown>, status: number) => {
	const error = await promise.catch((cause: unknown) => cause);
	expect(error).toBeInstanceOf(ApiError);
	expect(error).toMatchObject({ status, code: 'request_failed', retryable: false, paywall: null });
};

afterEach(() => vi.restoreAllMocks());

describe('readTrackRequests', () => {
	const quota = { limit: 5, used: 2, remaining: 3, resets_at: 1_796_083_200 };

	it('returns eligibility, quota, rows and the session binding from a bound GET, without member revisions', async () => {
		const { api, calls } = client(200, { eligible: true, quota, requests: [row({ extra: 1, revision: 3 })], session_binding: BINDING });
		const summary = await api.readTrackRequests(signal());
		expect(summary).toEqual({ eligible: true, quota, requests: [row()], notices: [], binding: BINDING });
		expect(calls[0].url).toBe('https://api.example.com/v1/me/track-requests');
		expect(calls[0].init.method).toBe('GET');
		expect(bindingOf(calls[0])).toBe(BINDING);
	});

	it('keeps a known member progress stage and drops any other', async () => {
		const progress = ['fetching', 'sourcing', 7];
		const requests = progress.map((stage, i) => row({ id: `${ID.slice(0, -1)}${i}`, progress: stage }));
		const { api } = client(200, { eligible: true, quota, requests, session_binding: BINDING });
		const summary = await api.readTrackRequests(signal());
		expect(summary.requests.map((request) => request.progress)).toEqual(['fetching', undefined, undefined]);
	});

	it('reads the binding first from the unbound session endpoint', async () => {
		const { api, calls } = client(200, { session_binding: BINDING }, {}, null);
		await expect(api.readSessionBinding(signal())).resolves.toBe(BINDING);
		expect(calls[0].url).toBe('https://api.example.com/v1/me/likes/session');
		expect([calls[0].init.method, bindingOf(calls[0])]).toEqual(['GET', null]);
		await expectInvalid(client(200, { session_binding: 'b' }, {}, null).api.readSessionBinding(signal()), 200);
	});

	it('accepts the admin unlimited quota and the ineligible null quota', async () => {
		const unlimited = { limit: null, used: 9, remaining: null, resets_at: 1_796_083_200 };
		const read = (body: object) => client(200, { ...body, session_binding: BINDING }).api.readTrackRequests(signal());
		await expect(read({ eligible: true, quota: unlimited, requests: [] })).resolves.toMatchObject({ quota: unlimited });
		// A quota lowered below this month's usage reports none left.
		const lowered = { limit: 2, used: 5, remaining: 0, resets_at: 1_796_083_200 };
		await expect(read({ eligible: true, quota: lowered, requests: [] })).resolves.toMatchObject({ quota: lowered });
		await expect(read({ eligible: false, quota: null, requests: [] }))
			.resolves.toEqual({ eligible: false, quota: null, requests: [], notices: [], binding: BINDING });
	});

	it('refuses every member read without a binding', async () => {
		const { api, fetchFn } = client(200, {}, {}, null);
		await expect(api.readTrackRequests(signal())).rejects.toThrow('Missing verified session binding');
		await expect(api.searchTrackRequestReleases('album', signal())).rejects.toThrow('Missing verified session binding');
		await expect(api.readTrackRequestRelease(RELEASE, signal())).rejects.toThrow('Missing verified session binding');
		expect(fetchFn).not.toHaveBeenCalled();
	});

	it.each([
		['eligible without quota', { eligible: true, quota: null, requests: [] }],
		['ineligible with quota', { eligible: false, quota, requests: [] }],
		['remaining above limit', { eligible: true, quota: { ...quota, remaining: 6 }, requests: [] }],
		['remaining at limit despite usage', { eligible: true, quota: { ...quota, remaining: 5 }, requests: [] }],
		['remaining below limit minus used', { eligible: true, quota: { ...quota, remaining: 2 }, requests: [] }],
		['remaining left over past the limit', { eligible: true, quota: { ...quota, used: 7, remaining: 1 }, requests: [] }],
		['half-null quota', { eligible: true, quota: { ...quota, limit: null }, requests: [] }],
		['unknown status', { eligible: true, quota, requests: [row({ status: 'pending' })] }],
		['bad mbid', { eligible: true, quota, requests: [row({ mbid: 'nope' })] }],
		['duplicate ids', { eligible: true, quota, requests: [row(), row()] }],
		['missing requests', { eligible: true, quota }],
		['unknown notice outcome', { eligible: true, quota, requests: [], notices: [notice({ outcome: 'queued' })] }],
		['duplicate notices', { eligible: true, quota, requests: [], notices: [notice(), notice()] }],
		['notices not a list', { eligible: true, quota, requests: [], notices: 'ready' }],
		['missing binding', { eligible: true, quota, requests: [], session_binding: null }],
		['malformed binding', { eligible: true, quota, requests: [], session_binding: 'b'.repeat(43) }]
	])('rejects %s', async (_name, body) => {
		await expectInvalid(client(200, { session_binding: BINDING, ...body }).api.readTrackRequests(signal()), 200);
	});

	it('returns each notice outcome and drops unknown fields', async () => {
		const sent = [notice({ extra: 1 }), notice({ request_id: 'Other_1', outcome: 'not_found', artist_name: 'Artist' })];
		const { api } = client(200, { eligible: true, quota, requests: [], notices: sent, session_binding: BINDING });
		const { notices } = await api.readTrackRequests(signal());
		expect(notices).toEqual([notice(), notice({ request_id: 'Other_1', outcome: 'not_found', artist_name: 'Artist' })]);
	});

	it('surfaces the switched-off 404 as a typed error', async () => {
		const error = await client(404, { code: 'not_found', message: 'not found' }).api.readTrackRequests(signal())
			.catch((cause: unknown) => cause);
		expect(error).toMatchObject({ status: 404 });
	});
});

describe('search and release reads', () => {
	it('posts a trimmed query and validates hits', async () => {
		const hit = { mbid: RELEASE, title: 'Album', artist_name: null, year: 1999 };
		const { api, calls } = client(200, { releases: [hit] });
		await expect(api.searchTrackRequestReleases('  album ', signal())).resolves.toEqual([hit]);
		expect(calls[0].url).toBe('https://api.example.com/v1/track-requests/search');
		expect(JSON.parse(String(calls[0].init.body))).toEqual({ query: 'album' });
		expect(bindingOf(calls[0])).toBe(BINDING);
		await expectInvalid(client(200, { releases: [{ ...hit, year: '1999' }] }).api.searchTrackRequestReleases('abc', signal()), 200);
	});

	it('mirrors the Worker query rule before any request', () => {
		for (const ok of ['abc', ' Björk ', 'a 123', '東京事変', 'x'.repeat(100)]) expect(isTrackRequestQuery(ok)).toBe(true);
		for (const bad of [' ab ', 'a b c d', 'a-b-c', '...', 'ab\u0007c', 'x'.repeat(101)]) expect(isTrackRequestQuery(bad)).toBe(false);
	});

	it('refuses invalid queries before any request', async () => {
		const { api, fetchFn } = client(200, { releases: [] });
		await expect(api.searchTrackRequestReleases(' ab ', signal())).rejects.toThrow(TypeError);
		await expect(api.searchTrackRequestReleases('a b c', signal())).rejects.toThrow(TypeError);
		expect(fetchFn).not.toHaveBeenCalled();
	});

	it('fills omitted state fields and validates tracks', async () => {
		const body = {
			release: { mbid: RELEASE, title: 'Album', artist_name: 'Artist', year: null, available: false },
			tracks: [{ recording_mbid: RECORDING, title: 'Song', duration_ms: 187_000, medium_no: 1, track_no: 1,
				available: false, request_id: ID, request_status: 'open', supporting: true, open_request: true }]
		};
		const { api, calls } = client(200, body);
		const result = await api.readTrackRequestRelease(RELEASE, signal());
		expect(result.release).toEqual({ mbid: RELEASE, title: 'Album', artist_name: 'Artist', year: null,
			available: false, request_id: null, request_status: null, supporting: false, open_request: false });
		expect(result.tracks[0]).toMatchObject({ request_status: 'open', supporting: true, open_request: true });
		expect(JSON.parse(String(calls[0].init.body))).toEqual({ mbid: RELEASE });
		expect(bindingOf(calls[0])).toBe(BINDING);

		await expectInvalid(client(200, { ...body, release: { ...body.release, mbid: RECORDING } })
			.api.readTrackRequestRelease(RELEASE, signal()), 200);
		await expect(client(200, { ...body, release: { ...body.release, open_request: true } })
			.api.readTrackRequestRelease(RELEASE, signal())).resolves.toMatchObject({ release: { open_request: true } });
		for (const bad of [{ available: 'no' }, { open_request: false }, { supporting: false },
			{ request_status: 'declined' }, { request_id: null }, { open_request: 1 }]) {
			await expectInvalid(client(200, { ...body, tracks: [{ ...body.tracks[0], ...bad }] })
				.api.readTrackRequestRelease(RELEASE, signal()), 200);
		}
		await expect(client(200, { ...body, tracks: [{ ...body.tracks[0], request_status: 'declined', supporting: false,
			open_request: false }] }).api.readTrackRequestRelease(RELEASE, signal()))
			.resolves.toMatchObject({ tracks: [{ request_status: 'declined', supporting: false }] });
		await expect(api.readTrackRequestRelease('not-an-mbid', signal())).rejects.toThrow(TypeError);
	});
});

describe('createTrackRequest', () => {
	const created = { id: ID, outcome: 'created', kind: 'recording', mbid: RECORDING, title: 'Song', artist_name: null };

	it('accepts 201 created and 200 joined, sending exactly {kind, mbid}', async () => {
		const { api, calls } = client(201, created);
		await expect(api.createTrackRequest('recording', RECORDING.toUpperCase(), signal())).resolves.toEqual(created);
		expect(JSON.parse(String(calls[0].init.body))).toEqual({ kind: 'recording', mbid: RECORDING.toUpperCase() });
		expect(calls[0].init.method).toBe('POST');
		expect(bindingOf(calls[0])).toBe(BINDING);
		await expect(client(200, { ...created, outcome: 'joined' }).api.createTrackRequest('recording', RECORDING, signal()))
			.resolves.toMatchObject({ outcome: 'joined' });
	});

	it('refuses to send without the summary binding', async () => {
		const { api, fetchFn } = client(201, created, {}, null);
		await expect(api.createTrackRequest('recording', RECORDING, signal())).rejects.toThrow('Missing verified session binding');
		expect(fetchFn).not.toHaveBeenCalled();
	});

	it.each([
		['201 joined', 201, { ...created, outcome: 'joined' }],
		['200 created', 200, created],
		['other kind', 201, { ...created, kind: 'release' }],
		['other mbid', 201, { ...created, mbid: RELEASE }]
	])('rejects %s', async (_name, status, body) => {
		await expectInvalid(client(status, body).api.createTrackRequest('recording', RECORDING, signal()), status);
	});

	it('surfaces a mid-session ineligible plan as 403 forbidden', async () => {
		const error = await client(403, { code: 'forbidden', message: 'track requests need a paid plan', retryable: false })
			.api.createTrackRequest('release', RELEASE, signal()).catch((cause: unknown) => cause);
		expect(error).toMatchObject({ status: 403, code: 'forbidden', paywall: null });
	});

	it('maps the spent quota to the track-request paywall and sends once', async () => {
		const shown: PaywallModel[] = [];
		const stop = onPaywall((model) => { shown.push(model); });
		try {
			const { api, fetchFn } = client(402, { code: 'plan_limit_exceeded', message: 'limit', retryable: false },
				{ 'x-plan-limit': 'track_requests_month=5', 'x-plan-reset': 'next-utc-month' });
			const error = await api.createTrackRequest('release', RELEASE, signal()).catch((cause: unknown) => cause);
			expect(error).toMatchObject({ status: 402, code: 'plan_limit_exceeded' });
			expect((error as ApiError).paywall?.headline).toBe("You've used this month's track requests");
			expect(fetchFn).toHaveBeenCalledTimes(1);
			expect(shown).toHaveLength(1);
			expect(shown[0]).toMatchObject({ dimension: 'track_requests_month', headline: "You've used this month's track requests" });
		} finally {
			stop();
		}
	});

	it('keeps the per-minute throttle out of the plan paywall', async () => {
		const shown: PaywallModel[] = [];
		const stop = onPaywall((model) => { shown.push(model); });
		try {
			const { api } = client(429, { code: 'rate_limited', message: 'slow down', retryable: true }, { 'retry-after': '60' });
			const error = await api.createTrackRequest('release', RELEASE, signal()).catch((cause: unknown) => cause);
			expect(error).toMatchObject({ status: 429, code: 'rate_limited', paywall: null });
			expect(shown).toEqual([]);
		} finally {
			stop();
		}
	});
});

describe('admin track requests', () => {
	it('reads the queue with its binding and puts a bound status from the expected one', async () => {
		const queue = client(200, { requests: [row({ revision: 3 })], session_binding: BINDING });
		await expect(queue.api.readAdminTrackRequests(signal())).resolves.toEqual({ requests: [row({ revision: 3 })], binding: BINDING });
		expect([queue.calls[0].init.method, bindingOf(queue.calls[0])]).toEqual(['GET', BINDING]);
		await expectInvalid(client(200, { requests: [row({ supporters: -1, revision: 3 })], session_binding: BINDING })
			.api.readAdminTrackRequests(signal()), 200);
		await expectInvalid(client(200, { requests: [row({ revision: 3 })] }).api.readAdminTrackRequests(signal()), 200);
		await expectInvalid(client(200, { requests: [row()], session_binding: BINDING })
			.api.readAdminTrackRequests(signal()), 200);

		const { api, calls } = client(200, { id: ID, status: 'declined', previous_status: 'open' });
		await expect(api.setAdminTrackRequestStatus(ID, 'declined', { status: 'open', revision: 3 }, signal())).resolves.toBe('declined');
		expect(calls[0].url).toBe(`https://api.example.com/v1/admin/track-requests/${ID}`);
		expect(calls[0].init.method).toBe('PUT');
		expect(JSON.parse(String(calls[0].init.body))).toEqual({ status: 'declined', expected_status: 'open', expected_revision: 3 });
		expect(bindingOf(calls[0])).toBe(BINDING);
		await expectInvalid(client(200, { id: ID, status: 'declined', previous_status: 'fulfilled' })
			.api.setAdminTrackRequestStatus(ID, 'declined', { status: 'open', revision: 3 }, signal()), 200);
		await expect(api.setAdminTrackRequestStatus('../x', 'open', { status: 'declined', revision: 0 }, signal())).rejects.toThrow(TypeError);
		await expect(api.setAdminTrackRequestStatus(ID, 'open', { status: 'declined', revision: -1 }, signal())).rejects.toThrow(TypeError);
		const stale = await client(409, { code: 'conflict', message: 'changed' })
			.api.setAdminTrackRequestStatus(ID, 'open', { status: 'declined', revision: 2 }, signal()).catch((cause: unknown) => cause);
		expect(stale).toMatchObject({ status: 409 });
		const unbound = client(200, {}, {}, null);
		await expect(unbound.api.setAdminTrackRequestStatus(ID, 'open', { status: 'declined', revision: 0 }, signal()))
			.rejects.toThrow('Missing verified session binding');
		await expect(unbound.api.writeAdminPlanFeature('plus', { enabled: true, monthly_quota: 1, expected_revision: 0 }, signal()))
			.rejects.toThrow('Missing verified session binding');
		expect(unbound.fetchFn).not.toHaveBeenCalled();
	});

	it('reads and writes plan features', async () => {
		const plans = [
			{ plan_id: 'free', features: { track_requests: { enabled: false, monthly_quota: null, updated_at: 0, revision: 0 } } },
			{ plan_id: 'plus', features: { track_requests: { enabled: true, monthly_quota: 5, updated_at: 0, revision: 4 } } }
		];
		const listed = client(200, { plans, session_binding: BINDING });
		await expect(listed.api.readAdminPlanFeatures(signal())).resolves.toEqual({
			plans: [
				{ plan_id: 'free', enabled: false, monthly_quota: null, updated_at: 0, revision: 0 },
				{ plan_id: 'plus', enabled: true, monthly_quota: 5, updated_at: 0, revision: 4 }
			],
			binding: BINDING
		});
		expect(bindingOf(listed.calls[0])).toBe(BINDING);
		const read = (body: object) => client(200, body).api.readAdminPlanFeatures(signal());
		await expectInvalid(read({ plans: [plans[1], plans[1]], session_binding: BINDING }), 200);
		await expectInvalid(read({ plans: [{ plan_id: 'plus', features: { track_requests: { enabled: true,
			monthly_quota: 10_001, updated_at: 0, revision: 0 } } }], session_binding: BINDING }), 200);
		await expectInvalid(read({ plans: [{ plan_id: 'plus', features: { track_requests: { enabled: true,
			monthly_quota: 5, updated_at: 0 } } }], session_binding: BINDING }), 200);
		await expectInvalid(read({ plans }), 200);

		const { api, calls } = client(200, { plan_id: 'plus', feature: 'track_requests', enabled: false, monthly_quota: 7,
			previous: { enabled: true, monthly_quota: 5 } });
		await expect(api.writeAdminPlanFeature('plus', { enabled: false, monthly_quota: 7, expected_revision: 4 }, signal()))
			.resolves.toEqual({ enabled: false, monthly_quota: 7 });
		expect(calls[0].url).toBe('https://api.example.com/v1/admin/plan-features/plus/track_requests');
		expect(JSON.parse(String(calls[0].init.body))).toEqual({ enabled: false, monthly_quota: 7, expected_revision: 4 });
		expect(bindingOf(calls[0])).toBe(BINDING);
		const write = (input: { enabled: boolean; monthly_quota: number; expected_revision: number }, plan = 'plus') =>
			api.writeAdminPlanFeature(plan, input, signal());
		await expect(write({ enabled: true, monthly_quota: 1, expected_revision: 0 }, 'free')).rejects.toThrow(TypeError);
		await expect(write({ enabled: true, monthly_quota: 10_001, expected_revision: 0 })).rejects.toThrow(TypeError);
		await expect(write({ enabled: true, monthly_quota: 1, expected_revision: 1.5 })).rejects.toThrow(TypeError);
		await expectInvalid(client(200, { plan_id: 'plus', feature: 'track_requests', enabled: true, monthly_quota: 7 })
			.api.writeAdminPlanFeature('plus', { enabled: false, monthly_quota: 7, expected_revision: 4 }, signal()), 200);
		const stale = await client(409, { code: 'conflict', message: 'changed' })
			.api.writeAdminPlanFeature('plus', { enabled: false, monthly_quota: 7, expected_revision: 3 }, signal())
			.catch((cause: unknown) => cause);
		expect(stale).toMatchObject({ status: 409, code: 'conflict' });
	});
});

describe('dismissTrackRequestNotice', () => {
	it('posts the request id under the session binding', async () => {
		const { api, calls } = client(200, { dismissed: true });
		await expect(api.dismissTrackRequestNotice(ID, signal())).resolves.toBeUndefined();
		expect(calls[0].url).toBe('https://api.example.com/v1/track-requests/notices/dismiss');
		expect([calls[0].init.method, calls[0].init.body, bindingOf(calls[0])]).toEqual(['POST', JSON.stringify({ id: ID }), BINDING]);
	});

	it('rejects a bad id before sending and a malformed answer after', async () => {
		const bad = client(200, { dismissed: true });
		await expect(bad.api.dismissTrackRequestNotice('a b', signal())).rejects.toThrow(TypeError);
		expect(bad.fetchFn).not.toHaveBeenCalled();
		await expectInvalid(client(200, { dismissed: 'yes' }).api.dismissTrackRequestNotice(ID, signal()), 200);
	});
});
