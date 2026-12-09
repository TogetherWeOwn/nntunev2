import { describe, expect, it, vi } from 'vitest';

import { ApiClient, ApiError } from './client.js';
import type { SolveChallenge } from '../turnstile.js';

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
		// A 1000 ms track is short, so the next challenge is solved at once; a long one waits until near its end.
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
