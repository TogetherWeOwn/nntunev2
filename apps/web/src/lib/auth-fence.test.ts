import { afterEach, describe, expect, it, vi } from 'vitest';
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
async function signInUnstored({ setItem, removeItem, write, remove }: ReturnType<typeof setup>, also?: 'also') {
	const left = also ? await caches.keys() : [];
	setItem.mockImplementation(fail(full));
	removeItem.mockImplementation(fail(full));
	await (await startWriter())();
	expect(await caches.keys()).toEqual([...left, expect.stringMatching(/^nntune\.auth\.pending\.v1\.[\w-]{36}$/)]);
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
it('gives a press made during a sign-in to nobody, also once that is over, and tells that one was under way', async () => {
	const { write } = setup();
	write(AUTH_GENERATION_KEY, 'earlier listener');
	const finish = await startWriter(), pressed = currentListener();
	await finish();
	expect(await navigator.locks.request(AUTH_LOCK, () => pressed.isCurrent())).toBe(false);
	expect(await pressed.interrupted).toBe(true);
	const next = currentListener();
	expect(await next.interrupted).toBe(false);
	expect(next.isCurrent()).toBe(true);
	await (await startWriter())();
	expect(next.isCurrent()).toBe(false);
});
/** A tab of its own, with a store that saves. `saves` says whose cookie each one had. */
async function savingTab() {
	vi.resetModules();
	const fence = await import('./auth-fence.js'), { bindPress } = await import('./api/client.js'), { openedBy } = await import('./interactions/opened-by.js'), { onToasts } = await import('./shell/toasts.js');
	const saves: string[] = [], account = fence.observeAccountSession(() => {}), cookie = { of: 'A' };
	let said: string[] = [];
	onToasts((toasts) => { said = toasts.map(({ message }) => message); });
	const press = () => {
		const bound = bindPress(account);
		return { bound, done: bound.send(async () => { saves.push(cookie.of); }).then(() => true, () => false) };
	};
	/** Opens a menu now. What it returns presses its only item. */
	const open = () => {
		const run = openedBy();
		let sent: Promise<boolean> | undefined;
		const item = () => { sent = press().done; };
		return async () => {
			const same = await run(item);
			// Before round 20 the menu ran the item itself.
			if (same && !sent) item();
			return { same, saved: await sent };
		};
	};
	return { fence, saves, account, cookie, press, open, said: () => said };
}
type Tab = Awaited<ReturnType<typeof savingTab>>;
async function signInB(browser: ReturnType<typeof setup>, tab: Tab, stored: boolean) {
	if (stored) await (await startWriter())();
	else (await signInUnstored(browser, 'also'))();
	tab.cookie.of = 'B';
}
/** Lets B sign in, all the way, just before the page's `n`th question about the account from now on. False once there are fewer. */
function switchBefore(n: number, signIn: () => Promise<void>) {
	const real = navigator.locks.request.bind(navigator.locks) as (...args: unknown[]) => Promise<unknown>;
	const state = { switched: false };
	let asked = 0;
	vi.spyOn(navigator.locks, 'request').mockImplementation((async (...args: unknown[]) => {
		if (!state.switched && ++asked === n) {
			state.switched = true;
			await signIn();
		}
		return real(...args);
	}) as typeof navigator.locks.request);
	return state;
}
const presses = {
	'a direct button, before the page has a session': async (tab: Tab) => { const { done } = tab.press(); return done; },
	'a direct button on what the page shows of A': async (tab: Tab) => { await tab.account.capture(); return tab.press().done; },
	'a menu': async (tab: Tab) => { await tab.account.capture(); return (await tab.open()()).saved; },
	'a menu, after a sign-in of A that storage refused': async (tab: Tab, browser: ReturnType<typeof setup>) => {
		await tab.account.capture();
		(await signInUnstored(browser))();
		return (await tab.open()()).saved;
	}
};
describe.each(Object.entries(presses))('a press of A on %s', (_, pressed) => {
	it('is saved for A', async () => {
		const browser = setup(), tab = await savingTab();
		expect(await pressed(tab, browser)).toBe(true);
		expect(tab.saves).toEqual(['A']);
	});
	it.each([['works', true], ['refused it', false]])('is never saved for B, whichever of its waits B signs in at (storage %s)', async (_, stored) => {
		let waits = 0;
		for (let n = 1, switched = true; switched && n < 20; n++) {
			const browser = setup(), tab = await savingTab();
			// Only what comes after the press counts.
			const ready = tab.press, armed = { switched: false };
			let state = armed;
			const arm = () => { state = switchBefore(n, () => signInB(browser, tab, stored)); };
			if (pressed === presses['a direct button, before the page has a session']) arm();
			else if (pressed === presses['a direct button on what the page shows of A']) tab.press = () => { arm(); return ready(); };
			else { const open = tab.open; tab.open = () => { const press = open(); return async () => { await new Promise((resolve) => setTimeout(resolve, 20)); arm(); return press(); }; }; }
			await pressed(tab, browser);
			expect(tab.saves, `B signs in at wait ${n}`).not.toContain('B');
			({ switched } = state);
			if (switched) waits = n;
			vi.restoreAllMocks();
			vi.unstubAllGlobals();
		}
		expect(waits).toBeGreaterThan(0);
		expect(waits).toBeLessThan(19);
	});
});
it.each(['shows what was the earlier listener’s', 'shows nothing yet'])('sends a direct press made during a sign-in for nobody, says so, and sends the next one (the page %s)', async (view) => {
	setup();
	const tab = await savingTab();
	if (view !== 'shows nothing yet') await tab.account.capture();
	const finish = await startWriter(), { bound, done } = tab.press();
	await finish();
	tab.cookie.of = 'B';
	expect(await done).toBe(false);
	expect(await bound.tells()).toBe(true);
	expect(tab.saves).toEqual([]);
	expect(await tab.press().done).toBe(true);
	expect(tab.saves).toEqual(['B']);
});
it('sends a direct press on what an earlier listener left on the page for nobody, says so, and sends the next one', async () => {
	const browser = setup(), tab = await savingTab();
	await tab.account.capture();
	await signInB(browser, tab, true);
	const { bound, done } = tab.press();
	expect(await done).toBe(false);
	expect(await bound.tells()).toBe(true);
	expect(await tab.press().done).toBe(true);
	expect(tab.saves).toEqual(['B']);
});
it('says nothing of a press that waited while its listener left', async () => {
	const browser = setup(), tab = await savingTab();
	await tab.account.capture();
	const { bound } = tab.press();
	await signInB(browser, tab, true);
	expect(await bound.tells()).toBe(false);
});
it.each([['works', true], ['refused the sign-in', false]])('runs the next listener’s own menu on the first press, on a page that missed the switch to them (storage %s)', async (_, stored) => {
	const browser = setup(), tab = await savingTab();
	await tab.account.capture();
	await signInB(browser, tab, stored);
	expect(await tab.open()()).toEqual({ same: true, saved: true });
	expect(tab.saves).toEqual(['B']);
});
it('runs a menu that was open while this tab gave its own refused sign-in a number', async () => {
	const browser = setup(), tab = await savingTab();
	(await signInUnstored(browser))();
	const press = tab.open();
	await new Promise((resolve) => setTimeout(resolve, 20));
	expect(await tab.fence.captureAuthFence()).toBeDefined();
	expect(await caches.keys()).toEqual([]);
	expect(await press()).toEqual({ same: true, saved: true });
});
/** What another tab writes to storage arrives here only after that tab has let the lock go. */
function lateStorage(browser: ReturnType<typeof setup>) {
	const storage = window.localStorage, real = storage.getItem, seen = browser.read();
	let arrived = false;
	Object.assign(storage, { getItem: (key: string) => key === AUTH_GENERATION_KEY && !arrived ? seen : real(key) });
	return () => { arrived = true; };
}
it.each([
	['before the page has a session', false, 'button'], ['on what the page shows of A', true, 'button'],
	['in a menu opened before', true, 'menu before'], ['in a menu opened then', true, 'menu then']
] as const)('does not send a press made during a sign-in %s, when storage tells of its end later than the lock', async (_, session, what) => {
	const browser = setup(), tab = await savingTab();
	if (session) await tab.account.capture();
	const early = what === 'menu before' && tab.open();
	await new Promise((resolve) => setTimeout(resolve, 20));
	const finish = await startWriter(), arrive = lateStorage(browser);
	const done = what === 'button' ? tab.press().done : (early || tab.open())().then(({ saved }) => !!saved);
	const listener = tab.fence.currentListener();
	await new Promise((resolve) => setTimeout(resolve, 20));
	await finish();
	tab.cookie.of = 'B';
	setTimeout(arrive, 60);
	expect(await done).toBe(false);
	expect(tab.saves).toEqual([]);
	expect(await listener.interrupted).toBe(true);
	expect(listener.isCurrent()).toBe(false);
	// The page can find out by now.
	expect((await tab.fence.captureAuthFence())?.generation).toBe(browser.read());
});
it.each(['opened', 'pressed'])('does not run a menu %s during a sign-in, finds out who is signed in, and tells only who opened it then', async (what) => {
	setup();
	const tab = await savingTab();
	await tab.account.capture();
	const early = what === 'pressed' && tab.open();
	await new Promise((resolve) => setTimeout(resolve, 20));
	const finish = await startWriter(), press = early || tab.open(), done = what === 'pressed' && press();
	await new Promise((resolve) => setTimeout(resolve, 20));
	await finish();
	tab.cookie.of = 'B';
	expect((await (done || press())).same).toBe(false);
	expect(tab.said()).toEqual(what === 'opened' ? ['We couldn’t do that. Try again.'] : []);
	expect(tab.fence.heldAccountSession()?.isCurrent()).toBe(true);
	expect(tab.saves).toEqual([]);
});
it.each(['quick', 'slow'])('finds out who is signed in, and says nothing to them, when a menu of A is pressed during a sign-in that storage refuses (the caches are %s)', async (speed) => {
	const browser = setup(), tab = await savingTab();
	await tab.account.capture();
	const press = tab.open();
	await new Promise((resolve) => setTimeout(resolve, 20));
	browser.setItem.mockImplementation(fail(full));
	browser.removeItem.mockImplementation(fail(full));
	const finish = await startWriter(), list = caches.keys.bind(caches);
	if (speed === 'slow') vi.spyOn(caches, 'keys').mockImplementation(async () => {
		await new Promise((resolve) => setTimeout(resolve, 700));
		return list();
	});
	// The page still holds the session of A, and nothing in storage has changed.
	expect(tab.fence.heldAccountSession()?.isCurrent()).toBe(true);
	const done = press();
	await new Promise((resolve) => setTimeout(resolve, 60));
	await finish();
	tab.cookie.of = 'B';
	expect((await done).same).toBe(false);
	expect(tab.fence.heldAccountSession()).toBeUndefined();
	expect(tab.said()).toEqual([]);
	expect(tab.saves).toEqual([]);
});
it('finds out who is signed in when another tab takes the lock while a menu of A lists slow caches', async () => {
	const browser = setup(), tab = await savingTab();
	await tab.account.capture();
	const press = tab.open();
	await new Promise((resolve) => setTimeout(resolve, 20));
	await signInB(browser, tab, false);
	const list = caches.keys.bind(caches);
	vi.spyOn(caches, 'keys').mockImplementation(async () => {
		await new Promise((resolve) => setTimeout(resolve, 700));
		return list();
	});
	const done = press();
	await new Promise((resolve) => setTimeout(resolve, 50));
	// B's tab puts its session in order. It waits for the list of A's tab, and is then served before A's tab asks again.
	const order = navigator.locks.request(AUTH_LOCK, () => new Promise((resolve) => setTimeout(resolve, 100)));
	expect((await done).same).toBe(false);
	await order;
	expect(tab.fence.heldAccountSession()).toBeUndefined();
	expect(tab.said()).toEqual([]);
	expect(tab.saves).toEqual([]);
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
it.each([false, true])('waits for shared readers before revocation and rechecks the generation (changed=%s)', async (changed) => {
	const { api, send, write } = setup();
	const unlock = Promise.withResolvers<void>();
	const reader = navigator.locks.request(AUTH_LOCK, { mode: 'shared' }, () => unlock.promise);
	const result = api.revokeAllSessions(() => true).catch((error: unknown) => error);
	try {
		await vi.waitFor(async () => expect((await navigator.locks.query()).pending).toContainEqual(exclusive));
		expect(send).not.toHaveBeenCalled();
		if (changed) write(AUTH_GENERATION_KEY, 'new-generation');
	} finally { unlock.resolve(); await reader; }
	expect(await result).toEqual(changed ? expect.objectContaining({ code: 'conflict' }) : {});
	expect(send).toHaveBeenCalledTimes(changed ? 0 : 1);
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

describe('sign-out service worker coordination', () => {
	function stubSw(controller: { postMessage: ReturnType<typeof vi.fn> } | null, regActive?: { postMessage: ReturnType<typeof vi.fn> }) {
		const target = new EventTarget();
		const sw = Object.assign(target, {
			controller,
			getRegistration: vi.fn(async () => (regActive ? { active: regActive } : undefined))
		});
		vi.stubGlobal('navigator', {
			locks: navigator.locks,
			serviceWorker: sw
		});
		return sw;
	}

	it('notifies controller with auth-mutation during runAuthMutation', async () => {
		const controller = {
			postMessage: vi.fn((_msg: unknown, ports?: MessagePort[]) => {
				ports?.[0]?.postMessage({ ok: true });
			})
		};
		vi.resetModules();
		setup();
		stubSw(controller);
		const { runAuthMutation } = await import('./auth-fence.js');
		await runAuthMutation(new AbortController().signal, async () => 'done');
		expect(controller.postMessage).toHaveBeenCalledWith({ type: 'auth-mutation' });
		expect(controller.postMessage).toHaveBeenCalledWith({ type: 'auth-mutation' }, expect.any(Array));
	});

	it('falls back to getRegistration("/").active when controller is null', async () => {
		const active = {
			postMessage: vi.fn((_msg: unknown, ports?: MessagePort[]) => {
				ports?.[0]?.postMessage({ ok: true });
			})
		};
		vi.resetModules();
		setup();
		const sw = stubSw(null, active);
		const { runAuthMutation } = await import('./auth-fence.js');
		await runAuthMutation(new AbortController().signal, async () => 'done');
		expect(sw.getRegistration).toHaveBeenCalledWith('/');
		expect(active.postMessage).toHaveBeenCalledWith({ type: 'auth-mutation' }, expect.any(Array));
	});

	it('retires active session and rotates generation on matching signed-out message, ignoring stale ones', async () => {
		vi.resetModules();
		const { read, write } = setup();
		const sw = stubSw(null);
		const fence = await import('./auth-fence.js');
		write(AUTH_GENERATION_KEY, 'gen-a');
		write(fence.PENDING_SIGN_OUT_KEY, JSON.stringify({ id: 'p1', path: '/v1/session/logout', from: 'gen-a', gen: 'gen-b' }));
		const owner = (await fence.captureAuthFence())!;
		expect(owner.isCurrent()).toBe(true);

		sw.dispatchEvent(Object.assign(new MessageEvent('message', {
			data: { type: 'signed-out', id: 'p1', fromGen: 'stale-gen', nextGen: 'wrong-gen' }
		})));
		expect(read()).toBe('gen-a');
		expect(owner.isCurrent()).toBe(true);
		expect(fence.readPendingSignOut()?.id).toBe('p1');

		sw.dispatchEvent(Object.assign(new MessageEvent('message', {
			data: { type: 'signed-out', id: 'p1', fromGen: 'gen-a', nextGen: 'gen-b' }
		})));
		expect(read()).toBe('gen-b');
		expect(owner.isCurrent()).toBe(false);
		expect(fence.readPendingSignOut()).toBeNull();
	});

	it('avoids removeItem when no pending sign-out marker exists and clears it on replacement auth mutation', async () => {
		vi.resetModules();
		const { removeItem, write } = setup();
		const fence = await import('./auth-fence.js');
		fence.clearPendingSignOut();
		expect(removeItem).not.toHaveBeenCalled();

		write(fence.PENDING_SIGN_OUT_KEY, JSON.stringify({ id: 'p2', path: '/v1/session/logout', from: 'gen-a', gen: 'gen-b' }));
		await fence.runAuthMutation(new AbortController().signal, async () => 'done');
		expect(fence.readPendingSignOut()).toBeNull();
		expect(removeItem).toHaveBeenCalledWith(fence.PENDING_SIGN_OUT_KEY);
	});

	it('returns live from runPendingSignOut without clearing the marker or verifying while live lock is held', async () => {
		vi.resetModules();
		const { write } = setup();
		vi.stubGlobal('navigator', {
			locks: {
				request: vi.fn(async (name: string, _opts: LockOptions, cb: (lock: Lock | null) => unknown) =>
					cb(name === 'nntune.signout.live.p-live' ? null : ({ name, mode: 'exclusive' } as Lock)))
			}
		});
		const fence = await import('./auth-fence.js');
		write(AUTH_GENERATION_KEY, 'gen-a');
		const marker = { id: 'p-live', path: '/v1/session/logout' as const, from: 'gen-a', gen: 'gen-b' };
		write(fence.PENDING_SIGN_OUT_KEY, JSON.stringify(marker));
		const verify = vi.fn(async () => 'signed-in' as const);
		const dispatch = vi.fn(async () => new Response(null, { status: 200 }));
		expect(await fence.runPendingSignOut(marker, verify, dispatch)).toBe('live');
		expect(verify).not.toHaveBeenCalled();
		expect(dispatch).not.toHaveBeenCalled();
		expect(fence.readPendingSignOut()?.id).toBe('p-live');
	});

	it('clears the marker on matching signed-out message without rotating generation while an auth mutation is pending', async () => {
		vi.resetModules();
		const { read, write } = setup();
		const sw = stubSw(null);
		const fence = await import('./auth-fence.js');
		write(AUTH_GENERATION_KEY, 'gen-a');
		write(fence.PENDING_SIGN_OUT_KEY, JSON.stringify({ id: 'p-race', path: '/v1/session/logout', from: 'gen-a', gen: 'gen-b' }));
		const owner = (await fence.captureAuthFence())!;
		let finishMutation!: () => void;
		const mutation = fence.runAuthMutation(new AbortController().signal, () => new Promise<void>((resolve) => {
			finishMutation = resolve;
		}));
		await vi.waitFor(() => expect(finishMutation).toBeTypeOf('function'));
		const genDuringMutation = read();
		sw.dispatchEvent(Object.assign(new MessageEvent('message', {
			data: { type: 'signed-out', id: 'p-race', fromGen: genDuringMutation, nextGen: 'gen-old-logout' }
		})));
		expect(fence.readPendingSignOut()).toBeNull();
		expect(read()).toBe(genDuringMutation);
		expect(owner.isCurrent()).toBe(false);
		finishMutation();
		await mutation;
		expect(read()).not.toBe('gen-old-logout');
		expect(read()).not.toBe(genDuringMutation);
	});

	it('preserves a binding-tagged pending sign-out across a non-ok Response in runAuthMutation and clears it on ok', async () => {
		vi.resetModules();
		const { write } = setup();
		const fence = await import('./auth-fence.js');
		const binding = `${'A'.repeat(42)}A`;
		const marker = { id: 'p-bound', path: '/v1/session/logout' as const, from: 'gen-a', gen: 'gen-b', binding };
		write(fence.PENDING_SIGN_OUT_KEY, JSON.stringify(marker));
		await fence.runAuthMutation(new AbortController().signal, async () => new Response(null, { status: 401 }));
		expect(fence.readPendingSignOut()).toEqual(marker);
		await fence.runAuthMutation(new AbortController().signal, async () => new Response(null, { status: 200 }));
		expect(fence.readPendingSignOut()).toBeNull();
	});

	it('runs a binding-tagged pending sign-out across a rotated generation, cancels its SW id, and aborts on switched', async () => {
		vi.resetModules();
		const { write } = setup();
		const controller = {
			postMessage: vi.fn((_msg: unknown, ports?: MessagePort[]) => {
				ports?.[0]?.postMessage({ ok: true });
			})
		};
		stubSw(controller);
		const fence = await import('./auth-fence.js');
		const binding = `${'A'.repeat(42)}A`;
		const marker = { id: 'p-rec', path: '/v1/session/logout' as const, from: 'gen-a', gen: 'gen-b', binding };
		write(AUTH_GENERATION_KEY, 'gen-rotated');
		write(fence.PENDING_SIGN_OUT_KEY, JSON.stringify(marker));
		const dispatch = vi.fn(async () => new Response(null, { status: 200 }));
		expect(await fence.runPendingSignOut(marker, async () => 'signed-in', dispatch)).toBe('signed-out');
		expect(controller.postMessage).toHaveBeenCalledWith({ type: 'cancel', id: 'p-rec' }, expect.any(Array));
		expect(dispatch).toHaveBeenCalledOnce();
		expect(fence.readPendingSignOut()).toBeNull();

		write(AUTH_GENERATION_KEY, 'gen-rotated-2');
		write(fence.PENDING_SIGN_OUT_KEY, JSON.stringify(marker));
		const dispatch2 = vi.fn(async () => new Response(null, { status: 200 }));
		expect(await fence.runPendingSignOut(marker, async () => 'switched', dispatch2)).toBe('stale');
		expect(dispatch2).not.toHaveBeenCalled();
		expect(fence.readPendingSignOut()).toBeNull();
	});

	it('re-binds an unbound pending sign-out on locked 4xx, clears on 200, and fails closed on 500, throw, unlocked, or stale marker', async () => {
		vi.resetModules();
		const { read, write } = setup();
		const fence = await import('./auth-fence.js');
		write(AUTH_GENERATION_KEY, 'gen-a');
		const unbound = { id: 'p-unbound', path: '/v1/session/logout' as const, from: 'gen-a', gen: 'gen-b' };
		write(fence.PENDING_SIGN_OUT_KEY, JSON.stringify(unbound));

		// Locked 401 re-binds from/gen to the newly rotated generation.
		await fence.runAuthMutation(new AbortController().signal, async () => new Response(null, { status: 401 }));
		const after401 = read();
		expect(after401).toBeTruthy();
		expect(after401).not.toBe('gen-a');
		expect(fence.readPendingSignOut()).toEqual({ ...unbound, from: after401, gen: after401 });

		// Locked 200 clears the re-bound marker.
		await fence.runAuthMutation(new AbortController().signal, async () => new Response(null, { status: 200 }));
		expect(fence.readPendingSignOut()).toBeNull();

		// Locked 500 rotates generation without re-binding (runPendingSignOut clears as stale).
		write(AUTH_GENERATION_KEY, 'gen-c');
		write(fence.PENDING_SIGN_OUT_KEY, JSON.stringify({ ...unbound, from: 'gen-c', gen: 'gen-d' }));
		await fence.runAuthMutation(new AbortController().signal, async () => new Response(null, { status: 500 }));
		expect(fence.readPendingSignOut()?.from).toBe('gen-c');
		expect(fence.readPendingSignOut()?.from).not.toBe(read());
		const dispatch500 = vi.fn(async () => new Response(null, { status: 200 }));
		expect(await fence.runPendingSignOut(fence.readPendingSignOut()!, async () => 'signed-in', dispatch500)).toBe('stale');
		expect(dispatch500).not.toHaveBeenCalled();
		expect(fence.readPendingSignOut()).toBeNull();

		// Thrown dispatch leaves marker stale (fails closed).
		write(AUTH_GENERATION_KEY, 'gen-e');
		write(fence.PENDING_SIGN_OUT_KEY, JSON.stringify({ ...unbound, from: 'gen-e', gen: 'gen-f' }));
		await expect(fence.runAuthMutation(new AbortController().signal, async () => { throw new TypeError('offline'); })).rejects.toThrow('offline');
		expect(fence.readPendingSignOut()?.from).toBe('gen-e');
		expect(fence.readPendingSignOut()?.from).not.toBe(read());

		// Already-stale unbound marker is never resurrected by a subsequent 401.
		write(AUTH_GENERATION_KEY, 'gen-current');
		write(fence.PENDING_SIGN_OUT_KEY, JSON.stringify({ ...unbound, from: 'gen-old-1', gen: 'gen-old-2' }));
		await fence.runAuthMutation(new AbortController().signal, async () => new Response(null, { status: 401 }));
		expect(fence.readPendingSignOut()?.from).toBe('gen-old-1');
		expect(fence.readPendingSignOut()?.gen).toBe('gen-old-2');

		// Unlocked fallback never re-binds on 401.
		vi.stubGlobal('navigator', {});
		write(AUTH_GENERATION_KEY, 'gen-u');
		write(fence.PENDING_SIGN_OUT_KEY, JSON.stringify({ ...unbound, from: 'gen-u', gen: 'gen-u2' }));
		await fence.runAuthMutation(new AbortController().signal, async () => new Response(null, { status: 401 }));
		expect(fence.readPendingSignOut()?.from).toBe('gen-u');
		expect(fence.readPendingSignOut()?.from).not.toBe(read());
	});

	it('runPendingSignOut queued behind an in-flight 401 picks up the re-bound marker and completes sign-out', async () => {
		vi.resetModules();
		const { read, write } = setup();
		const fence = await import('./auth-fence.js');
		write(AUTH_GENERATION_KEY, 'gen-a');
		const unbound = { id: 'p-queued', path: '/v1/session/logout' as const, from: 'gen-a', gen: 'gen-b' };
		write(fence.PENDING_SIGN_OUT_KEY, JSON.stringify(unbound));
		let finish401!: (res: Response) => void;
		const mutation = fence.runAuthMutation(new AbortController().signal, () => new Promise<Response>((resolve) => {
			finish401 = resolve;
		}));
		await vi.waitFor(() => expect(finish401).toBeTypeOf('function'));
		const dispatch = vi.fn(async () => new Response(null, { status: 200 }));
		const pendingRun = fence.runPendingSignOut(unbound, async () => 'signed-in', dispatch);
		finish401(new Response(null, { status: 401 }));
		await mutation;
		expect(await pendingRun).toBe('signed-out');
		expect(dispatch).toHaveBeenCalledOnce();
		expect(fence.readPendingSignOut()).toBeNull();
		expect(read()).not.toBe('gen-a');
	});
});
