import { describe, expect, it, vi } from 'vitest';

import { ApiClient, ApiError } from './client.js';
import type { SolveChallenge } from '../turnstile.js';
import { onPaywall, type PaywallModel } from '../billing/planLimit.js';
import { KNOWN_ERROR_CODES } from './errors.js';
import apiErrorsRaw from '../../../../../docs/api-errors.md?raw';
import contractRaw from '../../../../../workers/api/tests/fixtures/api-web-contract.json?raw';

interface ContractRoute {
	id: string;
	method: string;
	path: string;
	web?: string;
	input?: Record<string, unknown>;
	wire?: unknown;
}

const contract = JSON.parse(contractRaw) as { version: number; routes: ContractRoute[] };
const documentedErrorCodes = new Set(
	apiErrorsRaw.split('\n').flatMap((line) => {
		const code = line.match(/^\| `([^`]+)` \|/)?.[1];
		return code ? [code] : [];
	})
);

function jsonResponse(body: unknown, status = 200): Response {
	return new Response(JSON.stringify(body), {
		status,
		headers: { 'content-type': 'application/json' }
	});
}

describe('API error code registry', () => {
	it('keeps the web parser codes aligned with docs/api-errors.md', () => {
		expect([...KNOWN_ERROR_CODES].sort()).toEqual([...documentedErrorCodes].sort());
	});
});

describe('ApiClient.fetchPlayPiece', () => {
	it('returns the piece bytes and types the refusals the player acts on', async () => {
		const failure = (status: number, code: string, headers: Record<string, string> = {}) =>
			new Response(JSON.stringify({ code, message: 'no', retryable: status === 429 }), {
				status, headers: { 'content-type': 'application/json', ...headers }
			});
		const replies = [
			new Response(new Uint8Array([1, 2, 3]), { status: 200, headers: { 'content-type': 'application/octet-stream' } }),
			failure(429, 'piece_budget_exhausted', { 'retry-after': '7' }),
			failure(409, 'superseded'),
			failure(404, 'not_found'),
			failure(503, 'service_unavailable')
		];
		const urls: string[] = [];
		const fetchFn = (async (url: unknown) => {
			urls.push(String(url));
			return replies.shift() as Response;
		}) as unknown as typeof fetch;
		const client = new ApiClient({ baseUrl: '', fetchFn });
		const signal = new AbortController().signal;
		const read = (response: Response) => response.arrayBuffer();
		const piece = await client.fetchPlayPiece('track', 'tab', 'play', 0, signal, read);
		expect(piece.kind === 'piece' && [...new Uint8Array(piece.bytes)]).toEqual([1, 2, 3]);
		expect(urls).toEqual(['/v1/plays/pieces/track/tab/play/0']);
		expect(await client.fetchPlayPiece('track', 'tab', 'play', 1, signal, read)).toEqual({ kind: 'budget', retryAfterSeconds: 7 });
		expect(await client.fetchPlayPiece('track', 'tab', 'play', 2, signal, read)).toEqual({ kind: 'superseded' });
		expect(await client.fetchPlayPiece('track', 'tab', 'play', 3, signal, read)).toEqual({ kind: 'not_found' });
		await expect(client.fetchPlayPiece('track', 'tab', 'play', 4, signal, read)).rejects.toBeInstanceOf(ApiError);
		await expect(client.fetchPlayPiece('track', 'tab', 'play', -1, signal, read)).rejects.toBeInstanceOf(RangeError);
		await expect(new ApiClient({ baseUrl: 'https://api.example.com', fetchFn }).fetchPlayPiece('track', 'tab', 'play', 0, signal, read)).rejects.toThrow('same-origin');
	});
});

describe('ApiClient', () => {

	it('sends a Bearer token when one is set', async () => {
		const seenInits: unknown[] = [];
		const fetchFn = (async (_url: unknown, init: unknown) => {
			seenInits.push(init);
			return jsonResponse({ ok: true });
		}) as unknown as typeof fetch;
		const client = new ApiClient({ baseUrl: 'https://api.example.com', fetchFn });
		client.setToken('secret-token');

		await client.get('/me');

		expect(seenInits).toEqual([
			expect.objectContaining({
				headers: expect.objectContaining({ authorization: 'Bearer secret-token' })
			})
		]);
	});

	it('shows 402 paywalls and still reads the original error body', async () => {
		const models: PaywallModel[] = [];
		const unsubscribe = onPaywall((model) => models.push(model));
		const fetchFn = vi.fn(async () => jsonResponse({ code: 'plan_limit_exceeded', error: 'limit reached' }, 402));
		const client = new ApiClient({ baseUrl: 'https://api.example.com', fetchFn });

		const failure = await client.get('/me').catch((error: unknown) => error);
		unsubscribe();

		expect(failure).toBeInstanceOf(ApiError);
		expect((failure as ApiError).message).toBe('limit reached');
		expect((failure as ApiError).code).toBe('plan_limit_exceeded');
		expect((failure as ApiError).paywall?.kind).toBe('terminal');
		expect(models).toHaveLength(1);
		expect(models[0]?.status).toBe(402);
	});

	it('shows 429 paywalls with Retry-After timing', async () => {
		const models: PaywallModel[] = [];
		const unsubscribe = onPaywall((model) => models.push(model));
		const fetchFn = vi.fn(
			async () =>
				new Response(JSON.stringify({ code: 'rate_limited' }), {
					status: 429,
					headers: { 'content-type': 'application/json', 'Retry-After': '45' }
				})
		);
		const client = new ApiClient({ baseUrl: 'https://api.example.com', fetchFn });

		const failure = await client.get('/me').catch((error: unknown) => error);
		unsubscribe();

		expect(failure).toBeInstanceOf(ApiError);
		expect((failure as ApiError).paywall?.kind).toBe('retryable');
		expect(models[0]?.retryAfterSeconds).toBe(45);
	});

	it('preserves server retryable:false on corrupt_content@502 where status fallback would retry', async () => {
		const fetchFn = vi.fn(async () =>
			jsonResponse(
				{ code: 'corrupt_content', message: 'segment could not be decoded', retryable: false },
				502
			)
		);
		const client = new ApiClient({ baseUrl: 'https://api.example.com', fetchFn });

		const failure = await client.get('/me').catch((error: unknown) => error);
		expect((failure as ApiError).code).toBe('corrupt_content');
		expect((failure as ApiError).message).toBe('segment could not be decoded');
		expect((failure as ApiError).retryable).toBe(false);
	});

	it('falls back generically for unknown codes and preserves server retryability', async () => {
		const fetchFn = vi.fn(async () =>
			jsonResponse({ code: 'future_code', message: 'from a newer server', retryable: false }, 429)
		);
		const client = new ApiClient({ baseUrl: 'https://api.example.com', fetchFn });

		const failure = await client.get('/me').catch((error: unknown) => error);
		expect((failure as ApiError).code).toBe('request_failed');
		expect((failure as ApiError).message).toBe('from a newer server');
		expect((failure as ApiError).retryable).toBe(false);
	});

	it('starts session-bound passkey reauthentication with credentials included', async () => {
		const seen: { url: unknown; init: RequestInit }[] = [];
		const fetchFn = (async (url: unknown, init: RequestInit) => {
			seen.push({ url, init });
			return jsonResponse({ challenge: 'fresh-challenge', rp_id: 'example.com', allow_credentials: [] });
		}) as unknown as typeof fetch;
		const client = new ApiClient({ baseUrl: 'https://api.example.com', fetchFn });

		await expect(client.reauthenticateStart()).resolves.toEqual({
			challenge: 'fresh-challenge',
			rp_id: 'example.com',
			allow_credentials: []
		});
		expect(seen.map(({ url }) => url)).toEqual([
			'https://api.example.com/v1/session/reauthenticate/start'
		]);
		expect(seen[0].init).toEqual(expect.objectContaining({ method: 'POST', credentials: 'include' }));
	});

	it('revokes all sessions with an authenticated empty JSON POST', async () => {
		const seen: { url: unknown; init: RequestInit }[] = [];
		const fetchFn = (async (url: unknown, init: RequestInit) => {
			seen.push({ url, init });
			return jsonResponse({ ok: true });
		}) as unknown as typeof fetch;
		const client = new ApiClient({ baseUrl: 'https://api.example.com/', fetchFn });

		await expect(client.revokeAllSessions(() => true)).resolves.toEqual({ ok: true });
		expect(seen).toEqual([
			{
				url: 'https://api.example.com/v1/session/revoke-all',
				init: expect.objectContaining({
					method: 'POST',
					body: '{}',
					credentials: 'include',
					headers: expect.objectContaining({ 'content-type': 'application/json' })
				})
			}
		]);
	});

	it('matches the canonical web/Worker contract fixture', async () => {
		expect(contract.version).toBe(1);
		for (const route of contract.routes) {
			if (route.wire !== undefined) {
				expect(route.web, `${route.id} has a wire body but no web builder`).toBeDefined();
			}
		}
		const retiredWebBuilders = new Set(['testProviderConnection', 'saveProviderConfig']);
		for (const route of contract.routes) {
			if (route.web === undefined || route.input === undefined || route.wire === undefined) {
				continue;
			}
			if (retiredWebBuilders.has(route.web)) {
				continue;
			}
			const seen: { url: unknown; init: RequestInit }[] = [];
			const fetchFn = (async (url: unknown, init: RequestInit) => {
				seen.push({ url, init });
				if (String(url).endsWith('/v1/auth/passkey/register/start')) {
					return jsonResponse({
						challenge: 'AQID',
						user_id: 'Bwg',
						rp_id: 'example.com'
					});
				}
				if (String(url).endsWith('/v1/auth/passkey/login/start')) {
					return jsonResponse({
						challenge: 'AQID',
						rp_id: 'example.com',
						allow_credentials: []
					});
				}
				return jsonResponse({ ok: true });
			}) as unknown as typeof fetch;
			const client = new ApiClient({ baseUrl: 'https://api.example.com', fetchFn });
			if (route.web === 'requestMagicLink') {
				const input = route.input as { email: string; returnPath?: string };
				await client.requestMagicLink(input.email, undefined, input.returnPath);
			} else if (route.web === 'finishMagicLink') {
				const token = route.input as { token: string };
				await client.finishMagicLink(token.token);
			} else if (route.web === 'registerStart') {
				const email = route.input as { email: string };
				await client.registerStart(email.email);
			} else if (route.web === 'loginStart') {
				const email = route.input as { email: string };
				await client.loginStart(email.email);
			} else if (route.web === 'registerFinish') {
				await client.registerFinish(
					route.input as unknown as Parameters<typeof client.registerFinish>[0]
				);
			} else if (route.web === 'loginFinish') {
				await client.loginFinish(
					route.input as unknown as Parameters<typeof client.loginFinish>[0]
				);
			} else if (route.web === 'reauthenticateFinish') {
				await client.reauthenticateFinish(
					route.input as unknown as Parameters<typeof client.reauthenticateFinish>[0]
				);
			} else if (route.web === 'mintCredential') {
				await client.mintCredential(
					route.input as unknown as Parameters<typeof client.mintCredential>[0]
				);
			} else {
				throw new Error(`fixture names an unknown client method: ${route.web}`);
			}
			expect(seen).toHaveLength(1);
			expect(seen[0].url).toBe(`https://api.example.com${route.path}`);
			expect(seen[0].init.method).toBe(route.method);
			expect(JSON.parse(String(seen[0].init.body))).toEqual(route.wire);
		}
	});

	it('uses the global fetch without an Illegal-invocation receiver', async () => {
		const originalFetch = globalThis.fetch;
		// Mimic browsers/workerd: a bare global fetch throws when `this` is wrong.
		function strictFetch(this: unknown): Promise<Response> {
			if (this !== undefined && this !== globalThis) {
				throw new TypeError(
					"Illegal invocation: function called with incorrect this reference"
				);
			}
			return Promise.resolve(jsonResponse({ pong: true }));
		}
		vi.stubGlobal('fetch', strictFetch as typeof fetch);
		try {
			const client = new ApiClient({ baseUrl: 'https://api.example.com' });
			await expect(client.get('/health')).resolves.toEqual({ pong: true });
		} finally {
			vi.unstubAllGlobals();
			globalThis.fetch = originalFetch;
		}
	});
});

const required = () => Response.json(
	{ code: 'turnstile_required', message: 'a challenge is required', retryable: false, site_key: 'site-key' },
	{ status: 403 }
);
const login = { challenge: 'Y2hhbGxlbmdl', rp_id: 'localhost', allow_credentials: [] };

describe('sign-in challenge', () => {
	it('sends one plain request while the switch is off', async () => {
		const fetchFn = vi.fn<typeof fetch>(async () => Response.json(login));
		const solve = vi.fn<SolveChallenge>();
		await new ApiClient({ baseUrl: '', fetchFn, solveChallenge: solve }).loginStart('a@example.com');
		expect(fetchFn).toHaveBeenCalledTimes(1);
		expect(JSON.parse(String(fetchFn.mock.calls[0]![1]?.body))).toEqual({ email: 'a@example.com' });
		expect(solve).not.toHaveBeenCalled();
	});

	it('solves the challenge the API asks for and repeats the start with the token', async () => {
		const fetchFn = vi.fn<typeof fetch>()
			.mockResolvedValueOnce(required())
			.mockResolvedValueOnce(Response.json({ ok: true }));
		const solve = vi.fn<SolveChallenge>(async () => 'token-1');
		await new ApiClient({ baseUrl: '', fetchFn, solveChallenge: solve }).requestMagicLink('a@example.com');
		expect(solve).toHaveBeenCalledWith('site-key', 'signin');
		expect(JSON.parse(String(fetchFn.mock.calls[1]![1]?.body))).toEqual({ email: 'a@example.com', turnstile_token: 'token-1' });
	});

	it('keeps the requested page through the sign-in challenge', async () => {
		const fetchFn = vi.fn<typeof fetch>()
			.mockResolvedValueOnce(required())
			.mockResolvedValueOnce(Response.json({ ok: true }));
		const client = new ApiClient({ baseUrl: '', fetchFn, solveChallenge: async () => 'token-1' });
		await client.requestMagicLink('a@example.com', undefined, '/track/song');
		expect(fetchFn.mock.calls.map(([, init]) => JSON.parse(String(init?.body)))).toEqual([
			{ email: 'a@example.com', return_path: '/track/song' },
			{ email: 'a@example.com', return_path: '/track/song', turnstile_token: 'token-1' }
		]);
	});

	it('says so when the widget cannot run, and does not retry the start', async () => {
		const fetchFn = vi.fn<typeof fetch>(async () => required());
		const solve = vi.fn<SolveChallenge>(async () => { throw new Error('blocked'); });
		const error = await new ApiClient({ baseUrl: '', fetchFn, solveChallenge: solve })
			.registerStart('a@example.com').catch((e: unknown) => e);
		expect(error).toBeInstanceOf(ApiError);
		expect(fetchFn).toHaveBeenCalledTimes(1);
	});
});

describe('play-start challenge', () => {
	const binding = 'A'.repeat(43);
	const lifetime = new AbortController();
	const owner = { generation: 'g', signal: lifetime.signal, isCurrent: () => true, run: async <T>(work: () => T) => work() };
	const receipt = { sessionBinding: binding, playbackSessionId: 'tab', trackId: 'track', playId: 'play-1', durationMs: 1000 };
	const start = (client: ApiClient) => client.writeBrowserPlayback({ session_id: 'tab', track_id: 'track' }, lifetime.signal);
	const bodyOf = (fetchFn: ReturnType<typeof vi.fn<typeof fetch>>, call: number) =>
		JSON.parse(String(fetchFn.mock.calls[call]![1]?.body));

	it('sends no challenge and hides nothing while the switch is off', async () => {
		const fetchFn = vi.fn<typeof fetch>(async () => Response.json(receipt));
		const client = new ApiClient({ baseUrl: '', fetchFn, session: { owner, binding }, solveChallenge: vi.fn() });
		expect((await start(client)).data).toEqual(receipt);
		expect(bodyOf(fetchFn, 0)).toEqual({ session_id: 'tab', track_id: 'track' });
	});

	it('solves once when asked, keeps the pass, and strips the challenge from the reply', async () => {
		const fetchFn = vi.fn<typeof fetch>()
			.mockResolvedValueOnce(required())
			.mockResolvedValueOnce(Response.json({ ...receipt, turnstile: { pass: 'pass-1', due: false, site_key: 'site-key' } }))
			.mockResolvedValueOnce(Response.json({ ...receipt, turnstile: { due: false, site_key: 'site-key' } }));
		const solve = vi.fn<SolveChallenge>(async () => 'token-1');
		const client = new ApiClient({ baseUrl: '', fetchFn, session: { owner, binding }, solveChallenge: solve });
		expect((await start(client)).data).toEqual(receipt);
		expect(solve).toHaveBeenCalledWith('site-key', 'play');
		expect(bodyOf(fetchFn, 1).challenge).toEqual({ token: 'token-1', hidden: false });
		expect((await start(client)).data).toEqual(receipt);
		expect(bodyOf(fetchFn, 2).challenge).toEqual({ pass: 'pass-1', hidden: false });
		expect(solve).toHaveBeenCalledTimes(1);
	});

	it('solves the next challenge ahead of time and spends that token on the next start', async () => {
		const fetchFn = vi.fn<typeof fetch>()
			.mockResolvedValueOnce(Response.json({ ...receipt, turnstile: { pass: 'pass-1', due: true, site_key: 'site-key' } }))
			.mockResolvedValueOnce(Response.json({ ...receipt, turnstile: { pass: 'pass-2', due: false, site_key: 'site-key' } }));
		const solve = vi.fn<SolveChallenge>(async () => 'ahead');
		const client = new ApiClient({ baseUrl: '', fetchFn, session: { owner, binding }, solveChallenge: solve });
		vi.useFakeTimers();
		await start(client);
		await vi.advanceTimersByTimeAsync(0);
		expect(solve).toHaveBeenCalledWith('site-key', 'play');
		vi.useRealTimers();
		await start(client);
		expect(bodyOf(fetchFn, 1).challenge).toEqual({ token: 'ahead', pass: 'pass-1', hidden: false });
	});

	it('waits until near the end of a long track before solving ahead', async () => {
		vi.useFakeTimers();
		const fetchFn = vi.fn<typeof fetch>(async () =>
			Response.json({ ...receipt, durationMs: 200_000, turnstile: { pass: 'p', due: true, site_key: 'site-key' } }));
		const solve = vi.fn<SolveChallenge>(async () => 'ahead');
		await start(new ApiClient({ baseUrl: '', fetchFn, session: { owner, binding }, solveChallenge: solve }));
		await vi.advanceTimersByTimeAsync(100_000);
		expect(solve).not.toHaveBeenCalled();
		await vi.advanceTimersByTimeAsync(20_000);
		expect(solve).toHaveBeenCalledTimes(1);
		vi.useRealTimers();
	});

	it('does not try to show a widget on a hidden page', async () => {
		vi.stubGlobal('document', { visibilityState: 'hidden', baseURI: 'https://nntune.test/', location: { origin: 'https://nntune.test' } });
		const fetchFn = vi.fn<typeof fetch>(async () => required());
		const solve = vi.fn<SolveChallenge>();
		const client = new ApiClient({ baseUrl: '', fetchFn, session: { owner, binding }, solveChallenge: solve });
		await expect(start(client)).rejects.toMatchObject({ code: 'turnstile_required' });
		expect(solve).not.toHaveBeenCalled();
		vi.unstubAllGlobals();
	});
});

describe('one-shot writes', () => {
	const binding = 'A'.repeat(43);
	const owner = { generation: 'g', signal: new AbortController().signal, isCurrent: () => true, run: async <T>(work: () => T) => work() };
	const signal = () => new AbortController().signal;
	const code = 'C'.repeat(22);
	const writes: [string, (api: ApiClient) => Promise<unknown>, unknown][] = [
		['issueAdminInvite', (api) => api.issueAdminInvite({}, signal()),
			{ code, invite: { id: 1, kind: 'admin', status: 'active', expires_at: 1_800_000_000 } }],
		['issueAdminInviteBatch', (api) => api.issueAdminInviteBatch({ count: 1 }, signal()), { codes: [code], expires_at: 1_800_000_000 }],
		['writeInvitePolicy', (api) => api.writeInvitePolicy('invite_member_per_window', 3, signal()), null],
		['issueMemberInvite', (api) => api.issueMemberInvite(signal()), { code, expires_at: 1_800_000_000 }],
		['createTrackRequest', (api) => api.createTrackRequest('recording', 'a1b2c3d4-e5f6-4789-8abc-def012345678', signal()), null],
		['setAdminTrackRequestStatus', (api) => api.setAdminTrackRequestStatus('r1', 'fulfilled', { status: 'open', revision: 1 }, signal()), null],
		['writePlanStreams', (api) => api.writePlanStreams('plus', 2, 1, signal()), null],
		['setRippingDetector', (api) => api.setRippingDetector(true, signal()), null],
		['setApiPlaybackApproval', (api) => api.setApiPlaybackApproval('u1', true, signal()), null],
		['setApiPlaybackSwitch', (api) => api.setApiPlaybackSwitch(true, signal()), null],
		['writeAdminPlanFeature', (api) => api.writeAdminPlanFeature('pro', { enabled: true, monthly_quota: 5, expected_revision: 1 }, signal()), null],
		['mintCredential', (api) => api.mintCredential({ scopes: ['library:read'], ttlSecs: 3600 }),
			{ id: 'k1', secret: 'S'.repeat(40), key_prefix: 'k', scopes: ['library:read'], expires_at: 1_800_000_000 }]
	];

	it.each(writes.flatMap(([name, write]) => [
		[name, 'a lost response', write, () => Promise.reject(new TypeError('Failed to fetch'))],
		[name, 'a retryable 503', write, async () => jsonResponse({ code: 'unavailable', message: 'try later', retryable: true }, 503)]
	] as const))('%s sends once after %s', async (_name, _failure, write, respond) => {
		const fetchFn = vi.fn<typeof fetch>(respond);
		await expect(write(new ApiClient({ baseUrl: '', fetchFn, session: { owner, binding } }))).rejects.toBeInstanceOf(Error);
		expect(fetchFn).toHaveBeenCalledTimes(1);
	});

	it.each(writes.filter(([, , issued]) => issued !== null))('%s keeps the one-time secret out of browser storage', async (_name, write, issued) => {
		const stored: string[] = [];
		const storage = { getItem: () => null, setItem: (key: string, value: string) => void stored.push(key, value), removeItem: () => {} };
		vi.stubGlobal('localStorage', storage);
		vi.stubGlobal('sessionStorage', storage);
		vi.stubGlobal('window', { localStorage: storage, sessionStorage: storage });
		vi.stubGlobal('caches', { open: async (name: string) => { stored.push(name); return { put: async () => {} }; } });
		try {
			const fetchFn = vi.fn<typeof fetch>(async () => jsonResponse(issued, 201));
			const result = await write(new ApiClient({ baseUrl: '', fetchFn }));
			expect(JSON.stringify(result)).toMatch(/CCCC|SSSS/);
			expect(stored.join('\n')).not.toMatch(/CCCC|SSSS/);
		} finally { vi.unstubAllGlobals(); }
	});
});
