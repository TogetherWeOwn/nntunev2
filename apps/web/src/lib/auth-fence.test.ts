import { afterEach, expect, it, vi } from 'vitest';
import { API_REQUEST_TIMEOUT_MS, ApiClient, holdOwner } from './api/client.js';
import { AUTH_GENERATION_KEY, AUTH_LOCK, captureAuthFence, currentListener, subscribeAuthFenceInvalidation } from './auth-fence.js';
import { createBrowserPlaybackGrant } from './player/browserPlaybackGrant.js';
import { createPlayerController } from './player/controller.svelte.js';
import { createQueue } from './player/queue.js';
import type { QueuedPlaySource } from './player/queueController.js';
const denied = () => new DOMException('Denied', 'SecurityError');
const full = () => new DOMException('Storage full', 'QuotaExceededError');
const fail = (error: () => Error) => () => { throw error(); };
const exclusive = expect.objectContaining({ name: AUTH_LOCK, mode: 'exclusive' });
const ok = () => Response.json({});
function setup() {
	const entries: Record<string, string> = Object.create(null);
	const write = (key: string, value: string) => void Reflect.set(entries, key, value);
	const remove = (key: string) => void Reflect.deleteProperty(entries, key);
	const setItem = vi.fn(write), removeItem = vi.fn(remove);
	vi.stubGlobal('window', Object.assign(new EventTarget(), {
		localStorage: Object.assign(entries, { setItem, removeItem, getItem: (key: string) => entries[key] ?? null })
	}));
	const names = new Set<string>();
	vi.stubGlobal('caches', { keys: async () => [...names], open: async (name: string) => names.add(name), delete: async (name: string) => names.delete(name) });
	const send = vi.fn(async () => ok());
	return { read: () => entries[AUTH_GENERATION_KEY] ?? null, setItem, removeItem, write, remove, send, api: new ApiClient({ baseUrl: '', fetchFn: send }) };
}
async function startWriter(lockDenied = false) {
	vi.resetModules();
	const { ApiClient: WriterClient } = await import('./api/client.js');
	const started = Promise.withResolvers<void>(), response = Promise.withResolvers<Response>();
	if (lockDenied) vi.spyOn(navigator.locks, 'request').mockRejectedValueOnce(denied());
	const client = new WriterClient({ baseUrl: '', fetchFn: () => { started.resolve(); return response.promise; } });
	const result = client.post('/v1/auth/passkey/login/finish', {});
	await Promise.race([started.promise, result]);
	return () => { response.resolve(ok()); return result; };
}
afterEach(() => { vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });
it('shares the read lock, queues logout and recovers after storage errors', async () => {
	const { read, setItem, write, api, send } = setup();
	setItem.mockImplementationOnce(fail(denied));
	expect(await captureAuthFence()).toBeUndefined();
	setItem.mockClear();
	const [first, second] = await Promise.all([captureAuthFence(), captureAuthFence()]);
	const initial = read();
	expect(setItem).toHaveBeenCalledExactlyOnceWith(AUTH_GENERATION_KEY, initial);
	let logout: Promise<void> | undefined;
	const shared = await first!.run(async () => {
		expect(await second!.run(() => true)).toBe(true);
		setItem.mockImplementation(fail(full));
		logout = api.logout();
		expect((await navigator.locks.query()).pending).toContainEqual(exclusive);
		expect(send).not.toHaveBeenCalled();
		return !first!.isCurrent();
	});
	await logout;
	expect(shared).toBe(true);
	expect(send).toHaveBeenCalledTimes(1);
	expect(read()).toBeNull();
	setItem.mockImplementation(write);
	expect(await (await captureAuthFence())?.run(() => true)).toBe(true);
	expect(read()).not.toBe(initial);
	expect(await first!.run(() => true)).toBeUndefined();
});
it.each([['once', 1, 1], ['every time', Infinity, 0]])('starts a write at most once when the caches are listed too late %s', async (_, late, runs) => {
	setup();
	const owner = (await captureAuthFence())!, list = caches.keys.bind(caches), write = vi.fn(async () => 'saved');
	vi.spyOn(caches, 'keys').mockImplementation(async () => {
		if (late-- > 0) await new Promise((resolve) => setTimeout(resolve, 700));
		return list();
	});
	const sent = await holdOwner(owner, write);
	expect(await sent?.reply).toBe(runs ? 'saved' : undefined);
	expect(write).toHaveBeenCalledTimes(runs);
	expect(owner.isCurrent()).toBe(true);
});
it('never starts a write again after it failed, and none for an account that left while the caches were listed', async () => {
	const { write: store } = setup();
	const owner = (await captureAuthFence())!, lost = vi.fn(async () => { throw new Error('lost'); });
	const sent = await holdOwner(owner, lost);
	await expect(sent?.reply).rejects.toThrow('lost');
	expect(lost).toHaveBeenCalledOnce();
	const listed = Promise.withResolvers<string[]>(), write = vi.fn();
	vi.spyOn(caches, 'keys').mockReturnValueOnce(listed.promise);
	const pending = holdOwner(owner, write);
	store(AUTH_GENERATION_KEY, 'next-account');
	listed.resolve([]);
	expect(await pending).toBeUndefined();
	expect(write).not.toHaveBeenCalled();
});
it.each([['in time', 0], ['late', 700]])('lets go of an account once the caches tell, even %s, that another sign-in is under way', async (_, wait) => {
	setup();
	const owner = (await captureAuthFence())!, write = vi.fn(), list = caches.keys.bind(caches);
	await caches.open('nntune.auth.pending.v1.unlocked.other');
	vi.spyOn(caches, 'keys').mockImplementation(async () => {
		if (wait) await new Promise((resolve) => setTimeout(resolve, wait));
		return list();
	});
	expect(await owner.run(write)).toBeUndefined();
	await vi.waitFor(() => expect(owner.signal.aborted).toBe(true));
	expect(owner.isCurrent()).toBe(false);
	expect(await captureAuthFence()).toBeUndefined();
	expect(write).not.toHaveBeenCalled();
});
it('keeps the next account when the caches tell late about the sign-in that began it', async () => {
	const { write: store } = setup();
	const owner = (await captureAuthFence())!, listed = Promise.withResolvers<string[]>();
	vi.spyOn(caches, 'keys').mockReturnValueOnce(listed.promise);
	expect(await owner.run(() => true)).toBeUndefined();
	store(AUTH_GENERATION_KEY, 'next-account');
	const next = (await captureAuthFence())!;
	listed.resolve(['nntune.auth.pending.v1.other']);
	await listed.promise;
	expect(await next.run(() => true)).toBe(true);
	expect(next.signal.aborted).toBe(false);
});
/** A sign-in in another tab whose storage took nothing, so only the caches know of it. */
async function signInUnstored({ setItem, removeItem, write, remove }: ReturnType<typeof setup>) {
	setItem.mockImplementation(fail(full));
	removeItem.mockImplementation(fail(full));
	await (await startWriter())();
	expect(await caches.keys()).toEqual([expect.stringMatching(/^nntune\.auth\.pending\.v1\.[\w-]{36}$/)]);
	return () => { setItem.mockImplementation(write); removeItem.mockImplementation(remove); };
}
async function otherTab() {
	vi.resetModules();
	return import('./auth-fence.js');
}
it.each(['this tab', 'another tab'])('knows the account again once storage works after a sign-in it refused, found by %s', async (finder) => {
	const browser = setup(), before = (await captureAuthFence())!, heard = vi.fn();
	const repaired = await signInUnstored(browser);
	expect(await captureAuthFence()).toBeUndefined();
	expect(await caches.keys()).toHaveLength(1);
	repaired();
	subscribeAuthFenceInvalidation(heard, signal());
	const tab = finder === 'this tab' ? { captureAuthFence } : await otherTab();
	const next = (await tab.captureAuthFence())!;
	expect(await next.run(() => true)).toBe(true);
	expect(next.generation).not.toBe(before.generation);
	expect(await caches.keys()).toEqual([]);
	expect(await before.run(() => true)).toBeUndefined();
	expect(before.isCurrent()).toBe(false);
	expect(heard).toHaveBeenCalledTimes(finder === 'this tab' ? 1 : 0);
	expect((await captureAuthFence())?.generation).toBe(next.generation);
});
it('knows the account again when storage took only the sign of a sign-in, and nothing before or after', async () => {
	const { setItem, removeItem, write, remove, read } = setup();
	write(AUTH_GENERATION_KEY, 'before');
	setItem.mockImplementation((key, value) => { if (key === AUTH_GENERATION_KEY) throw full(); write(key, value); });
	removeItem.mockImplementation(fail(full));
	await (await startWriter())();
	expect(Object.keys(window.localStorage)).toContainEqual(expect.stringMatching(/^nntune\.auth\.pending\./));
	expect(await captureAuthFence()).toBeUndefined();
	setItem.mockImplementation(write);
	removeItem.mockImplementation(remove);
	expect((await captureAuthFence())?.generation).toBe(read());
	expect(read()).not.toBe('before');
	expect(Object.keys(window.localStorage)).not.toContainEqual(expect.stringMatching(/^nntune\.auth\.pending\./));
});
it('ends the session of a tab that never heard of the refused sign-in, also once its sign is gone', async () => {
	const browser = setup(), stale = (await captureAuthFence())!, write = vi.fn();
	(await signInUnstored(browser))();
	expect(stale.isCurrent()).toBe(true);
	expect(await (await otherTab()).captureAuthFence()).toBeDefined();
	expect(await caches.keys()).toEqual([]);
	expect(stale.isCurrent()).toBe(false);
	expect(await holdOwner(stale, write)).toBeUndefined();
	expect(write).not.toHaveBeenCalled();
});
it('leaves the sign of a refused sign-in alone while storage only seems to work, for a read-only look and during the next sign-in', async () => {
	const browser = setup();
	browser.write(AUTH_GENERATION_KEY, 'before');
	const repaired = await signInUnstored(browser);
	browser.setItem.mockImplementation(() => {});
	expect(await captureAuthFence()).toBeUndefined();
	repaired();
	expect(await captureAuthFence({ readOnly: true })).toBeUndefined();
	expect(browser.read()).toBe('before');
	const finish = await startWriter(), during = browser.read(), waiting = captureAuthFence();
	await new Promise((resolve) => setTimeout(resolve, 50));
	expect(browser.read()).toBe(during);
	expect(await caches.keys()).toHaveLength(1);
	await finish();
	await waiting;
	expect((await captureAuthFence())?.isCurrent()).toBe(true);
	expect(await caches.keys()).toEqual([]);
});
it.each(['is refused', 'never ends'])('changes the generation once when removing the sign of a refused sign-in %s', async (what) => {
	const browser = setup();
	(await signInUnstored(browser))();
	const remove = vi.spyOn(caches, 'delete').mockImplementation(() => what === 'is refused' ? Promise.reject(denied()) : new Promise(() => {}));
	expect(await captureAuthFence()).toBeUndefined();
	const replaced = browser.read();
	expect(await captureAuthFence()).toBeUndefined();
	expect(browser.read()).toBe(replaced);
	expect((await navigator.locks.query()).held).toEqual([]);
	remove.mockRestore();
	expect((await captureAuthFence())?.generation).toBe(replaced);
});
it('knows the listener at a press before any session is captured, and after a missed switch', async () => {
	const { write } = setup();
	const first = currentListener();
	expect(await captureAuthFence()).toBeDefined();
	expect(first.isCurrent()).toBe(true);

	write(AUTH_GENERATION_KEY, 'second listener');
	const second = currentListener();
	expect([first.isCurrent(), second.isCurrent()]).toEqual([false, true]);
	await navigator.locks.request(AUTH_LOCK, () => write(AUTH_GENERATION_KEY, 'third listener'));
	expect(second.isCurrent()).toBe(false);
});
it('gives a press made during a sign-in to the listener it signs in, and to no later one', async () => {
	const { write } = setup();
	write(AUTH_GENERATION_KEY, 'earlier listener');
	const finish = await startWriter(), pressed = currentListener();
	await finish();
	await navigator.locks.request(AUTH_LOCK, () => expect(pressed.isCurrent()).toBe(true));
	await (await startWriter())();
	expect(pressed.isCurrent()).toBe(false);
});
it.each([null, '', 'established'])('captures read-only only with an established generation (%s)', async (id) => {
	const { setItem, removeItem, write } = setup();
	if (id !== null) write(AUTH_GENERATION_KEY, id);
	expect((await captureAuthFence({ readOnly: true }))?.generation).toBe(id || undefined);
	expect(setItem).not.toHaveBeenCalled();
	expect(removeItem).not.toHaveBeenCalled();
});

it.each(['sign-out', 'cross-tab account switch', 'missed storage event'])('retires bound requests and refuses late results after %s', async (transition) => {
	const { api, write } = setup();
	const owner = (await captureAuthFence())!;
	expect(await captureAuthFence()).toBe(owner);
	const path = '/v1/me/taste/session';
	const binding = 'A'.repeat(43);
	const late = Promise.withResolvers<Response>();
	const fetchFn = vi.fn<typeof fetch>().mockResolvedValueOnce(Response.json({ session_binding: binding }))
		.mockReturnValueOnce(late.promise);
	const page = new AbortController();
	const client = new ApiClient({ baseUrl: '', fetchFn, signal: page.signal, session: { owner, binding } });

	expect(() => client.setToken('synthetic')).toThrow('Account requests use the browser session');
	await expect(client.get(path, { Authorization: 'Bearer synthetic' })).rejects.toThrow('Account requests use the browser session');
	expect(fetchFn).not.toHaveBeenCalled();
	await expect(client.get(path)).resolves.toEqual({ session_binding: binding });
	const pending = client.get(path).catch((error: unknown) => error);
	const request = fetchFn.mock.calls[1][1];
	expect(request).toMatchObject({
		credentials: 'include', cache: 'no-store', redirect: 'error',
		headers: { 'x-nntune-session-binding': binding }
	});

	if (transition === 'sign-out') await api.logout();
	else {
		write(AUTH_GENERATION_KEY, 'next-account');
		if (transition === 'cross-tab account switch') {
			window.dispatchEvent(Object.assign(new Event('storage'), { key: AUTH_GENERATION_KEY }));
		} else {
			await expect(client.get(path)).rejects.toMatchObject({ name: 'AbortError' });
			expect(request?.signal?.aborted).toBe(false);
			expect(await captureAuthFence()).not.toBe(owner);
		}
	}
	expect(request?.signal?.aborted).toBe(true);
	expect(page.signal.aborted).toBe(false);
	late.resolve(Response.json({ session_binding: binding }));
	expect(await pending).toMatchObject({ name: 'AbortError' });
	await expect(client.get(path)).rejects.toMatchObject({ name: 'AbortError' });
	expect(fetchFn).toHaveBeenCalledTimes(2);

	if (transition !== 'sign-out') {
		const next = (await captureAuthFence())!;
		const nextBinding = 'E'.repeat(43);
		fetchFn.mockResolvedValueOnce(Response.json({ session_binding: nextBinding }));
		const replacement = new ApiClient({ baseUrl: '', fetchFn, session: { owner: next, binding: nextBinding } });
		await expect(replacement.get(path)).resolves.toEqual({ session_binding: nextBinding });
		expect(fetchFn.mock.calls[2][1]?.headers).toMatchObject({ 'x-nntune-session-binding': nextBinding });
	}
});
it('does not dispatch logout queued behind a second tab signing in', async () => {
	const { api, send } = setup();
	const finishSignIn = await startWriter();
	const logout = api.logout().catch((error: unknown) => error);
	expect((await navigator.locks.query().finally(finishSignIn)).pending).toContainEqual(exclusive);
	expect(await logout).toMatchObject({ code: 'conflict' });
	expect(send).not.toHaveBeenCalled();
});
it.each(['local', 'cache'])('withholds receipts on %s read denial, not logout', async (store) => {
	const { send, api } = setup();
	const before = (await captureAuthFence())!;
	if (store === 'local') Object.defineProperty(window, 'localStorage', { get: fail(denied) });
	else vi.spyOn(caches, 'keys').mockRejectedValue(denied());
	expect(await before.run(() => true)).toBeUndefined();
	expect(await captureAuthFence()).toBeUndefined();
	await api.logout();
	expect(send).toHaveBeenCalledTimes(1);
});
it.each(['local', 'cache', 'lock retry'])('withholds cross-tab receipts via %s', async (guard) => {
	const { setItem, write } = setup();
	if (guard !== 'local') setItem.mockImplementation(fail(full));
	if (guard === 'lock retry') vi.spyOn(caches, 'open').mockRejectedValue(full());
	const first = await startWriter(true);
	try {
		expect(await caches.keys()).toHaveLength(guard === 'cache' ? 1 : 0);
		setItem.mockImplementation(write);
		expect(await captureAuthFence()).toBeUndefined();
		if (guard !== 'lock retry') {
			await (await startWriter(true))();
			expect(await captureAuthFence()).toBeUndefined();
		}
	} finally { await first(); }
	expect((await captureAuthFence())?.isCurrent()).toBe(true);
});
it.each([true, false])('guards locked writes on generation failure (recovers: %s)', async (recovers) => {
	const { setItem, write, removeItem, remove } = setup();
	const before = (await captureAuthFence())!;
	setItem.mockImplementation(fail(denied));
	removeItem.mockImplementation(fail(denied));
	const writer = await startWriter();
	setItem.mockImplementation(recovers ? write : fail(denied));
	removeItem.mockImplementation(recovers ? remove : fail(denied));
	await writer();
	expect(await before.run(() => true)).toBeUndefined();
	expect((await captureAuthFence())?.isCurrent()).toBe(recovers ? true : undefined);
});
it.each(['open', 'delete'] as const)('does not wait beyond the auth deadline for cache %s', async (op) => {
	const { setItem, api, send } = setup();
	vi.useFakeTimers();
	vi.spyOn(navigator.locks, 'request').mockRejectedValueOnce(denied());
	setItem.mockImplementation(fail(full));
	const ready = Promise.withResolvers<void>();
	const open = caches.open.bind(caches), remove = caches.delete.bind(caches);
	if (op === 'open') vi.spyOn(caches, 'open').mockImplementation((key) => ready.promise.then(() => open(key)));
	else vi.spyOn(caches, 'delete').mockImplementation((key) => ready.promise.then(() => remove(key)));
	const logout = api.logout().catch((error: unknown) => error);
	try {
		await vi.advanceTimersByTimeAsync(API_REQUEST_TIMEOUT_MS);
		expect(await logout).toEqual(op === 'open' ? expect.objectContaining({ code: 'request_timeout' }) : undefined);
		expect(caches[op]).toHaveBeenCalledOnce();
	} finally { ready.resolve(); await vi.advanceTimersByTimeAsync(0); }
	expect(send).toHaveBeenCalledTimes(op === 'open' ? 0 : 1);
	expect(await caches.keys()).toHaveLength(0);
});
it.each(['', '?source=settings'])('fences sign-in and does not retry after dispatch (%s)', async (suffix) => {
	const { api, send } = setup();
	send.mockImplementationOnce(async () => {
		expect((await navigator.locks.query()).held).toContainEqual(exclusive);
		throw new Error('network');
	});
	await expect(api.post(`/v1/auth/magic/finish${suffix}`, {})).rejects.toThrow('network');
	expect(send).toHaveBeenCalledTimes(1);
});
it.each(['busy', 'changed', 'missing', 'unchanged', 'cancelled'])('checks revocation at admission (%s)', async (state) => {
	const { api, send, read, write, remove } = setup();
	const unlock = Promise.withResolvers<void>(), confirmed = Promise.withResolvers<void>();
	let writer: Promise<void> | undefined;
	const result = api.revokeAllSessions(() => {
		expect(read()).toBeTruthy();
		if (state === 'busy') writer = navigator.locks.request(AUTH_LOCK, () => unlock.promise);
		if (state === 'changed') write(AUTH_GENERATION_KEY, 'new-generation');
		if (state === 'missing') remove(AUTH_GENERATION_KEY);
		confirmed.resolve();
		return state !== 'cancelled';
	}).catch((error: unknown) => error);
	try {
		if (state === 'busy') {
			await Promise.race([confirmed.promise, result]);
			expect((await navigator.locks.query()).pending).not.toContainEqual(exclusive);
		}
		expect(await result).toEqual(state === 'cancelled' ? undefined :
			state === 'unchanged' ? {} : expect.objectContaining({ code: 'conflict' }));
		expect(send).toHaveBeenCalledTimes(state === 'unchanged' ? 1 : 0);
	} finally { unlock.resolve(); await Promise.all([writer, result]); }
});
it.each([0, 1])('releases the shared lock when cache enumeration %i stalls', async (check) => {
	const { api, send } = setup();
	vi.useFakeTimers();
	const keys = vi.spyOn(caches, 'keys');
	if (check) keys.mockResolvedValueOnce([]);
	const started = Promise.withResolvers<void>(), unblock = Promise.withResolvers<string[]>();
	keys.mockImplementationOnce(() => { started.resolve(); return unblock.promise; });
	const receipt = captureAuthFence();
	await started.promise;
	const logout = api.logout().catch((error: unknown) => error);
	try {
		await vi.advanceTimersByTimeAsync(API_REQUEST_TIMEOUT_MS);
		expect(await logout).toBeUndefined();
		expect(await receipt).toBeUndefined();
		expect(send).toHaveBeenCalledTimes(1);
	} finally { unblock.resolve([]); await receipt; }
});

const playbackBinding = 'A'.repeat(43);
const signal = () => new AbortController().signal;
const candidate = { trackId: 'next' };

it('only a matching owner, track and continuation can publish an uncredentialed media locator', async () => {
	setup();
	const prepare = vi.fn(async (req: { sessionBinding: string; playbackSessionId: string; trackId: string }) =>
		({ data: { ...req, playId: 'play-7', durationMs: 120_000 } }));
	const scope = createBrowserPlaybackGrant((await captureAuthFence())!, playbackBinding, prepare);
	const publish = vi.fn<(_source: QueuedPlaySource, _duration: number) => void>();
	for (const bad of [{ trackId: 'old' }, { playbackSessionId: 'another-tab' }, { sessionBinding: 'B'.repeat(42) + 'A' },
		{ durationMs: 0 }, { durationMs: 1.5 }, { playId: 'different' }, { playId: '../escape' }]) {
		prepare.mockImplementationOnce(async (req) => ({ data: { ...req, playId: 'play-7', durationMs: 120_000, ...bad } }));
		expect(await scope.open({ ...candidate, playId: 'play-7' }, signal(), () => true, publish)).toBe(false);
	}
	expect(await scope.open({ ...candidate, playId: 'play-7' }, signal(), () => true, publish)).toBe(true);
	expect(prepare).toHaveBeenLastCalledWith(expect.objectContaining({ ...candidate, playId: 'play-7' }), expect.any(AbortSignal));
	expect(publish).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
		streamUrl: `/v1/plays/media/next/${scope.playbackSessionId}/play-7`
	}), 120_000);
	expect(publish.mock.calls[0][0].isCurrent()).toBe(true);
	scope.dispose();
	expect(publish.mock.calls[0][0].isCurrent()).toBe(false);
});

it.each(['accepted', 'disabled', 'denied', 'superseded', 'cancelled', 'account switch', 'reset'] as const)('%s respects the live player and queue receipts', async (reason) => {
	const { api } = setup();
	const owner = (await captureAuthFence())!;
	const initial = createQueue(['current', 'next'].map((id) => ({ id, title: id, artist: '', streamUrl: `/${id}` })));
	const flush = vi.fn(async () => {});
	const player = createPlayerController(initial, { flush });
	const audio = Object.assign(new EventTarget(), { paused: false, ended: false, error: null,
		getAttribute: () => '/current', pause: vi.fn() });
	player.media.attach(audio as unknown as HTMLAudioElement);
	const publish = vi.fn((source: QueuedPlaySource) => { void player.media.playSelected(initial, 1, source); });
	const started = Promise.withResolvers<AbortSignal>();
	const finish = Promise.withResolvers<void>();
	const prepare = vi.fn(async (req: { sessionBinding: string; playbackSessionId: string; trackId: string }, transportSignal: AbortSignal) => {
		started.resolve(transportSignal);
		await finish.promise;
		return reason === 'denied' ? undefined : { data: { ...req, playId: 'play-7', durationMs: 120_000 } };
	});
	const scope = createBrowserPlaybackGrant(owner, playbackBinding, reason === 'disabled' ? undefined : prepare);
	const attempt = new AbortController();
	try {
		const revision = player.queue.revision;
		const opening = scope.open(candidate, attempt.signal, () => player.queue.isCurrent(revision), publish);
		if (reason !== 'disabled') {
			const transportSignal = await started.promise;
			if (reason === 'superseded') player.queue.revoke();
			if (reason === 'cancelled') attempt.abort();
			if (reason === 'account switch') {
				await api.logout();
				player.purgeAtAuthBoundary();
				const replacement = createBrowserPlaybackGrant((await captureAuthFence())!, 'B'.repeat(42) + 'A', prepare);
				expect(replacement.playbackSessionId).not.toBe(scope.playbackSessionId);
			}
			if (reason === 'reset') scope.dispose();
			expect(transportSignal.aborted).toBe(['cancelled', 'account switch', 'reset'].includes(reason));
		}
		finish.resolve();
		const accepted = reason === 'accepted';
		expect(await opening).toBe(accepted);
		expect(publish).toHaveBeenCalledTimes(Number(accepted));
		expect(flush).toHaveBeenCalledTimes(Number(accepted));
		if (accepted) return;
		if (reason === 'account switch') {
			expect(player.queue.snapshot).toEqual(createQueue([]));
			expect(player.media.audio).toBeUndefined();
			expect(audio.pause).toHaveBeenCalledOnce();
		} else {
			expect(player.queue.snapshot).toBe(initial);
			expect(player.media.audio).toBe(audio);
			expect(audio.pause).not.toHaveBeenCalled();
		}
	} finally { player.destroy(); scope.dispose(); }
});
