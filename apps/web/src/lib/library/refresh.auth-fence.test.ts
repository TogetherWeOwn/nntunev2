import { afterEach, expect, it, vi } from 'vitest';
import { AUTH_GENERATION_KEY, AUTH_LOCK } from '../auth-fence.js';
import { LIBRARY_AUTH_CONTEXT_KEY, loadSnapshot, verifiedFavoritesKey } from './cache.js';
import { createLibraryRefresher, type LibraryRefreshUpdate } from './refresh.js';

const label = 'A'.repeat(43);
const bytes = ' [ "track" ] ';
const proof = () => Response.json({ session_binding: label });
function storage() {
	const map = new Map<string, string>();
	return { getItem: (key: string) => map.get(key) ?? null, setItem: (key: string, value: string) => { map.set(key, value); },
		removeItem: (key: string) => { map.delete(key); } };
}
function setup(delayRead?: { number: number; wait: Promise<void>; requested: () => void; finished: () => void }) {
	const local = storage(), session = storage();
	vi.stubGlobal('window', { localStorage: local, sessionStorage: session });
	vi.stubGlobal('caches', { keys: async () => [] });
	let writerHeld = false, reads = 0;
	vi.stubGlobal('navigator', { locks: { async request<T>(name: string, options: LockOptions | LockGrantedCallback<T>, read: LockGrantedCallback<T>) {
		if (typeof options !== 'function') {
			const delay = ++reads === delayRead?.number ? delayRead : undefined;
			delay?.requested();
			await delay?.wait;
			try { return await read(writerHeld ? null : {} as Lock); } finally { delay?.finished(); }
		}
		writerHeld = name === AUTH_LOCK;
		try { return await options({} as Lock); } finally { writerHeld = false; }
	} } });
	const verify = vi.fn(async () => proof());
	vi.stubGlobal('fetch', verify);
	let update: LibraryRefreshUpdate;
	const onAccessRefused = vi.fn();
	const refresher = createLibraryRefresher({ sessionStorage: () => session, invalidateLibraryCache: vi.fn(),
		onAccessRefused, onStateChange: (_, next) => { update = next; } });
	const refresh = (binding: string | null = label) => refresher.refresh(async () => Response.json([{ id: 'track' }], {
		headers: binding === null ? {} : { 'x-nntune-session-binding': binding }
	}));
	return { local, session, verify, refresh, refresher, update: () => update, onAccessRefused };
}
afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); vi.unstubAllEnvs(); });

it('publishes storage tied to the verified listing and refuses it after account replacement', async () => {
	const { refresh, local, session, update } = setup();
	await refresh();
	const { storageScope, deviceScope } = update();
	expect(deviceScope).toEqual(expect.any(String));
	expect(verifiedFavoritesKey(storageScope ?? null, label)).toBe(deviceScope);
	local.setItem(AUTH_GENERATION_KEY, 'replacement');
	expect(verifiedFavoritesKey(storageScope ?? null, label)).toBeNull();
	expect(verifiedFavoritesKey(session, label)).toBe(deviceScope);
});

it('says that it keeps what was not sent when it asks for the library', async () => {
	const { refresher } = setup(), asked = vi.fn(async (_url: RequestInfo | URL, _init?: RequestInit) => Response.json([]));
	await refresher.refresh(asked);
	expect(asked.mock.calls.map(([, init]) => new Headers(init?.headers).get('x-nntune-session-binding'))).toEqual(['keeps-unsent']);
});

it('releases the auth read lock while session verification is on the wire', async () => {
	const { refresh, verify } = setup();
	const { locks } = navigator;
	let held = 0;
	vi.stubGlobal('navigator', { locks: { request: (name: string, options: LockOptions, read: LockGrantedCallback<unknown>) =>
		locks.request(name, options, async (lock) => { held++; try { return await read(lock); } finally { held--; } }) } });
	const dispatched = Promise.withResolvers<void>(), reply = Promise.withResolvers<Response>();
	verify.mockImplementationOnce(() => { dispatched.resolve(); return reply.promise; });
	const pending = refresh();
	try {
		await dispatched.promise;
		await vi.waitFor(() => expect(held).toBe(0));
	} finally {
		reply.resolve(proof());
		await pending;
	}
});

it.each([2, 3])('suspends when verification lock admission %i exceeds the deadline', async (delayedRead) => {
	vi.useFakeTimers();
	const requested = Promise.withResolvers<void>(), admitted = Promise.withResolvers<void>(), finished = Promise.withResolvers<void>();
	const { refresh, refresher, session, update, verify } = setup({
		number: delayedRead, wait: admitted.promise, requested: requested.resolve, finished: finished.resolve
	});
	const pending = refresh();
	try {
		await Promise.race([requested.promise, pending.then(() => { throw new Error('No verification lock requested'); })]);
		await vi.advanceTimersByTimeAsync(10_000);
		expect(refresher.state).toMatchObject({ loading: false, items: [], verificationSuspended: true });
	} finally {
		admitted.resolve();
		await pending;
	}
	await finished.promise;
	expect(verify).toHaveBeenCalledTimes(delayedRead - 2);
	expect(session.getItem(LIBRARY_AUTH_CONTEXT_KEY)).toBeNull();
	expect(update()).toMatchObject({ authBoundary: true });
	expect(refresher.state.items).toEqual([]);
	await refresh();
	expect(update().sessionBinding).toBe(label);
});

it('checks an unverified sign-in again on its own, further and further apart, until something else happens', async () => {
	vi.useFakeTimers();
	const { verify, onAccessRefused, session } = setup();
	const listing = vi.fn(async () => Response.json([{ id: 'track' }], { headers: { 'x-nntune-session-binding': label } }));
	const seen: string[] = [];
	const refresher = createLibraryRefresher({ sessionStorage: () => session, invalidateLibraryCache: vi.fn(), onAccessRefused, retryVerification: true,
		onStateChange: (state) => void seen.push(state.loading ? 'loading' : state.loadError ? 'unverified' : 'ready') });
	/** The seconds until each of the next checks. */
	const waits = async (count: number) => {
		const found: number[] = [];
		for (let at = 0; found.length < count && at < 300; at++) {
			const { length } = listing.mock.calls;
			await vi.advanceTimersByTimeAsync(1_000);
			if (listing.mock.calls.length > length) found.push(at + 1 - found.reduce((sum, wait) => sum + wait, 0));
		}
		return found;
	};
	verify.mockImplementation(async () => new Response(null, { status: 503 }));
	await refresher.refresh(listing);
	expect(await waits(7)).toEqual([2, 4, 8, 16, 32, 60, 60]);
	expect(seen).toEqual(['loading', ...Array(8).fill('unverified')]);

	await refresher.refresh(listing);
	expect(await waits(1)).toEqual([2]);
	refresher.handleLocalAuthTransition();
	expect(await waits(1)).toEqual([]);

	await refresher.refresh(listing);
	verify.mockImplementation(async () => new Response(null, { status: 401 }));
	expect(await waits(2)).toEqual([2]);
	expect(refresher.state.requiresSignIn).toBe(true);

	verify.mockImplementation(async () => new Response(null, { status: 503 }));
	await refresher.refresh(listing);
	verify.mockImplementation(async () => proof());
	expect(await waits(2)).toEqual([2]);
	expect(seen.at(-1)).toBe('ready');

	verify.mockImplementation(async () => new Response(null, { status: 503 }));
	await refresher.refresh(listing);
	refresher.dispose();
	expect(await waits(1)).toEqual([]);
});

const deferredResults = [200, 401, 403, 'verifier 401', 'writer held', 'listing timeout', 'revoked listing timeout'] as const;
it.each(deferredResults)('handles deferred refresh (%s) without rewriting favorites', async (result) => {
	const timeout = result === 'listing timeout' || result === 'revoked listing timeout';
	const canRestore = result === 'listing timeout';
	if (timeout) vi.useFakeTimers();
	const { local, session, verify, refresh, update, refresher, onAccessRefused } = setup();
	await refresh();
	const key = update().deviceScope!;
	expect(update()).toMatchObject({ sessionBinding: label, deviceScope: expect.any(String) });
	local.setItem(key, bytes);
	const started = Promise.withResolvers<void>(), reply = Promise.withResolvers<Response>();
	const deferred = () => { started.resolve(); return reply.promise; };
	const refused = result === 'verifier 401';
	const verifying = refused || result === 200 || result === 'writer held';
	if (verifying) verify.mockImplementationOnce(deferred);
	const pending = verifying ? refresh() : refresher.refresh(deferred);
	await Promise.race([started.promise, pending.then(() => { throw new Error('Refresh ended before the deferred request'); })]);
	if (result === 'writer held') await navigator.locks.request(AUTH_LOCK, () => { reply.resolve(proof()); return pending; });
	else {
		if (!canRestore && !refused) local.setItem(AUTH_GENERATION_KEY, 'replacement');
		if (timeout) await vi.advanceTimersByTimeAsync(10_000);
		else reply.resolve(result === 200 ? proof() : new Response(null, { status: refused ? 401 : result }));
		await pending;
	}
	expect(refresher.state).toMatchObject({ requiresSignIn: refused, verificationSuspended: !canRestore && !refused,
		items: canRestore ? [{ id: 'track' }] : [], staleAt: canRestore ? expect.any(String) : null });
	expect(update()).toMatchObject({ authoritative: !canRestore, authBoundary: !canRestore });
	expect(update().deviceScope).toBeUndefined();
	expect(onAccessRefused).toHaveBeenCalledTimes(refused ? 1 : 0);
	expect(loadSnapshot(session)?.items).toEqual(refused ? undefined : [{ id: 'track' }]);
	if (refused) expect(session.getItem(LIBRARY_AUTH_CONTEXT_KEY)).toBeNull();
	else await refresh();
	expect([update().deviceScope, local.getItem(key)]).toEqual([refused ? undefined : key, bytes]);
});

it.each([false, true])('withholds headerless browser rows (storage blocked: %s)', async (blocked) => {
	const { refresh, refresher, session, verify } = setup();
	vi.stubEnv('MODE', 'production');
	if (blocked) vi.stubGlobal('window', { get localStorage() { throw new Error('Blocked'); } });
	await refresh(null);
	expect(refresher.state).toMatchObject({ items: [], requiresSignIn: false, verificationSuspended: true });
	expect(session.getItem(LIBRARY_AUTH_CONTEXT_KEY)).toBeNull();
	expect(verify).not.toHaveBeenCalled();
});
