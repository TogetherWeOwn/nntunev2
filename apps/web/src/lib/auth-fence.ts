export const AUTH_GENERATION_KEY = 'nntune.auth.generation.v1';
export const AUTH_LOCK = 'nntune.auth.cookie-transition.v1';
export const SESSION_BINDING_HEADER = 'x-nntune-session-binding';
/** Says that this page keeps what never reached the server when its sign-in ends. Pages from before do not, so the API holds some of them back until they are reloaded. */
export const KEEPS_UNSENT = { [SESSION_BINDING_HEADER]: 'keeps-unsent' };
/** Goes with every request. Once this browser has signed someone in on such a page, the API takes no write from a page without it: that one is older than the sign-in. */
export const PAGE = { 'x-nntune-page': '1' };
// SHA-256 base64url has two zero pad bits in its last sextet.
export const validSessionBinding = (value: unknown): value is string =>
	typeof value === 'string' && /^[\w-]{42}[AEIMQUYcgkosw048]$/.test(value);

export interface AccountSession {
	readonly generation: string;
	readonly signal: AbortSignal;
	isCurrent(): boolean;
	run<T>(work: () => T): Promise<T | undefined>;
}

let account: { scope: AccountSession; controller: AbortController } | undefined;

function retireAccountSession() {
	const previous = account;
	account = undefined;
	previous?.controller.abort();
}

export const PENDING_PREFIX = 'nntune.auth.pending.v1.';
/** Of a sign-in without the lock. The lock cannot tell when that one is over, so nobody else takes its marker away. */
const UNLOCKED_PREFIX = `${PENDING_PREFIX}unlocked.`;
const CACHES_MS = 500;
let localEpoch = 0, pending = 0;
function withStorage<T>(read: (storage: Storage) => T, fallback: T): T {
	try { return read(window.localStorage); } catch { return fallback; }
}
/** Changes with every sign-in and sign-out in this browser. */
export const generation = () => withStorage((storage) => storage.getItem(AUTH_GENERATION_KEY), null);
const pendingMarker = (key: string) => key.startsWith(PENDING_PREFIX);
const invalidation = new EventTarget();

/** The storage event that tells the other tabs does not come to this one. */
function endSessions() {
	retireAccountSession();
	invalidation.dispatchEvent(new Event('invalidate'));
}

export function subscribeAuthFenceInvalidation(clear: () => void, signal: AbortSignal) {
	invalidation.addEventListener('invalidate', clear, { signal });
	window.addEventListener('storage', ({ key }) => {
		if (key === null || key === AUTH_GENERATION_KEY || pendingMarker(key)) clear();
	}, { signal });
}

const receiptsBlocked = () => withStorage((storage) => Object.keys(storage).some(pendingMarker), true);
async function inTime<T>(work: Promise<T>): Promise<T | undefined> {
	let timer: ReturnType<typeof setTimeout> | undefined;
	try { return await Promise.race([work, new Promise<undefined>((resolve) => (timer = setTimeout(resolve, CACHES_MS, undefined)))]); }
	catch { return undefined; } finally { clearTimeout(timer); }
}
async function cacheReceiptsBlocked(): Promise<boolean> {
	const asked = account;
	return await inTime((async () => {
		const changing = (await caches.keys()).some(pendingMarker);
		// The only sign of a sign-in where storage refuses writes. It counts even after the wait, while an answer that is only slow ends no session.
		if (changing && asked === account) retireAccountSession();
		return changing;
	})()) ?? true;
}
const leftMarkers = async () => [...withStorage<string[]>(Object.keys, []), ...await inTime((async () => caches.keys())()) ?? []]
	.filter((key) => pendingMarker(key) && !key.startsWith(UNLOCKED_PREFIX));
/** Markers that a new generation already stands in for, should the caches fail to remove them. */
const replaced = new Set<string>();
let settling: Promise<boolean> | undefined;
/**
 * A sign-in that storage refused leaves its marker behind for good. Whoever holds the lock knows that this sign-in is over.
 * A new generation then ends every session from before, in every tab, as the marker did. Only after that the marker goes.
 */
const settleReceipts = () => (settling ??= (async () => (await leftMarkers()).length > 0 &&
	navigator.locks.request(AUTH_LOCK, { signal: AbortSignal.timeout(CACHES_MS) }, async () => {
		const left = await leftMarkers();
		if (left.some((key) => !replaced.has(key))) {
			const before = generation();
			if (!invalidateGeneration(false) || generation() === before) return false;
			for (const key of left) replaced.add(key);
			endSessions();
		}
		withStorage<void>((storage) => left.forEach((key) => storage.removeItem(key)), undefined);
		await inTime(Promise.all(left.map((key) => caches.delete(key))));
		return true;
	}))().catch(() => false).finally(() => (settling = undefined)));
type ClearMarker = () => unknown;
const clearLater = (clear?: ClearMarker) => void Promise.resolve().then(clear).catch(() => undefined);
async function markMutation(locked: boolean): Promise<ClearMarker | undefined> {
	try {
		const key = `${locked ? PENDING_PREFIX : UNLOCKED_PREFIX}${crypto.randomUUID()}`;
		return withStorage((storage) => {
			storage.setItem(key, '');
			return () => storage.removeItem(key);
		}, undefined) ?? await caches.open(key).then(() => () => caches.delete(key));
	} catch {}
}
const markBeforeDispatch = (signal: AbortSignal, locked = false) => new Promise<ClearMarker | undefined>((resolve, reject) => {
	signal.throwIfAborted();
	const onAbort = () => reject(signal.reason);
	signal.addEventListener('abort', onAbort, { once: true });
	void markMutation(locked).then((clear) => {
		signal.removeEventListener('abort', onAbort);
		if (signal.aborted) clearLater(clear); // Cache creation itself cannot be aborted.
		else resolve(clear);
	});
});
function invalidateGeneration(removeOnFailure = true): boolean {
	if (withStorage<void | false>((storage) => storage.setItem(AUTH_GENERATION_KEY, crypto.randomUUID()), false) !== false) return true;
	return removeOnFailure && withStorage<void | false>((storage) => storage.removeItem(AUTH_GENERATION_KEY), false) !== false;
}
async function readLock<T>(work: () => T | Promise<T>): Promise<T | undefined> {
	try {
		return await globalThis.navigator?.locks?.request(AUTH_LOCK, { mode: 'shared', ifAvailable: true }, async (lock) => {
			if (lock && !pending && !(await cacheReceiptsBlocked()) && !pending) return work();
		});
	} catch { return undefined; }
}
export const heldAccountSession = () => account?.scope;

/** A sign-in in any tab holds the lock, so this waits for the account it leaves. */
export const signInSettled = async (signal?: AbortSignal) => void await globalThis.navigator?.locks?.request(AUTH_LOCK, { mode: 'shared', ...(signal && { signal }) }, () => {});

export type Listener = Pick<AccountSession, 'isCurrent'>;

/** Whoever is signed in right now, even in a tab that missed the switch to them and holds no session for them yet. */
export function currentListener(): Listener {
	const held = heldAccountSession();
	if (held?.isCurrent()) return held;
	const epoch = localEpoch;
	if (!generation() && !receiptsBlocked()) invalidateGeneration(false);
	let id = generation();
	// The lock queue is in order: this is granted after a sign-in already under way, and before any later one.
	void globalThis.navigator?.locks?.request(AUTH_LOCK, { mode: 'shared' }, () => { id = generation(); }).catch(() => undefined);
	return { isCurrent: () => epoch === localEpoch && generation() === id };
}

export function captureAuthFence({ readOnly = false } = {}) {
	const locks = globalThis.navigator?.locks;
	if (!locks || typeof window === 'undefined') return;
	return establish(locks, readOnly).then(async (scope) => scope || readOnly || !(await settleReceipts()) ? scope : establish(locks, readOnly));
}

function establish(locks: LockManager, readOnly: boolean) {
	const epoch = localEpoch;
	return readLock(async () => {
		if (receiptsBlocked()) return;
		if (!readOnly && !generation()) await locks.request(`${AUTH_LOCK}.init`, () => {
			if (!generation() && !receiptsBlocked()) invalidateGeneration(false);
		});
		const id = generation();
		const isCurrent = () => !pending && epoch === localEpoch && !receiptsBlocked() && generation() === id;
		if (!id || (await cacheReceiptsBlocked()) || !isCurrent()) return;
		if (account?.scope.isCurrent()) return account.scope;
		retireAccountSession();
		// Abort listeners are synchronous and may start an auth transition.
		if (!isCurrent()) return;
		const controller = new AbortController();
		const scope: AccountSession = {
			generation: id,
			signal: controller.signal,
			isCurrent: () => !controller.signal.aborted && isCurrent(),
			run: (work) => readLock(() => scope.isCurrent() ? work() : undefined)
		};
		account = { scope, controller };
		window.addEventListener?.('storage', ({ key }) => {
			if (account?.scope === scope &&
				(key === null || key === AUTH_GENERATION_KEY || pendingMarker(key)) && !scope.isCurrent()) {
				retireAccountSession();
			}
		}, { signal: scope.signal });
		return scope;
	});
}

export function observeAccountSession(clear: () => void) {
	const lifetime = new AbortController();
	let observed: AccountSession | undefined;
	const retire = () => {
		observed?.signal.removeEventListener('abort', retire);
		observed = undefined;
		clear();
	};
	return {
		prepare() {
			if (observed && !observed.isCurrent()) retire();
		},
		async capture(options?: Parameters<typeof captureAuthFence>[0]) {
			if (lifetime.signal.aborted) return;
			const scope = await captureAuthFence(options);
			if (lifetime.signal.aborted || !scope?.isCurrent()) return;
			if (scope !== observed) {
				observed = scope;
				scope.signal.addEventListener('abort', retire, { signal: lifetime.signal, once: true });
			}
			return scope;
		},
		dispose: () => lifetime.abort()
	};
}

type AuthIntent = { stale: Error; revocation?: { generation: string | undefined } };
export async function runAuthMutation<T>(signal: AbortSignal, dispatch: () => Promise<T>, intent?: AuthIntent): Promise<T> {
	if (typeof window === 'undefined') return dispatch();
	const { stale, revocation } = intent ?? {};
	if (revocation && (!revocation.generation || pending)) throw stale;
	const original = stale && !revocation ? generation() : undefined;
	const epoch = ++localEpoch;
	pending++;
	let dispatched = false;
	const assertIntent = () => {
		if (stale && (epoch !== localEpoch || (original !== undefined && original !== generation()))) throw stale;
	};
	const send = async (locked: boolean, clear?: ClearMarker) => {
		try {
			signal.throwIfAborted();
			assertIntent();
			if (!invalidateGeneration() && locked) {
				if (revocation) throw stale;
				clear = await markBeforeDispatch(signal, true);
				assertIntent();
			}
			signal.throwIfAborted();
			dispatched = true;
			return await dispatch();
		} finally {
			if (!dispatched || invalidateGeneration()) clearLater(clear);
		}
	};
	try {
		endSessions();
		const locks = globalThis.navigator?.locks;
		if (revocation) {
			if (!locks) throw stale;
			return await locks.request(AUTH_LOCK, { ifAvailable: true }, async (lock) => {
				if (!lock || (await cacheReceiptsBlocked()) || pending !== 1 || receiptsBlocked() || revocation.generation !== generation()) throw stale;
				return send(true);
			});
		}
		if (!locks) return await send(false, await markBeforeDispatch(signal));
		for (let attempt = 0; attempt < 2; attempt++) {
			try {
				return await locks.request(AUTH_LOCK, { signal }, () => send(true));
			} catch (error) {
				if (dispatched || signal.aborted || (stale && error === stale)) throw error;
			}
			const clear = !attempt && await markBeforeDispatch(signal);
			if (clear) return await send(false, clear);
		}
		return await send(false);
	} finally { pending--; }
}
