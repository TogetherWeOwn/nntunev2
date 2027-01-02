export const AUTH_GENERATION_KEY = 'nntune.auth.generation.v1';
const MAGIC_LINK_FROM_KEY = 'nntune.auth.magic-link-from.v1';
// A hint for queued playlist edits. The server still has to confirm their session.
export const magicLinkStartedFrom = (id: string) =>
	withStorage((storage) => storage.getItem(MAGIC_LINK_FROM_KEY) === id, false);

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
export const PENDING_SIGN_OUT_KEY = 'nntune.auth.pending-signout.v1';
export const LIVE_SIGN_OUT_LOCK_PREFIX = 'nntune.signout.live.';
export type PendingSignOutPath = '/v1/session/logout' | '/v1/session/revoke-all';
export type PendingSignOutState = 'signed-in' | 'signed-out' | 'switched' | 'unknown';
export interface PendingSignOut {
	readonly id: string;
	readonly path: PendingSignOutPath;
	readonly from: string;
	readonly gen: string;
	readonly leftAt?: number;
	readonly dispatched?: true;
	readonly binding?: string;
}
const PENDING_SIGN_OUT_MS = 20_000;
const PENDING_SIGN_OUT_PATHS = new Set<string>(['/v1/session/logout', '/v1/session/revoke-all']);
function parsePendingSignOut(raw: string | null): PendingSignOut | null {
	if (!raw) return null;
	try {
		const { id, path, from, gen, leftAt, dispatched, binding } = JSON.parse(raw) as Record<string, unknown>;
		if (
			typeof id !== 'string' || !id ||
			typeof path !== 'string' || !PENDING_SIGN_OUT_PATHS.has(path) ||
			typeof from !== 'string' || !from ||
			typeof gen !== 'string' || !gen ||
			(leftAt !== undefined && (typeof leftAt !== 'number' || !Number.isFinite(leftAt))) ||
			(dispatched !== undefined && (dispatched !== true || leftAt === undefined)) ||
			(binding !== undefined && !validSessionBinding(binding))
		) return null;
		return {
			id,
			path: path as PendingSignOutPath,
			from,
			gen,
			...(leftAt !== undefined && { leftAt }),
			...(dispatched === true && { dispatched }),
			...(binding && { binding })
		};
	} catch { return null; }
}
export const readPendingSignOut = (): PendingSignOut | null =>
	withStorage((storage) => parsePendingSignOut(storage.getItem(PENDING_SIGN_OUT_KEY)), null);
export function writePendingSignOut(entry: PendingSignOut): boolean {
	return withStorage((storage) => {
		storage.setItem(PENDING_SIGN_OUT_KEY, JSON.stringify(entry));
		return true;
	}, false);
}
export function clearPendingSignOut(id?: string): void {
	withStorage((storage) => {
		const raw = storage.getItem(PENDING_SIGN_OUT_KEY);
		if (raw === null) return;
		if (!id) {
			storage.removeItem(PENDING_SIGN_OUT_KEY);
			return;
		}
		const current = parsePendingSignOut(raw);
		if (!current || current.id === id) storage.removeItem(PENDING_SIGN_OUT_KEY);
	}, undefined);
}
/** Of a sign-in without the lock. The lock cannot tell when that one is over, so nobody else takes its marker away. */
const UNLOCKED_PREFIX = `${PENDING_PREFIX}unlocked.`;
const CACHES_MS = 500;
const SIGN_OUT_SW_ACK_MS = 50;
let localEpoch = 0, pending = 0;
function withStorage<T>(read: (storage: Storage) => T, fallback: T): T {
	try { return read(window.localStorage); } catch { return fallback; }
}
/** Changes with every sign-in and sign-out in this browser. */
export const generation = () => withStorage((storage) => storage.getItem(AUTH_GENERATION_KEY), null);
const pendingMarker = (key: string) => key.startsWith(PENDING_PREFIX);
/** Names the browser's sign-in. Every sign-in and sign-out, in any tab, gives it a new name. */
export function currentSignIn(): string | null {
	if (!generation() && !receiptsBlocked()) invalidateGeneration(false);
	return generation();
}
const invalidation = new EventTarget();

/** The storage event that tells the other tabs does not come to this one. */
export function endSessions() {
	retireAccountSession();
	invalidation.dispatchEvent(new Event('invalidate'));
}

if (typeof window !== 'undefined') {
	globalThis.navigator?.serviceWorker?.addEventListener?.('message', (event: MessageEvent) => {
		const data = event.data as { type?: unknown; id?: unknown; fromGen?: unknown; nextGen?: unknown } | null;
		if (data?.type !== 'signed-out' || typeof data.fromGen !== 'string' || typeof data.nextGen !== 'string') return;
		const { fromGen, nextGen } = data;
		if (generation() !== fromGen) return;
		clearPendingSignOut(typeof data.id === 'string' ? data.id : undefined);
		if (pending > 0) return;
		withStorage((storage) => {
			if (storage.getItem(AUTH_GENERATION_KEY) === fromGen) {
				storage.setItem(AUTH_GENERATION_KEY, nextGen);
			}
		}, undefined);
		endSessions();
	});
}

async function notifySignOutWorkerAuthMutation(msg: Record<string, unknown> = { type: 'auth-mutation' }): Promise<void> {
	const sw = globalThis.navigator?.serviceWorker;
	if (!sw) return;
	const notify = (worker: ServiceWorker | null | undefined) => new Promise<void>((resolve) => {
		if (!worker) { resolve(); return; }
		if (typeof MessageChannel === 'undefined') {
			try { worker.postMessage(msg); } catch {}
			resolve();
			return;
		}
		let settled = false;
		const channel = new MessageChannel();
		const finish = () => {
			if (settled) return;
			settled = true;
			clearTimeout(timer);
			try { channel.port1.close(); } catch {}
			resolve();
		};
		const timer = setTimeout(finish, SIGN_OUT_SW_ACK_MS);
		channel.port1.onmessage = finish;
		try {
			worker.postMessage(msg, [channel.port2]);
		} catch {
			finish();
		}
	});
	try {
		if (sw.controller) {
			await notify(sw.controller);
			return;
		}
		const reg = await inTime(sw.getRegistration?.('/') ?? Promise.resolve(undefined));
		await notify(reg?.active ?? reg?.waiting);
	} catch {}
}

export function subscribeAuthFenceInvalidation(clear: () => void, signal: AbortSignal) {
	invalidation.addEventListener('invalidate', clear, { signal });
	window.addEventListener('storage', ({ key }) => {
		if (key === null || key === AUTH_GENERATION_KEY || pendingMarker(key)) clear();
	}, { signal });
}

const receiptsBlocked = () => withStorage((storage) => Object.keys(storage).some(pendingMarker), true);
async function inTime<T>(work: Promise<T>, ms = CACHES_MS): Promise<T | undefined> {
	let timer: ReturnType<typeof setTimeout> | undefined;
	try { return await Promise.race([work, new Promise<undefined>((resolve) => (timer = setTimeout(resolve, ms, undefined)))]); }
	catch { return undefined; } finally { clearTimeout(timer); }
}
async function cacheReceiptsBlocked(ms?: number): Promise<boolean> {
	const asked = account;
	return await inTime((async () => {
		const changing = (await caches.keys()).some(pendingMarker);
		// The only sign of a sign-in where storage refuses writes. It counts even after the wait, while an answer that is only slow ends no session.
		if (changing && asked === account) retireAccountSession();
		return changing;
	})(), ms) ?? true;
}
const leftMarkers = async () => [...withStorage<string[]>(Object.keys, []), ...await inTime((async () => caches.keys())()) ?? []]
	.filter((key) => pendingMarker(key) && !key.startsWith(UNLOCKED_PREFIX));
/** Markers that a new generation already stands in for, should the caches fail to remove them. */
const replaced = new Set<string>();
let settling: Promise<boolean> | undefined;
/** The last new generation that this tab gave to a sign-in that storage had refused: what stood there before it, and which markers. */
let settled: { from: string | null; marks: string; to: string | null } | undefined;
const markList = (keys: string[]) => keys.filter(pendingMarker).sort().join();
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
			settled = { from: before, marks: markList(left), to: generation() };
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
async function readLock<T>(work: () => T | Promise<T>, cacheMs?: number): Promise<T | undefined> {
	try {
		return await globalThis.navigator?.locks?.request(AUTH_LOCK, { mode: 'shared', ifAvailable: true }, async (lock) => {
			if (lock && !pending && !(await cacheReceiptsBlocked(cacheMs)) && !pending) return work();
		});
	} catch { return undefined; }
}
export const heldAccountSession = () => account?.scope;

/** Whose the account data in this browser is: the auth generation it was last checked in, and that sign-in's session binding. Only `-` once that is over. */
export const LIBRARY_OWNER_KEY = 'nntune.library.owner.v1';
/** Empty if no page of this version has checked it yet. */
export const storageOwner = () => withStorage<[generation?: string, binding?: string]>((storage) => storage.getItem(LIBRARY_OWNER_KEY)?.split(' ') as [string, string?] ?? [], []);

/** A sign-in in any tab holds the lock, so this waits for the account it leaves. */
export const signInSettled = async (signal?: AbortSignal) => void await globalThis.navigator?.locks?.request(AUTH_LOCK, { mode: 'shared', ...(signal && { signal }) }, () => {});

/**
 * Whether someone is signing in at this moment. It is known once they are done.
 * Only the lock can tell: what another tab wrote to storage last can arrive here some milliseconds after that tab has let the lock go.
 */
export async function signingIn(): Promise<boolean> {
	const locks = globalThis.navigator?.locks, id = generation();
	try {
		if (!locks || await locks.request(AUTH_LOCK, { mode: 'shared', ifAvailable: true }, (lock) => !!lock)) return false;
		await signInSettled();
		for (let n = 0; n < LATE_STORAGE_TURNS && generation() === id; n++) await new Promise((resolve) => setTimeout(resolve, 10));
		return true;
	} catch { return false; }
}
const LATE_STORAGE_TURNS = 20;

export interface Listener extends Pick<AccountSession, 'isCurrent'> {
	/** A menu resolved a missed sign-in at this press. */
	readonly settledAtPress?: boolean;
	readonly generation: string | null;
	/** Whether someone was signing in at that moment. It is known once they are done. */
	readonly interrupted?: Promise<boolean>;
}

let acting: Listener | undefined;
/** Runs `work` for a listener who is known already. Until it first waits, nothing in it looks again who is signed in. */
export function actAs(listener: Listener, work: () => void) {
	acting = listener;
	try { work(); } finally { acting = undefined; }
}
export const actingListener = () => acting;

/**
 * Whoever is signed in right now, even in a tab that missed the switch to them and holds no session for them yet.
 * During a sign-in that is nobody: the generation of that moment is gone once it is over.
 */
export function currentListener(): Listener {
	if (acting) return acting;
	const held = heldAccountSession();
	if (held?.isCurrent()) return held;
	const epoch = localEpoch;
	if (!generation() && !receiptsBlocked()) invalidateGeneration(false);
	// It is never read again for this listener: after any wait it can be someone else's.
	const id = generation();
	let nobodys = false;
	const interrupted = signingIn().then((during) => (nobodys = during));
	return { generation: id, interrupted, isCurrent: () => !nobodys && epoch === localEpoch && generation() === id };
}

/**
 * The markers of sign-ins that storage refused. With the generation they tell who is signed in. Undefined if the browser cannot say, or while someone signs in.
 * This only looks: the page finds out in its own time. The lock keeps a slow answer from telling of a sign-in that began after the question.
 */
export async function signInMarks(): Promise<string | undefined> {
	// A browser without caches can leave no marker there.
	const list = async () => {
		const kept = await inTime((async () => globalThis.caches?.keys() ?? [])());
		return kept && markList([...withStorage<string[]>(Object.keys, []), ...kept]);
	};
	const locks = globalThis.navigator?.locks;
	return locks ? locks.request(AUTH_LOCK, { mode: 'shared', ifAvailable: true }, (lock) => lock ? list() : undefined).catch(list) : list();
}

/** Whether `session` is of the listener who had this generation and these markers. Both change with every sign-in, and also when a tab gives a refused sign-in its generation. Only this tab's own is known. */
export const isSameListener = (session: AccountSession, from: string | null, marks: string) => session.isCurrent() &&
	(session.generation === from || (settled?.to === session.generation && settled.from === from && settled.marks === marks));

export function captureAuthFence({ readOnly = false, cacheMs = CACHES_MS } = {}) {
	const locks = globalThis.navigator?.locks;
	if (!locks || typeof window === 'undefined') return;
	return establish(locks, readOnly, cacheMs).then(async (scope) => scope || readOnly || !(await settleReceipts()) ? scope : establish(locks, readOnly, cacheMs));
}

function establish(locks: LockManager, readOnly: boolean, cacheMs: number) {
	const epoch = localEpoch;
	return readLock(async () => {
		if (receiptsBlocked()) return;
		if (!readOnly && !generation()) await locks.request(`${AUTH_LOCK}.init`, () => {
			if (!generation() && !receiptsBlocked()) invalidateGeneration(false);
		});
		const id = generation();
		const isCurrent = () => !pending && epoch === localEpoch && !receiptsBlocked() && generation() === id;
		if (!id || (await cacheReceiptsBlocked(cacheMs)) || !isCurrent()) return;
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
	}, cacheMs);
}

export function observeAccountSession(clear: (previous: AccountSession | undefined) => void) {
	const lifetime = new AbortController();
	let observed: AccountSession | undefined;
	const retire = () => {
		observed?.signal.removeEventListener('abort', retire);
		const previous = observed;
		observed = undefined;
		clear(previous);
	};
	return {
		/** True if what the page shows was still of a listener who has gone. */
		prepare(): boolean {
			if (!observed || observed.isCurrent()) return false;
			retire();
			return true;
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

type AuthIntent = { stale?: Error; revocation?: { generation: string | undefined }; magicLink?: boolean };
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
		const before = locked && !revocation ? generation() : null;
		let rejected = false;
		try {
			signal.throwIfAborted();
			assertIntent();
			if (globalThis.navigator?.serviceWorker) {
				await notifySignOutWorkerAuthMutation();
				signal.throwIfAborted();
				assertIntent();
			}
			if (intent?.magicLink && before) withStorage((storage) => storage.setItem(MAGIC_LINK_FROM_KEY, before), undefined);
			if (!invalidateGeneration() && locked) {
				if (revocation) throw stale;
				clear = await markBeforeDispatch(signal, true);
				assertIntent();
			}
			signal.throwIfAborted();
			dispatched = true;
			const result = await dispatch();
			if (!revocation) {
				if (!(result instanceof Response) || result.ok) clearPendingSignOut();
				else rejected = result.status >= 400 && result.status < 500;
			}
			return result;
		} finally {
			if (!dispatched || invalidateGeneration()) clearLater(clear);
			if (rejected && before) {
				const after = generation(), marker = readPendingSignOut();
				if (after && marker && !marker.binding && (marker.from === before || marker.gen === before)) {
					writePendingSignOut({ ...marker, from: after, gen: after });
				}
			}
		}
	};
	try {
		endSessions();
		try { globalThis.navigator?.serviceWorker?.controller?.postMessage({ type: 'auth-mutation' }); } catch {}
		const locks = globalThis.navigator?.locks;
		if (revocation) {
			if (!locks) throw stale;
			// Reject an active writer, but let shared readers from a rejected sign-in drain.
			// A writer that wins the gap still has to pass the generation check below.
			if (!await locks.request(AUTH_LOCK, { mode: 'shared', ifAvailable: true }, (lock) => !!lock)) throw stale;
			assertIntent();
			return await locks.request(AUTH_LOCK, { signal }, async () => {
				if ((await cacheReceiptsBlocked()) || pending !== 1 || receiptsBlocked() || revocation.generation !== generation()) throw stale;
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

export async function runPendingSignOut(
	marker: PendingSignOut,
	verify: () => Promise<PendingSignOutState>,
	dispatch: () => Promise<Response>
): Promise<'signed-out' | 'stale' | 'live' | 'unknown'> {
	const locks = globalThis.navigator?.locks;
	const matches = () => {
		if (marker.binding) return true;
		const current = generation();
		return current === marker.from || current === marker.gen;
	};
	const run = async (): Promise<'signed-out' | 'stale' | 'live' | 'unknown'> => {
		const latest = readPendingSignOut();
		if (!latest || latest.id !== marker.id) return 'stale';
		marker = latest;
		if (!matches()) {
			clearPendingSignOut(marker.id);
			return 'stale';
		}
		if (locks && !await locks.request(`${LIVE_SIGN_OUT_LOCK_PREFIX}${marker.id}`, { mode: 'shared', ifAvailable: true }, (lock) => !!lock)) {
			return 'live';
		}
		const state = await verify();
		if (!matches() || state === 'switched') {
			clearPendingSignOut(marker.id);
			return 'stale';
		}
		if (state === 'signed-out') {
			clearPendingSignOut(marker.id);
			return 'signed-out';
		}
		if (state !== 'signed-in' || marker.dispatched) return 'unknown';
		if (globalThis.navigator?.serviceWorker) {
			await notifySignOutWorkerAuthMutation({ type: 'cancel', id: marker.id });
			if (!matches()) {
				clearPendingSignOut(marker.id);
				return 'stale';
			}
		}
		invalidateGeneration();
		const rotated = generation();
		if (rotated) {
			writePendingSignOut({ ...marker, gen: rotated, leftAt: Date.now() });
		}
		endSessions();
		const response = await dispatch();
		if (response.ok || response.status === 401) {
			clearPendingSignOut(marker.id);
			return 'signed-out';
		}
		return 'unknown';
	};
	if (!locks) {
		try { return await run(); } catch { return 'unknown'; }
	}
	const controller = new AbortController();
	const timer = setTimeout(() => controller.abort(), PENDING_SIGN_OUT_MS);
	try {
		return await locks.request(AUTH_LOCK, { signal: controller.signal }, run);
	} catch {
		return 'unknown';
	} finally {
		clearTimeout(timer);
	}
}
