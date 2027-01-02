import { afterEach, describe, expect, it, vi } from 'vitest';
import { AUTH_GENERATION_KEY, PENDING_SIGN_OUT_KEY, type PendingSignOut } from '../auth-fence.js';

vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: 'https://api.example.test' }));
const invalidateLibraryCache = vi.hoisted(() => vi.fn(async () => {}));
const clearSignedInEmail = vi.hoisted(() => vi.fn());
const notifyLocalAuthTransition = vi.hoisted(() => vi.fn());
vi.mock('../library/cache.js', () => ({ invalidateLibraryCache }));
vi.mock('../signed-in-email.js', () => ({ clearSignedInEmail }));
vi.mock('../auth-transition.js', () => ({ notifyLocalAuthTransition }));

function setupBrowser(pathname = '/library', initialGen = 'gen-a', marker?: PendingSignOut) {
	const entries = new Map<string, string>();
	entries.set(AUTH_GENERATION_KEY, initialGen);
	if (marker) entries.set(PENDING_SIGN_OUT_KEY, JSON.stringify(marker));
	const setItem = vi.fn((key: string, value: string) => {
		entries.set(key, value);
	});
	const removeItem = vi.fn((key: string) => {
		entries.delete(key);
	});
	const getItem = vi.fn((key: string) => entries.get(key) ?? null);
	const replace = vi.fn();
	const win = Object.assign(new EventTarget(), {
		localStorage: { getItem, setItem, removeItem },
		location: { pathname, replace }
	});
	vi.stubGlobal('window', win);
	const fetchMock = vi.fn();
	vi.stubGlobal('fetch', fetchMock);
	const switchGen = (next: string, notify = true) => {
		entries.set(AUTH_GENERATION_KEY, next);
		if (notify) win.dispatchEvent(Object.assign(new Event('storage'), { key: AUTH_GENERATION_KEY }));
	};
	return { entries, getItem, setItem, removeItem, replace, fetchMock, switchGen };
}

afterEach(() => {
	vi.useRealTimers();
	vi.resetModules();
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
	invalidateLibraryCache.mockClear();
	clearSignedInEmail.mockClear();
	notifyLocalAuthTransition.mockClear();
});

describe('resumePendingSignOut', () => {
	it('does nothing with zero fetch or removeItem calls when no marker is stored', async () => {
		const { fetchMock, removeItem, replace } = setupBrowser('/library', 'gen-a');
		const { resumePendingSignOut } = await import('./resume-sign-out.js');
		expect(await resumePendingSignOut()).toBe(false);
		expect(fetchMock).not.toHaveBeenCalled();
		expect(removeItem).not.toHaveBeenCalled();
		expect(replace).not.toHaveBeenCalled();
	});

	it.each(['/v1/session/logout', '/v1/session/revoke-all'] as const)(
		'finishes %s after browser quit when session is still active and redirects member routes',
		async (path) => {
			const marker: PendingSignOut = { id: 'm1', path, from: 'gen-a', gen: 'gen-b' };
			const { entries, fetchMock, replace } = setupBrowser('/library', 'gen-a', marker);
			fetchMock.mockResolvedValueOnce(Response.json({ ok: true }, { status: 200 }));
			const { resumePendingSignOut } = await import('./resume-sign-out.js');
			expect(await resumePendingSignOut()).toBe(true);
			expect(fetchMock).toHaveBeenCalledOnce();
			expect(fetchMock.mock.calls[0]![0]).toBe(`https://api.example.test${path}`);
			expect(fetchMock.mock.calls[0]![1]).toMatchObject({
				method: 'POST',
				credentials: 'include',
				headers: {
					'x-nntune-page': '1',
					'x-nntune-session-binding': 'keeps-unsent'
				}
			});
			expect(fetchMock.mock.calls[0]![1]?.keepalive).toBeUndefined();
			expect(entries.has(PENDING_SIGN_OUT_KEY)).toBe(false);
			expect(entries.get(AUTH_GENERATION_KEY)).not.toBe('gen-a');
			expect(invalidateLibraryCache).toHaveBeenCalledOnce();
			expect(clearSignedInEmail).toHaveBeenCalledOnce();
			expect(notifyLocalAuthTransition).toHaveBeenCalledOnce();
			expect(replace).toHaveBeenCalledExactlyOnceWith('/login');
		}
	);

	it('finishes pending sign-out on public / without redirecting', async () => {
		const marker: PendingSignOut = { id: 'm2', path: '/v1/session/logout', from: 'gen-a', gen: 'gen-b' };
		const { entries, fetchMock, replace } = setupBrowser('/', 'gen-a', marker);
		fetchMock.mockResolvedValueOnce(Response.json({ ok: true }, { status: 200 }));
		const { resumePendingSignOut } = await import('./resume-sign-out.js');
		expect(await resumePendingSignOut()).toBe(true);
		expect(entries.has(PENDING_SIGN_OUT_KEY)).toBe(false);
		expect(replace).not.toHaveBeenCalled();
	});

	it('clears the marker and skips POST when a bound probe answers 401, and finishes on POST 401 when unbound without leftAt', async () => {
		const boundMarker: PendingSignOut = { id: 'm3', path: '/v1/session/logout', from: 'gen-a', gen: 'gen-b', binding: BINDING_A };
		const bound = setupBrowser('/library', 'gen-a', boundMarker);
		bound.fetchMock.mockResolvedValueOnce(new Response(null, { status: 401 }));
		const mod1 = await import('./resume-sign-out.js');
		expect(await mod1.resumePendingSignOut()).toBe(true);
		expect(bound.fetchMock).toHaveBeenCalledOnce();
		expect(bound.fetchMock.mock.calls[0]![0]).toBe('https://api.example.test/v1/me/likes/session');
		expect(bound.entries.has(PENDING_SIGN_OUT_KEY)).toBe(false);
		expect(bound.replace).toHaveBeenCalledExactlyOnceWith('/login');

		vi.resetModules();
		const unboundMarker: PendingSignOut = { id: 'm3b', path: '/v1/session/logout', from: 'gen-a', gen: 'gen-b' };
		const unbound = setupBrowser('/library', 'gen-a', unboundMarker);
		unbound.fetchMock.mockResolvedValueOnce(new Response(null, { status: 401 }));
		const mod2 = await import('./resume-sign-out.js');
		expect(await mod2.resumePendingSignOut()).toBe(true);
		expect(unbound.fetchMock).toHaveBeenCalledOnce();
		expect(unbound.fetchMock.mock.calls[0]![0]).toBe('https://api.example.test/v1/session/logout');
		expect(unbound.entries.has(PENDING_SIGN_OUT_KEY)).toBe(false);
		expect(unbound.replace).toHaveBeenCalledExactlyOnceWith('/login');
	});

	it('skips POST when a recent leftAt sign-out finishes during the settle window', async () => {
		vi.useFakeTimers();
		vi.setSystemTime(10_000);
		const marker: PendingSignOut = { id: 'm4', path: '/v1/session/logout', from: 'gen-a', gen: 'gen-b', leftAt: 9_900 };
		const { entries, fetchMock, replace } = setupBrowser('/library', 'gen-b', marker);
		fetchMock
			.mockResolvedValueOnce(Response.json({ ok: true }, { status: 200 }))
			.mockResolvedValueOnce(new Response(null, { status: 401 }));
		const { resumePendingSignOut } = await import('./resume-sign-out.js');
		const work = resumePendingSignOut();
		await vi.advanceTimersByTimeAsync(500);
		expect(await work).toBe(true);
		expect(fetchMock.mock.calls.map(([url]) => url)).toEqual([
			'https://api.example.test/v1/me/likes/session',
			'https://api.example.test/v1/me/likes/session'
		]);
		expect(entries.has(PENDING_SIGN_OUT_KEY)).toBe(false);
		expect(replace).toHaveBeenCalledExactlyOnceWith('/login');
	});

	it('offers a retry instead of replaying a dispatched sign-out when the session is still active', async () => {
		vi.useFakeTimers();
		vi.setSystemTime(40_000);
		const marker: PendingSignOut = {
			id: 'dispatched', path: '/v1/session/revoke-all', from: 'gen-a', gen: 'gen-b',
			leftAt: 10_000, dispatched: true
		};
		const { entries, fetchMock, replace } = setupBrowser('/library', 'gen-b', marker);
		fetchMock.mockResolvedValue(Response.json({ ok: true }));
		const { resumePendingSignOut } = await import('./resume-sign-out.js');
		expect(await resumePendingSignOut()).toBe(false);
		expect(fetchMock).toHaveBeenCalledOnce();
		expect(fetchMock.mock.calls[0]?.[1]).toMatchObject({ method: 'GET' });
		const { readToasts } = await import('./toasts.js');
		expect(readToasts()).toMatchObject([{ message: expect.stringContaining('still signed in') }]);
		expect(entries.has(PENDING_SIGN_OUT_KEY)).toBe(false);
		expect(replace).not.toHaveBeenCalled();
	});

	it('waits through a 3500 ms slow logout via polling without sending a duplicate POST', async () => {
		vi.useFakeTimers();
		vi.setSystemTime(10_000);
		const marker: PendingSignOut = { id: 'm4b', path: '/v1/session/logout', from: 'gen-a', gen: 'gen-b', leftAt: 10_000 };
		const { entries, fetchMock, replace } = setupBrowser('/library', 'gen-b', marker);
		fetchMock.mockImplementation(async () => (Date.now() < 13_500 ? Response.json({ ok: true }, { status: 200 }) : new Response(null, { status: 401 })));
		const { resumePendingSignOut } = await import('./resume-sign-out.js');
		const work = resumePendingSignOut();
		await vi.advanceTimersByTimeAsync(3_500);
		expect(await work).toBe(true);
		expect(fetchMock.mock.calls.every(([url]) => String(url).endsWith('/v1/me/likes/session'))).toBe(true);
		expect(entries.has(PENDING_SIGN_OUT_KEY)).toBe(false);
		expect(replace).toHaveBeenCalledExactlyOnceWith('/login');
	});

	it('sends one POST when a recent leftAt session is still 200 after the settle window', async () => {
		vi.useFakeTimers();
		vi.setSystemTime(10_000);
		const marker: PendingSignOut = { id: 'm5', path: '/v1/session/logout', from: 'gen-a', gen: 'gen-b', leftAt: 9_900 };
		const { entries, fetchMock, replace } = setupBrowser('/library', 'gen-b', marker);
		fetchMock.mockImplementation(async (url: string) =>
			Response.json({ ok: true }, { status: url.endsWith('/logout') ? 200 : 200 }));
		const { resumePendingSignOut } = await import('./resume-sign-out.js');
		const work = resumePendingSignOut();
		await vi.advanceTimersByTimeAsync(5_000);
		expect(await work).toBe(true);
		expect(fetchMock.mock.calls.filter(([url]) => String(url).endsWith('/v1/session/logout'))).toHaveLength(1);
		expect(entries.has(PENDING_SIGN_OUT_KEY)).toBe(false);
		expect(replace).toHaveBeenCalledExactlyOnceWith('/login');
	});

	it('leaves the marker untouched and sends zero requests when the originating tab still holds its live lock', async () => {
		const marker: PendingSignOut = { id: 'm-live', path: '/v1/session/logout', from: 'gen-a', gen: 'gen-b' };
		const { entries, fetchMock, replace } = setupBrowser('/library', 'gen-a', marker);
		vi.stubGlobal('navigator', {
			locks: {
				request: vi.fn(async (name: string, _opts: LockOptions, cb: (lock: Lock | null) => unknown) =>
					cb(name === 'nntune.signout.live.m-live' ? null : ({ name, mode: 'shared' } as Lock)))
			}
		});
		const { resumePendingSignOut } = await import('./resume-sign-out.js');
		expect(await resumePendingSignOut()).toBe(false);
		expect(fetchMock).not.toHaveBeenCalled();
		expect(entries.has(PENDING_SIGN_OUT_KEY)).toBe(true);
		expect(replace).not.toHaveBeenCalled();
	});

	it('awaits a slow in-flight SW logout status reply without issuing any fetch', async () => {
		vi.useFakeTimers();
		vi.setSystemTime(10_000);
		const marker: PendingSignOut = { id: 'm-sw', path: '/v1/session/logout', from: 'gen-a', gen: 'gen-b', leftAt: 9_950 };
		const { entries, fetchMock, replace } = setupBrowser('/library', 'gen-b', marker);
		const controller = {
			postMessage: vi.fn((data: { type: string; id: string }, ports?: MessagePort[]) => {
				if (data.type === 'status' && data.id === 'm-sw') {
					setTimeout(() => ports?.[0]?.postMessage({ ok: true }), 3_500);
				}
			})
		};
		vi.stubGlobal('navigator', { serviceWorker: { controller } });
		const { resumePendingSignOut } = await import('./resume-sign-out.js');
		const work = resumePendingSignOut();
		await vi.advanceTimersByTimeAsync(3_500);
		expect(await work).toBe(true);
		expect(fetchMock).not.toHaveBeenCalled();
		expect(entries.has(PENDING_SIGN_OUT_KEY)).toBe(false);
		expect(replace).toHaveBeenCalledExactlyOnceWith('/login');
	});

	it('keeps polling through a 3500 ms slow page-sent logout when SW reports ok false without handled', async () => {
		vi.useFakeTimers();
		vi.setSystemTime(10_000);
		const marker: PendingSignOut = { id: 'm-sw-cancelled', path: '/v1/session/logout', from: 'gen-a', gen: 'gen-b', leftAt: 10_000 };
		const { entries, fetchMock, replace } = setupBrowser('/library', 'gen-b', marker);
		const controller = {
			postMessage: vi.fn((data: { type: string; id: string }, ports?: MessagePort[]) => {
				if (data.type === 'status' && data.id === 'm-sw-cancelled') {
					ports?.[0]?.postMessage({ ok: false });
				}
			})
		};
		vi.stubGlobal('navigator', { serviceWorker: { controller } });
		fetchMock.mockImplementation(async () => (Date.now() < 13_500 ? Response.json({ ok: true }, { status: 200 }) : new Response(null, { status: 401 })));
		const { resumePendingSignOut } = await import('./resume-sign-out.js');
		const work = resumePendingSignOut();
		await vi.advanceTimersByTimeAsync(3_500);
		expect(await work).toBe(true);
		expect(fetchMock.mock.calls.every(([url]) => String(url).endsWith('/v1/me/likes/session'))).toBe(true);
		expect(entries.has(PENDING_SIGN_OUT_KEY)).toBe(false);
		expect(replace).toHaveBeenCalledExactlyOnceWith('/login');
	});

	it('skips the settle poll and runs recovery immediately when SW reports handled false', async () => {
		const marker: PendingSignOut = { id: 'm-sw-fail', path: '/v1/session/logout', from: 'gen-a', gen: 'gen-b', leftAt: Date.now() };
		const { entries, fetchMock, replace } = setupBrowser('/library', 'gen-b', marker);
		const controller = {
			postMessage: vi.fn((data: { type: string; id: string }, ports?: MessagePort[]) => {
				if (data.type === 'status' && data.id === 'm-sw-fail') {
					ports?.[0]?.postMessage({ ok: false, handled: true });
				}
			})
		};
		vi.stubGlobal('navigator', { serviceWorker: { controller } });
		fetchMock.mockResolvedValueOnce(Response.json({ ok: true }, { status: 200 }));
		const { resumePendingSignOut } = await import('./resume-sign-out.js');
		expect(await resumePendingSignOut()).toBe(true);
		expect(fetchMock.mock.calls.map(([url]) => url)).toEqual([
			'https://api.example.test/v1/session/logout'
		]);
		expect(entries.has(PENDING_SIGN_OUT_KEY)).toBe(false);
		expect(replace).toHaveBeenCalledExactlyOnceWith('/login');
	});

	it('clears the marker and sends zero POSTs if another account already signed in or signs in during settle', async () => {
		const stale: PendingSignOut = { id: 'm6', path: '/v1/session/logout', from: 'gen-a', gen: 'gen-b' };
		const first = setupBrowser('/library', 'gen-c', stale);
		const mod1 = await import('./resume-sign-out.js');
		expect(await mod1.resumePendingSignOut()).toBe(false);
		expect(first.fetchMock).not.toHaveBeenCalled();
		expect(first.entries.has(PENDING_SIGN_OUT_KEY)).toBe(false);

		vi.resetModules();
		vi.useFakeTimers();
		vi.setSystemTime(10_000);
		const live: PendingSignOut = { id: 'm7', path: '/v1/session/logout', from: 'gen-a', gen: 'gen-b', leftAt: 9_900 };
		const second = setupBrowser('/library', 'gen-b', live);
		second.fetchMock.mockResolvedValueOnce(Response.json({ ok: true }, { status: 200 }));
		const mod2 = await import('./resume-sign-out.js');
		const pending = mod2.resumePendingSignOut();
		await vi.advanceTimersByTimeAsync(200);
		second.switchGen('gen-replacement', true);
		expect(await pending).toBe(false);
		expect(second.fetchMock).toHaveBeenCalledOnce();
		expect(second.entries.has(PENDING_SIGN_OUT_KEY)).toBe(false);
		expect(second.replace).not.toHaveBeenCalled();
	});

	const BINDING_A = `${'A'.repeat(42)}A`;
	const BINDING_B = `${'B'.repeat(42)}A`;

	it('recovers a binding-tagged marker across a rotated generation when session_binding matches, and clears without logout on switch or fails closed on 500', async () => {
		const marker: PendingSignOut = { id: 'mb-1', path: '/v1/session/logout', from: 'gen-a', gen: 'gen-b', binding: BINDING_A };
		const match = setupBrowser('/library', 'gen-rotated', marker);
		match.fetchMock
			.mockResolvedValueOnce(Response.json({ session_binding: BINDING_A }, { status: 200 }))
			.mockResolvedValueOnce(Response.json({ ok: true }, { status: 200 }));
		const mod1 = await import('./resume-sign-out.js');
		expect(await mod1.resumePendingSignOut()).toBe(true);
		expect(match.fetchMock.mock.calls.map(([url]) => url)).toEqual([
			'https://api.example.test/v1/me/likes/session',
			'https://api.example.test/v1/session/logout'
		]);
		expect(match.entries.has(PENDING_SIGN_OUT_KEY)).toBe(false);
		expect(match.replace).toHaveBeenCalledExactlyOnceWith('/login');

		vi.resetModules();
		const switched = setupBrowser('/library', 'gen-rotated-b', marker);
		switched.fetchMock.mockResolvedValueOnce(Response.json({ session_binding: BINDING_B }, { status: 200 }));
		const mod2 = await import('./resume-sign-out.js');
		expect(await mod2.resumePendingSignOut()).toBe(false);
		expect(switched.fetchMock).toHaveBeenCalledOnce();
		expect(switched.entries.has(PENDING_SIGN_OUT_KEY)).toBe(false);
		expect(switched.replace).not.toHaveBeenCalled();

		vi.resetModules();
		const swSwitched = setupBrowser('/library', 'gen-rotated-sw', { ...marker, id: 'mb-sw', leftAt: Date.now() });
		vi.stubGlobal('navigator', {
			serviceWorker: {
				controller: {
					postMessage: vi.fn((_data: unknown, ports?: MessagePort[]) => {
						ports?.[0]?.postMessage({ ok: false, handled: true, switched: true });
					})
				}
			}
		});
		const mod3 = await import('./resume-sign-out.js');
		expect(await mod3.resumePendingSignOut()).toBe(false);
		expect(swSwitched.fetchMock).not.toHaveBeenCalled();
		expect(swSwitched.entries.has(PENDING_SIGN_OUT_KEY)).toBe(false);
		expect(swSwitched.replace).not.toHaveBeenCalled();

		vi.resetModules();
		const err500 = setupBrowser('/library', 'gen-rotated-500', { ...marker, id: 'mb-500' });
		err500.fetchMock.mockResolvedValueOnce(new Response(null, { status: 500 }));
		const mod4 = await import('./resume-sign-out.js');
		expect(await mod4.resumePendingSignOut()).toBe(false);
		expect(err500.fetchMock).toHaveBeenCalledOnce();
		expect(err500.entries.has(PENDING_SIGN_OUT_KEY)).toBe(true);
		expect(err500.replace).not.toHaveBeenCalled();
	});

	it('signs out an unbound no-leftAt marker directly even when likes/session would return 503', async () => {
		const marker: PendingSignOut = { id: 'mu-direct', path: '/v1/session/logout', from: 'gen-a', gen: 'gen-b' };
		const { entries, fetchMock, replace } = setupBrowser('/library', 'gen-a', marker);
		fetchMock.mockImplementation(async (url: string) =>
			String(url).endsWith('/v1/me/likes/session')
				? new Response(null, { status: 503 })
				: Response.json({ ok: true }, { status: 200 }));
		const { resumePendingSignOut } = await import('./resume-sign-out.js');
		expect(await resumePendingSignOut()).toBe(true);
		expect(fetchMock.mock.calls.map(([url]) => url)).toEqual(['https://api.example.test/v1/session/logout']);
		expect(entries.has(PENDING_SIGN_OUT_KEY)).toBe(false);
		expect(replace).toHaveBeenCalledExactlyOnceWith('/login');
	});

	it('waits for AUTH_LOCK before rejecting an unbound marker during an in-flight 401, and skips on 200 or 500', async () => {
		for (const outcome of ['401', '200', '500'] as const) {
			vi.resetModules();
			const marker: PendingSignOut = { id: `mu-lock-${outcome}`, path: '/v1/session/logout', from: 'gen-a', gen: 'gen-b' };
			const env = setupBrowser('/library', 'gen-rotated-mid', marker);
			let releaseLock!: () => void;
			let lockHeld = true;
			const lockWait = new Promise<void>((resolve) => (releaseLock = resolve));
			vi.stubGlobal('navigator', {
				locks: {
					request: vi.fn(async (name: string, optsOrCb: LockOptions | ((lock: Lock | null) => unknown), maybeCb?: (lock: Lock | null) => unknown) => {
						const opts = typeof optsOrCb === 'function' ? undefined : optsOrCb;
						const cb = typeof optsOrCb === 'function' ? optsOrCb : maybeCb!;
						if (name === 'nntune.auth.cookie-transition.v1' && !opts?.ifAvailable && lockHeld) {
							await lockWait;
						}
						return cb({ name, mode: opts?.mode ?? 'exclusive' } as Lock);
					})
				}
			});
			env.fetchMock.mockResolvedValue(Response.json({ ok: true }, { status: 200 }));
			const { resumePendingSignOut } = await import('./resume-sign-out.js');
			const work = resumePendingSignOut();
			await Promise.resolve();
			expect(env.entries.has(PENDING_SIGN_OUT_KEY)).toBe(true);
			if (outcome === '401') {
				env.entries.set(AUTH_GENERATION_KEY, 'gen-after-401');
				env.entries.set(PENDING_SIGN_OUT_KEY, JSON.stringify({ ...marker, from: 'gen-after-401', gen: 'gen-after-401' }));
			} else if (outcome === '200') {
				env.entries.delete(PENDING_SIGN_OUT_KEY);
			} else {
				env.entries.set(AUTH_GENERATION_KEY, 'gen-after-500');
			}
			lockHeld = false;
			releaseLock();
			const done = await work;
			expect(done).toBe(outcome === '401');
			expect(env.fetchMock).toHaveBeenCalledTimes(outcome === '401' ? 1 : 0);
			expect(env.entries.has(PENDING_SIGN_OUT_KEY)).toBe(false);
			if (outcome === '401') expect(env.replace).toHaveBeenCalledExactlyOnceWith('/login');
			else expect(env.replace).not.toHaveBeenCalled();
		}
	});

	it('recovers an unbound leftAt marker after a 401 rotation interrupts the settle poll', async () => {
		vi.useFakeTimers();
		vi.setSystemTime(10_000);
		const marker: PendingSignOut = { id: 'mu-settle-401', path: '/v1/session/logout', from: 'gen-a', gen: 'gen-b', leftAt: 9_900 };
		const { entries, fetchMock, replace, switchGen } = setupBrowser('/library', 'gen-b', marker);
		fetchMock.mockImplementation(async (url: string) =>
			Response.json({ ok: true }, { status: url.endsWith('/logout') ? 200 : 200 }));
		const { resumePendingSignOut } = await import('./resume-sign-out.js');
		const work = resumePendingSignOut();
		await vi.advanceTimersByTimeAsync(200);
		entries.set(PENDING_SIGN_OUT_KEY, JSON.stringify({ ...marker, from: 'gen-after-401', gen: 'gen-after-401' }));
		switchGen('gen-after-401', true);
		expect(await work).toBe(true);
		expect(fetchMock.mock.calls.filter(([url]) => String(url).endsWith('/v1/session/logout'))).toHaveLength(1);
		expect(entries.has(PENDING_SIGN_OUT_KEY)).toBe(false);
		expect(replace).toHaveBeenCalledExactlyOnceWith('/login');
	});

	it('prevents cross-tab storage-event retry ping-pong after a 500 logout failure while allowing a fresh load retry', async () => {
		const marker: PendingSignOut = { id: 'm-pingpong', path: '/v1/session/logout', from: 'gen-a', gen: 'gen-b', binding: BINDING_A, leftAt: Date.now() };
		const tab2 = setupBrowser('/library', 'gen-b', marker);
		const controller = {
			postMessage: vi.fn((_data: unknown, ports?: MessagePort[]) => {
				ports?.[0]?.postMessage({ ok: false, handled: true });
			})
		};
		vi.stubGlobal('navigator', { serviceWorker: { controller } });
		tab2.fetchMock
			.mockResolvedValueOnce(Response.json({ session_binding: BINDING_A }, { status: 200 }))
			.mockResolvedValueOnce(new Response(null, { status: 500 }));
		const modTab2 = await import('./resume-sign-out.js');
		expect(await modTab2.resumePendingSignOut({ fromStorage: true })).toBe(false);
		expect(tab2.entries.has(PENDING_SIGN_OUT_KEY)).toBe(true);
		const genAfterTab2 = tab2.entries.get(AUTH_GENERATION_KEY);
		expect(genAfterTab2).not.toBe('gen-b');

		// Simulate Tab 3 sharing the same localStorage reacting to storage events.
		vi.resetModules();
		const tab3Fetch = vi.fn();
		vi.stubGlobal('fetch', tab3Fetch);
		const modTab3 = await import('./resume-sign-out.js');
		expect(await modTab3.resumePendingSignOut({ fromStorage: true })).toBe(false);
		expect(tab3Fetch).not.toHaveBeenCalled();
		expect(tab2.entries.get(AUTH_GENERATION_KEY)).toBe(genAfterTab2);

		// A fresh page load retries once the endpoint recovers and clears both keys.
		vi.resetModules();
		const loadFetch = vi.fn()
			.mockResolvedValueOnce(Response.json({ session_binding: BINDING_A }, { status: 200 }))
			.mockResolvedValueOnce(Response.json({ ok: true }, { status: 200 }));
		vi.stubGlobal('fetch', loadFetch);
		const modLoad = await import('./resume-sign-out.js');
		expect(await modLoad.resumePendingSignOut()).toBe(true);
		expect(tab2.entries.has(PENDING_SIGN_OUT_KEY)).toBe(false);
		expect(tab2.entries.has('nntune.auth.pending-signout.retry.v1')).toBe(false);
		expect(tab2.replace).toHaveBeenCalledExactlyOnceWith('/login');
	});
});
