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
			fetchMock
				.mockResolvedValueOnce(Response.json({ session_binding: 'x' }, { status: 200 }))
				.mockResolvedValueOnce(Response.json({ ok: true }, { status: 200 }));
			const { resumePendingSignOut } = await import('./resume-sign-out.js');
			expect(await resumePendingSignOut()).toBe(true);
			expect(fetchMock).toHaveBeenCalledTimes(2);
			expect(fetchMock.mock.calls[0]![0]).toBe('https://api.example.test/v1/me/likes/session');
			expect(fetchMock.mock.calls[1]![0]).toBe(`https://api.example.test${path}`);
			expect(fetchMock.mock.calls[1]![1]).toMatchObject({
				method: 'POST',
				credentials: 'include',
				headers: {
					'x-nntune-page': '1',
					'x-nntune-session-binding': 'keeps-unsent'
				}
			});
			expect(fetchMock.mock.calls[1]![1]?.keepalive).toBeUndefined();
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
		fetchMock
			.mockResolvedValueOnce(Response.json({ ok: true }, { status: 200 }))
			.mockResolvedValueOnce(Response.json({ ok: true }, { status: 200 }));
		const { resumePendingSignOut } = await import('./resume-sign-out.js');
		expect(await resumePendingSignOut()).toBe(true);
		expect(entries.has(PENDING_SIGN_OUT_KEY)).toBe(false);
		expect(replace).not.toHaveBeenCalled();
	});

	it('clears the marker and skips POST when the server already answers 401', async () => {
		const marker: PendingSignOut = { id: 'm3', path: '/v1/session/logout', from: 'gen-a', gen: 'gen-b' };
		const { entries, fetchMock, replace } = setupBrowser('/library', 'gen-a', marker);
		fetchMock.mockResolvedValueOnce(new Response(null, { status: 401 }));
		const { resumePendingSignOut } = await import('./resume-sign-out.js');
		expect(await resumePendingSignOut()).toBe(true);
		expect(fetchMock).toHaveBeenCalledOnce();
		expect(entries.has(PENDING_SIGN_OUT_KEY)).toBe(false);
		expect(replace).toHaveBeenCalledExactlyOnceWith('/login');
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
		fetchMock
			.mockResolvedValueOnce(Response.json({ ok: true }, { status: 200 }))
			.mockResolvedValueOnce(Response.json({ ok: true }, { status: 200 }));
		const { resumePendingSignOut } = await import('./resume-sign-out.js');
		expect(await resumePendingSignOut()).toBe(true);
		expect(fetchMock.mock.calls.map(([url]) => url)).toEqual([
			'https://api.example.test/v1/me/likes/session',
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
});
