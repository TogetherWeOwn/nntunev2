import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiError } from '../api/client.js';
import {
	type PlaylistEntry, type Place, type ImportRow, EditionRejected, pendingPlaylistClient, type PlaylistClient, type NewSong, type LocalPlaylist, type PlaylistDetail, type PlaylistFolder, type PlaylistPatch, type PlaylistSummary
} from '../api/playlist-client.js';
import {
	AUTH_GENERATION_KEY, AUTH_LOCK, clearPendingSignOut, generation, heldAccountSession, LIVE_SIGN_OUT_LOCK_PREFIX, magicLinkStartedFrom,
	observeAccountSession, PAGE, PENDING_PREFIX, readPendingSignOut, SESSION_BINDING_HEADER, signingIn, signInSettled,
	subscribeAuthFenceInvalidation, validSessionBinding, writePendingSignOut, type AccountSession
} from '../auth-fence.js';
import type { PaywallModel } from '../billing/planLimit.js';
import { isMbid, parseTracks, type ListedTrack } from '../catalogue/client.js';
import type { RecordingId } from '../catalogue/ids.js';
import { openedBy } from '../interactions/opened-by.js';
import { guardPage } from '../leave-guard.js';
import { clearToasts, dismissToast, onToasts, pushToast, showRequestReference } from '../shell/toasts.js';
import { hasUnsent, storageOwner } from './cache.js';
import { about, isAccessKey, settleAccess, storeAccess, storedAccess, type PlaylistAccess, type SentAccess } from './playlist-access.js';
import { playlistDialogs } from './playlist-dialogs.svelte.js';
import { saved } from './saved.svelte.js';

// Opening a single playlist can wait longer for busy Cache Storage to verify the sign-in.
export const PLAYLIST_READ_FENCE = { cacheMs: 1500 };

export const MAX_PLAYLIST_NAME = 100;
export const MAX_PLAYLIST_DESCRIPTION = 300;
/** How long edits can hold up a sign-out. */
const SIGN_OUT_MS = 5000;
const SEND_ABORT_GRACE_MS = 2000;
const SIGN_OUT_SW = '/sign-out-sw.js';
const SW_READY_MS = 2000;
const SW_ACK_MS = 1000;
const PAGESHOW_MS = 5000;
const SESSION_PROBE_MS = 10_000;
const CAPTURE_BINDING_MS = 30_000;
const VERIFY_TOTAL_MS = 20_000;

let signOutSw: ServiceWorker | null = null;
let signOutSwUnavailable = false;
let signOutSwReady: Promise<ServiceWorker | null> | undefined;

function activeWorkerFrom(reg: ServiceWorkerRegistration): ServiceWorker | null {
	if (reg.active && reg.active.state !== 'redundant') return reg.active;
	const waiting = reg.waiting ?? reg.installing;
	return waiting && (waiting.state === 'activated' || waiting.state === 'activating') ? waiting : null;
}

function currentSignOutWorker(): ServiceWorker | null {
	const sw = typeof window !== 'undefined' ? globalThis.navigator?.serviceWorker : undefined;
	if (sw?.controller?.scriptURL?.endsWith(SIGN_OUT_SW) &&
		(sw.controller.state === 'activated' || sw.controller.state === 'activating')) {
		signOutSw = sw.controller;
		signOutSwUnavailable = false;
		return sw.controller;
	}
	if (signOutSw && signOutSw.state !== 'redundant') return signOutSw;
	return null;
}

function registerSignOutWorker(timeoutMs = SW_READY_MS): Promise<ServiceWorker | null> {
	const live = currentSignOutWorker();
	if (live) return Promise.resolve(live);
	const sw = typeof window !== 'undefined' ? globalThis.navigator?.serviceWorker : undefined;
	if (!sw?.register) {
		signOutSwUnavailable = true;
		return Promise.resolve(null);
	}
	if (!signOutSwReady) {
		let regPromise: Promise<ServiceWorkerRegistration>;
		try {
			regPromise = sw.register(SIGN_OUT_SW, { scope: '/' });
		} catch {
			signOutSwUnavailable = true;
			return Promise.resolve(null);
		}
		const ready = regPromise.then(async (reg) => {
			if (!reg) {
				signOutSwUnavailable = true;
				return null;
			}
			const existing = activeWorkerFrom(reg);
			if (existing) {
				signOutSw = existing;
				signOutSwUnavailable = false;
				return existing;
			}
			const pending = reg.waiting ?? reg.installing;
			if (!pending || pending.state === 'redundant') return null;
			return await new Promise<ServiceWorker | null>((resolve) => {
				const onStateChange = () => {
					const readyWorker = activeWorkerFrom(reg);
					if (readyWorker) {
						pending.removeEventListener?.('statechange', onStateChange);
						signOutSw = readyWorker;
						signOutSwUnavailable = false;
						resolve(readyWorker);
					} else if (pending.state === 'redundant') {
						pending.removeEventListener?.('statechange', onStateChange);
						resolve(null);
					}
				};
				pending.addEventListener?.('statechange', onStateChange);
			});
		}).catch(() => {
			signOutSwUnavailable = true;
			return null;
		}).finally(() => {
			if (signOutSwReady === ready) signOutSwReady = undefined;
		});
		signOutSwReady = ready;
	}
	const ready = signOutSwReady;
	let timer: ReturnType<typeof setTimeout> | undefined;
	return Promise.race([
		ready,
		new Promise<null>((resolve) => (timer = setTimeout(resolve, timeoutMs, null)))
	]).finally(() => clearTimeout(timer));
}

let sessionBinding: { gen: string; binding: string } | null = null;
let sessionBindingRead: { gen: string; promise: Promise<string | null> } | undefined;

async function authLockFree(): Promise<boolean> {
	const locks = globalThis.navigator?.locks;
	if (!locks) return true;
	try {
		return Boolean(await locks.request(AUTH_LOCK, { mode: 'shared', ifAvailable: true }, (lock) => Boolean(lock)));
	} catch {
		return false;
	}
}

async function probeSessionBinding(
	base: string,
	timeoutMs = SESSION_PROBE_MS,
	parentSignal?: AbortSignal
): Promise<{ status: number; binding: string | null; timedOut?: boolean }> {
	if (timeoutMs <= 0 || parentSignal?.aborted) return { status: 0, binding: null, timedOut: timeoutMs <= 0 };
	const controller = new AbortController();
	let timer: ReturnType<typeof setTimeout> | undefined;
	let timedOut = false;
	const onAbort = () => controller.abort();
	parentSignal?.addEventListener('abort', onAbort, { once: true });
	const aborted = new Promise<{ status: 0; binding: null; timedOut: boolean }>((resolve) => {
		const stop = () => {
			timedOut = true;
			controller.abort();
			resolve({ status: 0, binding: null, timedOut: true });
		};
		timer = setTimeout(stop, timeoutMs);
		controller.signal.addEventListener('abort', () => resolve({ status: 0, binding: null, timedOut }), { once: true });
	});
	const work = (async (): Promise<{ status: number; binding: string | null; timedOut?: boolean }> => {
		try {
			const response = await fetch(`${base}/v1/me/likes/session`, {
				method: 'GET',
				credentials: 'include',
				cache: 'no-store',
				redirect: 'error',
				headers: { ...PAGE, accept: 'application/json' },
				signal: controller.signal
			});
			if (response.status === 401 || response.status === 403 || !response.ok) return { status: response.status, binding: null };
			const body = await response.json().catch(() => null) as { session_binding?: unknown } | null;
			const binding = validSessionBinding(body?.session_binding) ? body.session_binding : null;
			return { status: response.status, binding };
		} catch {
			return { status: 0, binding: null, timedOut };
		}
	})();
	try {
		return await Promise.race([work, aborted]);
	} finally {
		clearTimeout(timer);
		parentSignal?.removeEventListener('abort', onAbort);
	}
}

function cachedSessionBinding(gen: string | null): string | null {
	if (!gen) return null;
	if (sessionBinding?.gen === gen) return sessionBinding.binding;
	const [ownerGen, ownerBinding] = storageOwner();
	return ownerGen === gen && validSessionBinding(ownerBinding) ? ownerBinding : null;
}

function captureSessionBinding(expectedGen = generation()): Promise<string | null> {
	if (!expectedGen || typeof window === 'undefined') return Promise.resolve(null);
	const cached = cachedSessionBinding(expectedGen);
	if (cached) {
		// Another tab can replace the shared owner before we hear its auth event.
		sessionBinding = { gen: expectedGen, binding: cached };
		return Promise.resolve(cached);
	}
	if (sessionBindingRead?.gen === expectedGen) return sessionBindingRead.promise;
	const base = PUBLIC_API_BASE_URL.replace(/\/+$/, '');
	const run = async (): Promise<string | null> => {
		try {
			if (generation() !== expectedGen || authPending() || !(await authLockFree())) return null;
			const { status, binding } = await probeSessionBinding(base, CAPTURE_BINDING_MS);
			if (status === 200 && binding && generation() === expectedGen && !authPending() && (await authLockFree())) {
				sessionBinding = { gen: expectedGen, binding };
				return binding;
			}
			return null;
		} catch {
			return null;
		}
	};
	const promise = run().finally(() => {
		if (sessionBindingRead?.promise === promise) sessionBindingRead = undefined;
	});
	sessionBindingRead = { gen: expectedGen, promise };
	return promise;
}

/** What Edit details can change. `cover: null` takes the photo away. */
export type PlaylistDetails = { name?: string; description?: string; cover?: Blob | null };
export type PlaylistLibraryState =
	| { kind: 'idle' }
	| { kind: 'loading' }
	| { kind: 'loaded'; playlists: PlaylistSummary[]; folders: PlaylistFolder[] }
	| { kind: 'failed'; reason: 'auth' | 'error'; paywall?: PaywallModel | null; reference?: string };

class MissingSessionError extends Error {}

type Mark = number | string | null;
type Draft = { id: string; key: keyof PlaylistDetails; value: string | Blob | null; failed: boolean; from?: readonly Mark[] };
export type PlaylistRead = { own: boolean; playlist: PlaylistDetail };
/**
 * How to see that an edit was saved from what the server holds (`null`: no such playlist), and what to say when it cannot tell.
 * `sending` runs before the edit goes out, `answered` once the server has said whether it saved it.
 */
type Check = {
	saved: (found: PlaylistDetail | null) => boolean; unsure: string;
	sending?: (api: PlaylistClient) => Promise<void>; answered?: (saved: boolean) => void;
};

/** What the list and a read of one playlist both say. `folder_id` is left out, because either can still name a folder that is being deleted. */
const COMPARED = ['name', 'description', 'is_public', 'track_count', 'cover_url'] as const;

/** Counts characters as the API does, so an emoji at the limit is kept or dropped whole. */
export const cleanName = (name: string) => [...name.trim()].slice(0, MAX_PLAYLIST_NAME).join('');
const now = () => Math.floor(Date.now() / 1000);
const song = (mbid: string): PlaylistEntry => ({ id: mbid, track_mbid: mbid, release_mbid: null, title: null, artist: null, album: null });
const missing = (cause: unknown) => cause instanceof ApiError && cause.status === 404;
/** How soon the list is read again while a change of visibility can still land, and at most how much later than the last time. */
const RECHECK_MS = 15_000, MAX_RECHECK_MS = 300_000;
const refused = (cause: unknown) => cause instanceof ApiError && cause.status >= 400 && cause.status < 500 && !missing(cause);
/** Nobody is signed in, so the edit was not sent. */
class NotSent extends Error {}

type PendingWriteEntry = {
	at: number;
	id?: string;
	lane?: string;
	send: (api: PlaylistClient) => Promise<unknown>;
	started: boolean;
	wire?: AbortController;
	wirePromise?: Promise<Response>;
};
type SignOutHold = {
	epoch: number;
	readonly binding: () => string | null;
	interrupted: PendingWriteEntry[];
	wires: AbortController[];
	holding: boolean;
	resumingEpochs: Map<number, number>;
};
let signOutHold: SignOutHold | null = null;
let getPlaylistEpoch = () => 0;
let capturePlaylistAccount: () => Promise<AccountSession | undefined> = async () => undefined;

function abortSignOutHold(hold: SignOutHold | null) {
	if (!hold) return;
	hold.holding = false;
	for (const wire of hold.wires) wire.abort(new DOMException('Account session ended', 'AbortError'));
	hold.wires.length = 0;
	hold.interrupted.length = 0;
	hold.resumingEpochs.clear();
}

function makeWireFetch(
	at: number,
	ownerSignal: AbortSignal,
	entry: PendingWriteEntry,
	forceBinding?: string
): typeof fetch {
	return (input, init) => {
		const method = (init?.method ?? 'GET').toUpperCase();
		if (method === 'GET' || method === 'HEAD') return fetch(input, init);
		const callerSignal = init?.signal;
		const wire = new AbortController();
		let held = false;
		const onAbort = () => {
			if (signOutHold && signOutHold.holding && signOutHold.epoch === at && ownerSignal.aborted) {
				held = true;
				signOutHold.wires.push(wire);
				return;
			}
			wire.abort(callerSignal?.reason);
		};
		callerSignal?.addEventListener('abort', onAbort, { once: true });
		let headers = init?.headers;
		if (forceBinding) {
			const nextHeaders = new Headers(headers);
			if (!nextHeaders.has(SESSION_BINDING_HEADER)) nextHeaders.set(SESSION_BINDING_HEADER, forceBinding);
			headers = nextHeaders;
		}
		entry.started = true;
		entry.wire = wire;
		const wirePromise = fetch(input, { ...init, headers, signal: wire.signal });
		entry.wirePromise = wirePromise;
		void wirePromise.catch(() => {});
		return wirePromise.finally(() => {
			if (!held) callerSignal?.removeEventListener('abort', onAbort);
		});
	};
}
const entryOf = ({ track_mbid, release_mbid, place }: NewSong): PlaylistEntry => ({ ...song(track_mbid), release_mbid: release_mbid ?? null, place });
const recordings = (entries: readonly PlaylistEntry[]) => [...new Set(entries.flatMap(({ track_mbid }) => (track_mbid ? [track_mbid] : [])))];

function createMemberPlaylists() {
	let playlists = $state.raw<PlaylistSummary[]>([]);
	let folders = $state.raw<PlaylistFolder[]>([]);
	let entries = $state.raw<ReadonlyMap<string, readonly PlaylistEntry[]>>(new Map());
	const setEntries = (id: string, list: readonly PlaylistEntry[]) => (entries = new Map(entries).set(id, list));
	let phase = $state.raw<Exclude<PlaylistLibraryState, { kind: 'loaded' }> | { kind: 'loaded' }>({ kind: 'idle' });
	let readOnly = false;
	let tracks = $state.raw<ReadonlyMap<string, readonly string[]>>(new Map());
	const setTracks = (id: string, order: readonly string[]) => {
		const old = new Map(entries.get(id)?.map((row) => [row.id, row]));
		setEntries(id, order.map((key) => old.get(key) ?? song(key)));
		tracks = new Map(tracks).set(id, order);
	};
	/** Per playlist: the order the server last said it has, with the edits it has confirmed since. None once an edit got no answer, because it can still have been saved. */
	const confirmed = new Map<string, readonly string[]>();
	const dropTracks = (id: string) => { tracks = new Map([...tracks].filter(([key]) => key !== id)); entries = new Map([...entries].filter(([key]) => key !== id)); };
	let epoch = 0;
	let loading: Promise<void> | undefined;
	let refreshing: Promise<void> | undefined;
	// Retry an unanswered Enhance with the key and songs that may already have reached the server.
	const enhancements = new Map<string, { key: string; songs?: readonly (string | NewSong)[]; busy: boolean }>();
	const pendingKey = 'nntune.playlists.enhance.v1';
	// The auth generation changes on sign-out and on every new sign-in.
	function restoreEnhancements() {
		try {
			const raw = window.sessionStorage.getItem(pendingKey);
			if (!raw) return;
			const { owner, batches } = JSON.parse(raw);
			if (!owner || owner !== generation()) return window.sessionStorage.removeItem(pendingKey);
			for (const [id, key, songs] of batches) {
				if (typeof id === 'string' && typeof key === 'string' && isMbid(key) &&
					Array.isArray(songs) && songs.length && songs.length <= 10 && songs.every((song) => typeof song === 'string' ? isMbid(song) : typeof song?.track_mbid === 'string' && isMbid(song.track_mbid))) {
					enhancements.set(id, { key, songs, busy: false });
				}
			}
		} catch {} // Invalid or unavailable storage leaves in-page retries intact.
	}
	function saveEnhancements() {
		try {
			const owner = heldAccountSession()?.generation;
			const batches = [...enhancements].flatMap(([id, { key, songs }]) => songs?.length ? [[id, key, songs]] : []);
			if (owner && batches.length) window.sessionStorage.setItem(pendingKey, JSON.stringify({ owner, batches }));
			else window.sessionStorage.removeItem(pendingKey);
		} catch {} // Storage can be full or denied.
	}
	const lanes = new Map<string, Promise<void>>();
	let edits: Promise<void> | undefined;
	let pendingWrites = 0;
	let writeOwner: AccountSession | undefined;
	let writeLifetime = new AbortController();
	let checking = $state.raw<Promise<void> | undefined>(undefined);
	let activeWrites: PendingWriteEntry[] = [];
	let writeFailureEpoch = 0;
	let writeRejections = 0;
	/** The edits of this member without an answer. Those that still wait to be sent exist only in this page, so the browser asks before it leaves. */
	let unanswered = 0;
	const setUnanswered = (count: number) => guardPage((unanswered = count) > 0);
	/** How many replies this tab has taken in, and which of them was the last list and the last about each playlist. */
	let replies = 0, listed = 0;
	const told = new Map<string, number>();
	/** Playlists that two replies call private and public, until another one settles it. */
	let disputed = $state.raw<ReadonlySet<string>>(new Set());
	/** The edits on their way that change who can open a playlist, or delete it. */
	let waiting = $state.raw<readonly { id: string; says: PlaylistSummary['pending'] }[]>([]);
	/**
	 * By `about` a playlist: whether the server last said it is public, then each change to that without an answer.
	 * Any of those can still land, also after a later one, so Private or Public is certain only while they all agree.
	 */
	let access = $state.raw<ReadonlyMap<string, PlaylistAccess>>(new Map());
	/** Those that the browser had no room for. */
	let unstored: ReadonlySet<string> = new Set();
	/**
	 * What Edit details last sent of each playlist, until the server has it. `failed` once it was not saved.
	 * `from` has each `mark` that the server can have while no other device has changed the same thing since. None: not tried yet.
	 */
	let drafts: Draft[] = [];
	/** Per playlist: the same for what this page last heard of it. The rows do not tell, because they show an edit before it is saved. */
	const heardMarks = new Map<string, Record<Draft['key'], readonly Mark[]>>();
	let recheck: ReturnType<typeof setTimeout> | undefined, recheckAfter = RECHECK_MS;
	/** Per Daylist slot: takes back the message that its save failed. */
	const unsaved = new Map<string, () => void>();
	/** Per Daylist slot: which reply last said something about its playlist, or that a save of it may have been made. */
	const slots = new Map<string, number>();
	/** Per Daylist slot: which reply last proved what the server has in it. */
	const proofs = new Map<string, number>();
	/** Slots in which any playlist is in doubt: a save may have replaced it, and the server could not be asked since. */
	let unsettled = $state.raw<ReadonlySet<string>>(new Set());
	// Keep each unanswered key separately, including simultaneous presses for the same playlist.
	const creates = new Map<string, string>();
	const expected = new Map<string, { signature: string; seen: string[] }>();
	function signature(row: Pick<PlaylistSummary, 'name' | 'folder_id' | 'track_count' | 'description'>) {
		return JSON.stringify([row.name, row.folder_id, row.track_count, row.description]);
	}
	function reconcileCreates() {
		if (!expected.size) return;
		for (const row of playlists) {
			const match = signature(row);
			let claimed = false;
			for (const [key, pending] of expected) {
				if (pending.signature !== match || pending.seen.includes(row.id)) continue;
				// One visible playlist can settle at most one unanswered press.
				if (claimed || sending.has(key)) {
					pending.seen.push(row.id);
					continue;
				}
				claimed = true;
				creates.delete(key);
				expected.delete(key);
			}
		}
		saveCreates();
	}
	const sending = new Set<string>();
	const createsKey = 'nntune.playlists.create.v1';
	/** Per playlist: how many edits this tab has asked for. A copy from before one of them is not what the next Duplicate asks for. */
	const changes = new Map<string, number>();
	function restoreCreates() {
		try {
			const raw = window.sessionStorage.getItem(createsKey);
			if (!raw) return;
			const { owner, requests, edits, matches = [] } = JSON.parse(raw);
			if (!owner || owner !== generation()) return window.sessionStorage.removeItem(createsKey);
			for (const [key, request] of requests) {
				if (typeof key === 'string' && isMbid(key) && typeof request === 'string') creates.set(key, request);
			}
			for (const [key, value] of matches) {
				if (creates.has(key) && typeof value?.signature === 'string' && Array.isArray(value.seen)) expected.set(key, value);
			}
			for (const [id, count] of edits) {
				if (typeof id === 'string' && Number.isSafeInteger(count) && count > 0) changes.set(id, count);
			}
		} catch {} // Ignore invalid or unavailable storage.
	}
	function saveCreates() {
		try {
			const owner = heldAccountSession()?.generation;
			if (!owner || !creates.size) return window.sessionStorage.removeItem(createsKey);
			window.sessionStorage.setItem(createsKey, JSON.stringify({ owner, requests: [...creates], matches: [...expected], edits: [...changes] }));
		} catch {} // In-page retries still work when storage is denied or full.
	}
	/** Playlists known only from a read of their own. */
	let unlisted = $state.raw<ReadonlySet<string>>(new Set());
	const rows = $derived(playlists.map((row) => {
		const mine = waiting.filter(({ id }) => id === row.id).map(({ says }) => says);
		const pending = mine.find((says) => says === 'Deleting…') ?? mine.at(-1)
			?? (disputed.has(row.id) || access.get(about(row.id))?.flat().includes(!row.is_public) ? 'Visibility unknown' : undefined);
		return pending ? { ...row, pending } : row;
	}));

	function forget() {
		readOnly = true;
		const restart = phase.kind === 'loading';
		if (signOutHold && signOutHold.holding && signOutHold.epoch === epoch) {
			signOutHold.interrupted.push(...activeWrites);
		}
		activeWrites = [];
		epoch++;
		writeLifetime.abort();
		writeLifetime = new AbortController();
		writeOwner = undefined;
		sessionBinding = null;
		sessionBindingRead = undefined;
		playlists = [];
		folders = [];
		phase = { kind: 'idle' };
		loading = refreshing = edits = undefined;
		pendingWrites = 0;
		setUnanswered(0);
		lanes.clear();
		told.clear();
		disputed = new Set();
		waiting = [];
		access = new Map();
		unstored = new Set();
		unlisted = new Set();
		slots.clear();
		proofs.clear();
		creates.clear();
		expected.clear();
		sending.clear();
		changes.clear();
		saveCreates();
		unsettled = new Set();
		drafts = [];
		heardMarks.clear();
		clearTimeout(recheck);
		recheckAfter = RECHECK_MS;
		tracks = new Map();
		confirmed.clear();
		enhancements.clear();
		saveEnhancements();
		entries = new Map();
		playlistDialogs.close();
		clearToasts();
		if (restart) queueMicrotask(() => void load());
	}
	const account = observeAccountSession((previous) => {
		if (checking) return;
		if (!previous || !activeWrites.some((entry) => !entry.started) || signOutHold?.holding ||
			!magicLinkStartedFrom(previous.generation)) {
			forget();
			return;
		}

		// A tab rotates the fence even when a sign-in link fails. Set aside these
		// edits until the cookie can be checked against their original session.
		const original = cachedSessionBinding(previous.generation);
		const at = epoch, timeout = AbortSignal.timeout(SESSION_PROBE_MS);
		const isLatest = (): boolean => checking === probe;
		const probe = Promise.resolve().then(async () => {
			await signInSettled(timeout).catch(() => {});
			if (timeout.aborted) return;
			const owner = await account.capture();
			if (!owner) return;
			const result = await probeSessionBinding(PUBLIC_API_BASE_URL.replace(/\/+$/, ''), SESSION_PROBE_MS,
				AbortSignal.any([timeout, owner.signal]));
			return owner.run(() => ({ owner, ...result }));
		}).then((result) => {
			if (at !== epoch) return;
			if (result?.owner.isCurrent()) {
				const { owner, binding, status } = result;
				if (binding && binding === original) {
					sessionBinding = { gen: owner.generation, binding };
					writeOwner = owner;
					return;
				}
				if (status === 401 || (original && binding)) {
					forget();
					return;
				}
			}
			forget();
			pushToast('Some playlist changes may not have been saved.');
		}).finally(() => {
			// A probe can retire the account itself and still own the gate.
			if (!isLatest()) return;
			checking = undefined;
		});
		checking = probe;
	});
	// A failed capture has no observed session to retire on the next sign-in.
	if (typeof window !== 'undefined') subscribeAuthFenceInvalidation(() => {
		readOnly = true;
		if (!account.prepare() && phase.kind === 'failed') phase = { kind: 'idle' };
	}, new AbortController().signal);
	getPlaylistEpoch = () => epoch;
	capturePlaylistAccount = () => account.capture();

	// Another tab stores a change of visibility before it is sent and once it is answered. It is an edit like any other: a read under way can predate it.
	if (typeof window !== 'undefined') window.addEventListener?.('storage', ({ key }) => {
		if (!isAccessKey(key)) return;
		edits = Promise.resolve(edits);
		recall();
		if (phase.kind === 'loaded') void refresh();
	});

	/** False once the account that started the work has gone. */
	function current(at: number) {
		account.prepare();
		return at === epoch;
	}

	/** An edit gives the epoch it was asked for in, and goes out only for the sign-in of that moment. */
	async function captureClientOwner(at?: number, fence?: Parameters<typeof account.capture>[0]) {
		account.prepare();
		if (checking) await checking;
		const asked = at === undefined ? undefined : heldAccountSession()?.generation ?? generation();
		at ??= epoch;
		let owner = await account.capture(fence);
		if (checking) {
			await checking;
			owner = writeOwner;
		}
		// Until this store has read something, nothing else tells it of another sign-in.
		if (asked && at === epoch && asked !== (owner?.generation ?? generation()) && !(owner && owner === writeOwner)) forget();
		if (!owner?.isCurrent() || at !== epoch) throw new NotSent('No account session');
		recall();
		return owner;
	}

	async function client(at?: number, fence?: Parameters<typeof account.capture>[0]) {
		const owner = await captureClientOwner(at, fence);
		return pendingPlaylistClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } });
	}

	/** Keeps what is sent until it is saved. A newer save of the same thing takes its place, whichever of them ends first. */
	async function keepDraft(mine: Draft[], send: (failed: () => void) => Promise<boolean>) {
		drafts = [...drafts.filter((one) => !mine.some(({ id, key }) => one.id === id && one.key === key)), ...mine];
		await send(() => mine.forEach((one) => {
			one.failed = true;
			// It was never sent. Without a mark, the next save would write it over whatever another device has changed since.
			one.from ??= heardMarks.get(one.id)?.[one.key] ?? [];
		}));
		drafts = drafts.filter((one) => one.failed || !mine.includes(one));
	}

	/** Another one after a change, but an older API without `cover_version` has `null` each time that there is no photo. Text has no such count, so text that was put back as it was looks unchanged. */
	const mark = (row: PlaylistSummary, key: Draft['key']) => key === 'cover' ? row.cover_version ?? row.cover_url : row[key];

	/** Keeps what a reply says the server has. */
	const markRow = (row: PlaylistSummary) =>
		heardMarks.set(row.id, { name: [mark(row, 'name')], description: [mark(row, 'description')], cover: [mark(row, 'cover')] });

	/** Keeps what the server can have after an edit of this page, so that a later one in the queue does not take it for a change of another device. */
	function markOwn(at: number, id: string, next: (had: Record<Draft['key'], readonly Mark[]>) => Partial<Record<Draft['key'], readonly Mark[]>>) {
		const had = heardMarks.get(id);
		if (had && at === epoch) heardMarks.set(id, { ...had, ...next(had) });
	}

	/** Whether this must not be sent again: it was saved, or another device has changed the same thing since, or nothing can tell about the photo. */
	const overtaken = ({ key, value, from }: Draft, held: PlaylistSummary) => (!!from && !from.includes(mark(held, key)))
		|| (key === 'cover' ? value === null && !held.cover_url : value === held[key]);

	/** Drops what must not be sent again. */
	const landed = (found: readonly PlaylistSummary[]) => (drafts = drafts.filter((one) => {
		const row = one.failed && found.find(({ id }) => id === one.id);
		return !row || !overtaken(one, row);
	}));

	/** Reads what the server has right before `mine` are sent, and returns which of them must not be. Without that answer nothing is sent, because nothing could tell later whether to send it again. */
	async function beforeSending(api: PlaylistClient, id: string, mine: readonly Draft[]) {
		const held = await api.readPlaylist(id), skip = mine.filter((one) => overtaken(one, held));
		// A failed write of the remaining fields must not restore a superseded draft.
		if (skip.length) drafts = drafts.filter((one) => !skip.includes(one));
		for (const one of mine) if (!skip.includes(one)) {
			const from = mark(held, one.key);
			// Without a count, no photo later can also mean that this one was saved and then removed.
			one.from = one.key === 'cover' && from === null ? [] : [from];
		}
		return skip;
	}

	const agreed = (id: string) => (disputed = new Set([...disputed].filter((other) => other !== id)));

	/** Takes up what was left without an answer before a reload, before another sign-in, or in another tab. */
	function recall() {
		const next = new Map([...storedAccess(), ...[...access].filter(([key]) => unstored.has(key))]);
		if (JSON.stringify([...next]) === JSON.stringify([...access])) return;
		// Another tab got its answer, and only a read tells what it was.
		disputed = new Set([...disputed, ...playlists.map(({ id }) => id).filter((id) => access.has(about(id)) && !next.has(about(id)))]);
		access = next;
	}

	/** `by` is the mark of the sign-in that sends a new change. */
	function note(id: string, said: boolean, sent: readonly SentAccess[], by = '') {
		recall();
		const next = new Map(access), key = about(id);
		if (sent.length) next.set(key, [said, ...sent]);
		else next.delete(key);
		access = next;
		unstored = new Set([...unstored, key].filter((one) => !storeAccess(one, access.get(one) ?? [said], by)));
	}

	/** Compares a playlist the server returned with its last word. If one unanswered edit asked for that, it has landed. If several did, any of them can still land. */
	function heard(playlist: PlaylistSummary): boolean {
		const { id, is_public } = playlist, [said, ...before] = access.get(about(id)) ?? [is_public], asked = (one: SentAccess) => one[1] === is_public;
		if (said === is_public) return false;
		recall();
		const [, ...sent] = access.get(about(id)) ?? [said];
		note(id, is_public, sent.filter(asked).length > 1 ? sent : sent.filter((one) => !asked(one)));
		patchRow(id, { is_public });
		told.set(id, ++replies);
		return before.some(asked);
	}

	function fail(cause: unknown, message: string) {
		if (cause instanceof DOMException && cause.name === 'AbortError') return;
		const requestId = cause instanceof ApiError && cause.status < 500 ? cause.requestId : undefined;
		return pushToast(cause instanceof EditionRejected ? 'This edition couldn’t be saved. Please try again later.' : message, { requestId });
	}

	/** `takeBack` removes the message that says so, once the Daylist is saved after all. */
	function notSaved(daylist: string, takeBack: () => void) {
		turnedUp(daylist);
		unsaved.set(daylist, takeBack);
	}

	function turnedUp(daylist: string | undefined) {
		if (!daylist) return;
		unsaved.get(daylist)?.();
		unsaved.delete(daylist);
	}

	const inSlot = (slot: string | undefined) => slot ? playlists.find(({ daylist }) => daylist === slot) : undefined;
	const tell = (slot: string | undefined) => void (slot && slots.set(slot, ++replies));
	const toldOf = (slot: string | undefined, since: number) => !!slot && (slots.get(slot) ?? 0) > since;
	const proven = (slot: string, since: number) => Math.max(proofs.get(slot) ?? 0, listed) > since;

	function settle(slot: string | undefined) {
		if (!slot) return;
		proofs.set(slot, ++replies);
		unsettled = new Set([...unsettled].filter((other) => other !== slot));
	}

	/** The server may have another playlist in this slot from now on, so what it was asked before proves nothing. */
	function shake(slot: string) {
		tell(slot);
		playlists.forEach(({ id, daylist }) => daylist === slot && told.set(id, ++replies));
		return replies;
	}

	/** The server keeps one playlist per slot, so when it has this one, the others of that slot are gone. */
	function replaceOthers({ id, daylist }: PlaylistSummary) {
		if (daylist) playlists = playlists.filter((row) => row.id === id || row.daylist !== daylist);
		tell(daylist);
	}

	/** Keeps the folder of a row the list has: a reply can still name one that is being deleted. */
	function put(id: string, playlist: PlaylistSummary | null) {
		const row = playlists.find((row) => row.id === id);
		if (playlist) {
			markRow(playlist);
			replaceOthers(playlist);
			settle(playlist.daylist);
		} else tell(row?.daylist);
		if (!playlist) playlists = playlists.filter((other) => other !== row);
		else if (row) patchRow(id, { ...playlist, folder_id: row.folder_id });
		else {
			playlists = [playlist, ...playlists];
			unlisted = new Set(unlisted).add(id);
		}
		turnedUp(playlist?.daylist);
	}

	/** True if a reply says something else about a playlist than the last one. Who can open it is then in doubt until another reply settles it. */
	function disagrees(id: string, found: PlaylistSummary | null = null): boolean {
		const row = playlists.find((row) => row.id === id);
		if (!row || !found) return !row !== !found;
		if (row.is_public !== found.is_public) disputed = new Set(disputed).add(id);
		return COMPARED.some((key) => row[key] !== found[key]);
	}

	/**
	 * A reply that overlaps an edit can predate it, so read once the last edit has settled. One that another reply overtook can be the older or the newer
	 * of the two, whichever was asked for first, so if they disagree it is asked for again.
	 */
	async function settled<T>(last: () => Promise<void> | undefined, read: () => Promise<T>, overtaken: (found: T, since: number) => boolean, signal?: AbortSignal): Promise<T> {
		const cancelled = signal && new Promise<never>((_, reject) => {
			signal.throwIfAborted();
			signal.addEventListener('abort', () => reject(signal.reason), { once: true });
		});
		for (;;) {
			const edit = last();
			await (cancelled ? Promise.race([edit, cancelled]) : edit);
			const since = replies, found = await read();
			if (last() === edit && !overtaken(found, since)) return found;
		}
	}

	/** Reads one playlist of this member. `null`: the server does not have it. It waits for the edits to that one only, so not for a save under way. */
	const ask = (api: PlaylistClient, id: string, signal?: AbortSignal) => settled(() => lanes.get(id), () => api.readPlaylist(id, signal).catch((cause) => {
		if (missing(cause)) return null;
		throw cause;
	}), (found, since) => (told.get(id) ?? 0) > since || (listed > since && disagrees(id, found)) || (toldOf(found?.daylist, since) && inSlot(found?.daylist)?.id !== id), signal);

	/** Takes in a reply about one playlist that no other reply or edit has overtaken. `null`: the server does not have it. */
	function learn(id: string, playlist: PlaylistDetail | null) {
		// Another tab can have stored a change since this one asked.
		recall();
		told.set(id, ++replies);
		agreed(id);
		put(id, playlist);
		if (!playlist) return;
		landed([playlist]);
		heard(playlist);
	}

	/** Songs are kept only of a playlist that was opened. */
	function learnSongs(id: string, order: readonly string[]) {
		if (tracks.get(id)?.join() !== order.join()) setTracks(id, order);
		confirmed.set(id, order);
	}

	/**
	 * Takes in the read that showed an edit without an answer to be saved, because it can also show what another device has changed.
	 * `alone` is false while other edits to the playlist are under way: the read does not have those, so it is read again after them.
	 */
	async function reconcile(at: number, found: PlaylistDetail, since: number, alone: boolean) {
		const { id, daylist } = found, take = (playlist: PlaylistDetail | null) => {
			learn(id, playlist);
			if (playlist && tracks.has(id)) { learnSongs(id, playlist.entries.map(row => row.id)); setEntries(id, playlist.entries); }
		};
		if (alone && (told.get(id) ?? 0) <= since && listed <= since && !toldOf(daylist, since)) return take(found);
		// Until then, it is not certain who can open it.
		disagrees(id, found);
		try {
			const playlist = await ask(await client(at), id);
			if (current(at)) take(playlist);
		} catch {
			if (current(at)) await refresh();
		}
	}

	/** `slot` is what the save asked for: an older API does not say it in its answer. It is `proof` if nothing else was learned while it was under way. */
	function take(row: PlaylistSummary, slot: string | undefined, proof = true) {
		markRow(row);
		replaceOthers(row);
		playlists = [row, ...playlists.filter(({ id }) => id !== row.id)];
		unlisted = new Set([...unlisted].filter((id) => id !== row.id));
		tell(slot);
		if (proof) settle(slot);
		turnedUp(slot);
		return row;
	}

	/**
	 * Which playlist a slot has when two answers about it disagree. The server can take saves in either order, with a deletion in between, so the order tells nothing.
	 * Only a playlist that the server says it has is an answer: that one is gone does not mean that the other is there.
	 */
	async function settleSlot(row: PlaylistSummary, slot: string, at: number): Promise<PlaylistSummary | undefined> {
		/** `undefined`: no answer. */
		const has = (id: string) => client(at).then((api) => ask(api, id)).then((found) => !!found, () => undefined);
		const drop = (id: string) => {
			told.set(id, ++replies);
			put(id, null);
		};
		const shown = inSlot(slot), agreed = shown?.id === row.id;
		if (agreed && !unsettled.has(slot)) return take(row, slot, false);
		const since = shake(slot), other = agreed ? undefined : shown;
		const here = await has(row.id), there = here || !other ? undefined : await has(other.id);
		if (!current(at)) return;
		if (here) return take(row, slot);
		if (other && there === false) drop(other.id);
		if (here === false || there) drop(row.id);
		if (there) settle(slot);
		const kept = inSlot(slot);
		if (proven(slot, since)) return kept;
		if (here === undefined && kept?.id !== row.id) {
			markRow(row);
			playlists = [row, ...playlists];
		}
		if (here === undefined || kept) unsettled = new Set(unsettled).add(slot);
	}

	/** While a change can still land, the list is read again, less and less often. */
	function watch() {
		clearTimeout(recheck);
		if (!rows.some(({ pending }) => pending === 'Visibility unknown')) recheckAfter = RECHECK_MS;
		else {
			recheck = setTimeout(() => void refresh(), recheckAfter);
			recheckAfter = Math.min(2 * recheckAfter, MAX_RECHECK_MS);
		}
	}

	async function settledClient(at: number) {
		for (let turn = 0; turn < 3; turn++) {
			await signInSettled();
			account.prepare();
			if (checking) await checking;
			if (at !== epoch) throw new DOMException('Account session ended', 'AbortError');
			const before = generation();
			const owner = await account.capture({ readOnly });
			if (at !== epoch) throw new DOMException('Account session ended', 'AbortError');
			if (owner) {
				recall();
				return pendingPlaylistClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } });
			}
			const after = generation();
			const busy = !(await authLockFree());
			if (!busy && (!after || after === before)) {
				throw !after && readOnly ? new MissingSessionError('No account session') : new Error('No account session');
			}
		}
		throw new Error('No account session');
	}

	async function readLibrary(at: number): Promise<void> {
		const api = await settledClient(at);
		const library = await settled(() => edits, () => api.listPlaylists(), (found, since) => [...told]
			.filter(([id, at]) => at > since && disagrees(id, found.playlists.find((row) => row.id === id))).length > 0);
		if (!current(at)) return;
		({ playlists, folders } = library);
		reconcileCreates();
		playlists.forEach(markRow);
		landed(playlists);
		unlisted = new Set();
		unsettled = new Set();
		playlists.forEach(({ daylist }) => turnedUp(daylist));
		listed = ++replies;
		// Another tab can have stored a change since this one asked.
		recall();
		disputed = new Set();
		playlists.forEach(heard);
		// Only a list from after the end of a sign-in has all that it could change.
		if (await settleAccess(playlists.map(({ id }) => id), (by) => api.isSignInOver(by)) && at === epoch) return readLibrary(at);
	}

	function refresh(): Promise<void> {
		const at = epoch;
		return (refreshing ??= (async () => {
			try {
				await readLibrary(at);
			} catch {
				account.prepare();
			} finally {
				if (at === epoch) {
					refreshing = undefined;
					watch();
				}
			}
		})());
	}

	async function load(): Promise<void> {
		account.prepare();
		void registerSignOutWorker();
		if (phase.kind === 'loaded') return;
		const at = epoch;
		await (loading ??= (async () => {
			phase = { kind: 'loading' };
			try {
				await readLibrary(at);
				if (at !== epoch) return;
				restoreEnhancements();
				restoreCreates();
				reconcileCreates();
				phase = { kind: 'loaded' };
				void registerSignOutWorker();
				watch();
				void importLegacy();
			} catch (cause) {
				if (!current(at)) return;
				phase = cause instanceof MissingSessionError || (cause instanceof ApiError && cause.status === 401)
					? { kind: 'failed', reason: 'auth' }
					: { kind: 'failed', reason: 'error', ...(cause instanceof ApiError && cause.paywall?.kind === 'terminal' && { paywall: cause.paywall }), reference: cause instanceof ApiError ? cause.requestId : undefined };
			} finally {
				if (at === epoch) loading = undefined;
			}
		})());
	}

	async function importLegacy() {
		if (phase.kind !== 'loaded') return;
		const at = epoch;
		try {
			const { confirmSignIn, ensureLibraryScope, forget, lockOwn, openOwn } = await import('./scope.js');
			if (hasUnsent()) await ensureLibraryScope();
			saved.sync();
			await saved.settled();
			// A playlist that went to another account cannot be taken back, so a tab that cannot prove whose it is keeps it.
			const { signIn, key, legacyPlaylists: own } = saved, owner = await account.capture({ readOnly: true });
			if (!current(at) || !owner || !signIn || !key || !(own.length || hasUnsent())) return;
			// Until the server answers, only this browser can have them, and by then someone else can be signed in here. So they are locked first.
			const open = own.filter(({ locked }) => !locked);
			if (open.length) {
				await lockOwn(owner, key, signIn, open);
				saved.locked(open.map(({ id }) => id));
			}
			const opened = await openOwn(owner), playlists = [...new Map([...opened.flatMap((parcel) => parcel.playlists), ...own].map((playlist) => [playlist.id, playlist])).values()];
			const parts: LocalPlaylist[][] = [];
			let size = 0;
			for (const { id, title, trackIds } of playlists) {
				const row = { local_id: id, name: cleanName(title) || 'My playlist', track_mbids: trackIds.filter(isMbid) };
				const bytes = JSON.stringify(row).length;
				if (!parts.length || size + bytes > 200_000) {
					parts.push([]);
					size = 0;
				}
				parts[parts.length - 1]!.push(row);
				size += bytes;
			}
			// The proof can be from before the cookie of someone else came. It can also come later, so each upload names whose it is and the server refuses it.
			if (!parts.length || await confirmSignIn() !== signIn || !current(at)) return;
			for (const part of parts) {
				await queue((api) => api.importPlaylists(part, signIn));
				if (!current(at)) return;
				const ids = part.map(({ local_id }) => local_id);
				await forget(signIn, ids, opened);
				saved.dropLegacy(ids);
			}
			await refresh();
		} catch {}
	}

	/** Sends an edit as the account that made it, after the earlier ones to the same playlist, or only after those in `lane`. */
	function write<T>(send: (api: PlaylistClient) => Promise<T>, id?: string, lane = id): Promise<T> {
		const at = epoch, answered = () => { if (at === epoch) setUnanswered(unanswered - 1); };
		// Before `queue`, which can find out that this account has gone and then starts the count again.
		setUnanswered(unanswered + 1);
		const run = queue(send, id, lane);
		void run.then(answered, answered);
		return run;
	}

	/** Batch replies include the playlist state at the time of the mutation. */
	async function writeBatch<T extends PlaylistDetail>(send: (api: PlaylistClient) => Promise<T>, id: string, at: number) {
		const run = write(async (api) => {
			const since = replies;
			try {
				return { playlist: await send(api), since };
			} catch (cause) {
				if (at === epoch && !refused(cause) && !missing(cause)) confirmed.delete(id);
				throw cause;
			}
		}, id);
		const mine = lanes.get(id);
		const { playlist, since } = await run;
		if (!current(at)) return;
		const alone = lanes.get(id) === mine && !waiting.some((ask) => ask.id === id);
		await reconcile(at, playlist, since, alone);
		return playlist;
	}

	/** Like `write`, for what the browser keeps until the server has it. Leaving the page does not lose that. */
	function queue<T>(send: (api: PlaylistClient) => Promise<T>, id?: string, lane = id): Promise<T> {
		const at = epoch;
		account.prepare();
		if (at !== epoch || checking) return Promise.reject(new NotSent('No account session'));
		void registerSignOutWorker();
		const gen = generation();
		if (gen && (storageOwner()[0] !== gen || cachedSessionBinding(gen))) void captureSessionBinding(gen);
		const entry: PendingWriteEntry = { at, id, lane, send, started: false };
		activeWrites.push(entry);
		pendingWrites += 1;
		const before = writeOwner;
		const captured = captureClientOwner(at), others = edits, earlier = id && lanes.get(id);
		const run = Promise.allSettled([captured, lane && lanes.get(lane)]).then(async () => {
			account.prepare();
			if (checking) await checking;
			if (at !== epoch) throw new NotSent('No account session');
			const original = await captured.catch((cause) => {
				if (writeOwner === before || !writeOwner?.isCurrent()) throw cause;
			});
			const currentOwner = original?.isCurrent() ? original : writeOwner;
			if (!currentOwner?.isCurrent()) throw new NotSent('No account session');
			const { signal } = writeLifetime;
			// A dispatched request keeps its response through a failed link.
			// Retiring the playlist epoch still aborts it on a real switch.
			const liveOwner = () => currentOwner.isCurrent() ? currentOwner : writeOwner;
			const owner: AccountSession = {
				get generation() { return liveOwner()?.generation ?? currentOwner.generation; },
				signal,
				isCurrent: () => !signal.aborted && !!liveOwner()?.isCurrent(),
				run: async (work) => signal.aborted ? undefined : liveOwner()?.run(work)
			};
			const binding = cachedSessionBinding(currentOwner.generation) ?? undefined;
			const wire = makeWireFetch(at, signal, entry, binding);
			return send(pendingPlaylistClient({
				baseUrl: PUBLIC_API_BASE_URL,
				session: { owner },
				fetchFn: async (input, init) => {
					try {
						return await wire(input, init);
					} finally {
						account.prepare();
						if (checking) await checking;
					}
				}
			}));
		});
		const done = run.then(
			() => {
				if (at === epoch) {
					if (pendingWrites > 0) pendingWrites -= 1;
					activeWrites = activeWrites.filter((item) => item !== entry);
				}
			},
			(cause) => {
				if (at === epoch) {
					if (pendingWrites > 0) pendingWrites -= 1;
					activeWrites = activeWrites.filter((item) => item !== entry);
					writeRejections += 1;
					if (isTransportFailure(cause)) writeFailureEpoch += 1;
				}
			}
		);
		if (id) lanes.set(id, Promise.all([done, earlier]).then(() => {}));
		if (lane && lane !== id) lanes.set(lane, done);
		edits = done.then(() => others);
		return run;
	}

	const patchRow = (id: string, change: Partial<PlaylistSummary>) =>
		(playlists = playlists.map((row) => (row.id === id ? { ...row, ...change } : row)));

	/** Sends a create or duplicate with a new key, or with the key it had when it failed. */
	async function once(request: readonly unknown[], match: string, send: (key: string) => Promise<PlaylistSummary>): Promise<PlaylistSummary> {
		const at = epoch, asked = JSON.stringify(request);
		const key = [...creates].find(([key, value]) => value === asked && !sending.has(key))?.[0] ?? crypto.randomUUID();
		creates.set(key, asked);
		if (!expected.has(key)) expected.set(key, {
			signature: match, seen: playlists.filter((row) => signature(row) === match).map(({ id }) => id)
		});
		sending.add(key);
		saveCreates();
		let answered = false;
		try {
			const row = await send(key);
			answered = true;
			return row;
		} catch (cause) {
			// Auth refresh, timeout, early-data and rate-limit responses can be retried.
			answered = cause instanceof ApiError && cause.status >= 400 && cause.status < 500 &&
				![401, 408, 425, 429].includes(cause.status);
			throw cause;
		} finally {
			sending.delete(key);
			if (answered && current(at)) {
				creates.delete(key);
				expected.delete(key);
				saveCreates();
			}
		}
	}

	/** Reads the library again after a failed edit, because the server may have made it. */
	async function recover(at: number, cause: unknown, message: string, id?: string, daylist?: string) {
		if (!current(at)) return;
		const takeBack = fail(cause, message);
		if (daylist && takeBack) notSaved(daylist, takeBack);
		if (id) dropTracks(id);
		await refresh();
	}

	/** True for an edit to a row this library does not have: the account before had it, or another device deleted it. */
	function gone(id: string, message: string) {
		if (checking) return true;
		if ([...playlists, ...folders].some((row) => row.id === id)) return false;
		if (phase.kind === 'loaded') {
			dropTracks(id);
			pushToast(message);
		}
		return true;
	}

	/** Takes back the bare reference that every 5xx reply shows, until it is known whether the edit failed. */
	function hideReference(reference: string | undefined) {
		onToasts((toasts) => toasts.forEach(({ id, message, requestId }) => {
			if (reference && !message && requestId === reference) dismissToast(id);
		}))();
	}

	/** Shows the edit at once. One with `says` changes who has access, so it shows only that until the server confirms it. */
	async function change(
		message: string, show: () => unknown, send: (api: PlaylistClient) => Promise<unknown>, id: string, after?: () => unknown,
		{ lane, says, check, failed }: { lane?: string; says?: PlaylistSummary['pending']; check?: Check; failed?: () => void } = {}
	): Promise<boolean> {
		const last = waiting.filter((ask) => ask.id === id && (ask.says === 'Deleting…') === (says === 'Deleting…')).at(-1);
		if (gone(id, message) || (says && last?.says === says)) return false;
		const at = epoch, ask = { id, says };
		changes.set(id, (changes.get(id) ?? 0) + 1);
		if (creates.size) saveCreates();
		let notice = message, shown: { found: PlaylistDetail; since: number } | undefined;
		const settle = () => (waiting = waiting.filter((other) => other !== ask));
		/** A reply can fail or get lost after the server has saved, so ask what it holds before the next edit goes out. */
		const verified = async (api: PlaylistClient) => {
			await check?.sending?.(api);
			const answered = (saved: boolean) => current(at) && check?.answered?.(saved);
			try {
				await send(api);
				answered(true);
			} catch (cause) {
				if (refused(cause)) answered(false);
				if (!check || refused(cause) || !current(at)) throw cause;
				const reference = cause instanceof ApiError ? cause.requestId : undefined;
				hideReference(reference);
				const since = replies, found = await api.readPlaylist(id).catch((failed) => (missing(failed) ? null : undefined));
				if (found !== undefined && check.saved(found)) {
					if (found && !says) shown = { found, since };
					return;
				}
				// The old state proves nothing while the write can still finish.
				if (found === undefined || !missing(cause)) notice = check.unsure;
				else answered(false);
				// The message about any other answer has the reference in it.
				if (current(at) && !missing(cause)) showRequestReference(reference);
				throw cause;
			}
		};
		if (says) waiting = [...waiting, ask];
		else show();
		try {
			const sent = write(verified, id, lane), mine = lanes.get(id);
			await sent;
			if (!current(at)) return false;
			if (shown) void reconcile(at, shown.found, shown.since, lanes.get(id) === mine && !waiting.some((ask) => ask.id === id));
			if (says) {
				await show();
				if (!current(at)) return false;
				settle();
			}
			await after?.();
			return true;
		} catch (cause) {
			if (current(at)) settle();
			failed?.();
			await recover(at, cause, notice, id);
			return false;
		}
	}

	/** Sends an edit to the songs of a playlist. `next` is what it makes of the order there. */
	async function sendTracks(id: string, send: (order?: readonly string[]) => Promise<void>, next: (order: readonly string[]) => readonly string[]) {
		const at = epoch, order = confirmed.get(id);
		try {
			await send(order);
			if (order && at === epoch) confirmed.set(id, next(order));
		} catch (cause) {
			if (at === epoch && !refused(cause) && !missing(cause)) confirmed.delete(id);
			throw cause;
		}
	}

	function freeName(base: string) {
		const taken = new Set(playlists.map((row) => row.name));
		let n = 1;
		while (taken.has(n === 1 ? base : `${base} ${n}`)) n++;
		return n === 1 ? base : `${base} ${n}`;
	}

	const nameOf = (id: string) => playlists.find((row) => row.id === id)?.name ?? 'your playlist';

	function newName() {
		const taken = new Set(playlists.map((row) => row.name));
		let n = playlists.length + 1;
		while (taken.has(`My playlist #${n}`)) n++;
		return `My playlist #${n}`;
	}

	return {
		get state(): PlaylistLibraryState {
			return checking ? { kind: 'loading' } : phase.kind === 'loaded' ? { kind: 'loaded', playlists: rows, folders } : phase;
		},
		get playlists() { return checking ? [] : rows; },
		get folders() { return checking ? [] : folders; },
		get status() { return phase.kind === 'loaded' ? 'ready' : phase.kind === 'failed' ? 'error' : phase.kind; },
		get: (id: string) => checking ? undefined : rows.find((row) => row.id === id),
		isListed: (id: string) => !unlisted.has(id),
		isUnsettled: (slot: string) => unsettled.has(slot),
		/** Reads the list again if this slot is still in doubt. Until there is a first list, `load` does that. */
		recheck: (slot: string) => void (phase.kind === 'loaded' && unsettled.has(slot) && refresh()),
		/** Says that a save of this slot was never sent. */
		notSent: (slot: string) => notSaved(slot, pushToast('We couldn’t make that playlist. Try again.')),
		get paywall() { return phase.kind === 'failed' ? phase.paywall ?? null : null; },
		freeName,
		load,
		client,
		/** Settles once every outstanding edit has an answer, also one made meanwhile. Undefined if no edit is in flight. */
		answered: () => pendingWrites > 0 && edits ? (async () => { for (let last; last !== edits;) await (last = edits); })() : undefined,
		writeFailures: () => writeFailureEpoch,
		writeRejections: () => writeRejections,
		entriesOf: (id: string): readonly PlaylistEntry[] | undefined => checking ? [] : entries.get(id),
		tracksOf: (id: string): readonly string[] | undefined => { const list = checking ? undefined : entries.get(id); return list && recordings(list); },
		holds: (id: string, mbid: RecordingId) => !checking && (entries.get(id)?.some((entry) => entry.track_mbid === mbid) ?? false),

		async read(id: string, signal?: AbortSignal): Promise<PlaylistRead | null> {
			const api = await client(undefined, PLAYLIST_READ_FENCE), at = epoch;
			void captureSessionBinding();
			const playlist = await ask(api, id, signal);
			if (at !== epoch) throw new Error('No account session');
			learn(id, playlist);
			if (playlist) {
				void captureSessionBinding();
				learnSongs(id, playlist.entries.map(row => row.id));
				setEntries(id, playlist.entries);
				if (await settleAccess([id], (by) => api.isSignInOver(by)) && at === epoch) return this.read(id, signal);
				return { own: true, playlist };
			}
			try {
				return { own: false, playlist: await api.readPublicPlaylist(id, signal) };
			} catch (cause) {
				if (missing(cause)) return null;
				throw cause;
			}
		},

		async recommendations(id: string, signal?: AbortSignal): Promise<ListedTrack[]> {
			const body = await (await client(epoch)).playlistRecommendations(id, 20, signal) as { tracks?: unknown } | null;
			return parseTracks(body?.tracks);
		},

		/** A playlist already saved from the `daylist` slot comes back as it is, with its own songs. `done` runs only while the account that asked is still signed in. */
		async create(options: { name?: string; tracks?: readonly (string | NewSong)[]; folder?: string; daylist?: string } = {}, done?: (row: PlaylistSummary) => void): Promise<PlaylistSummary | undefined> {
			if (options.folder && gone(options.folder, 'We couldn’t make that playlist.')) return;
			const at = epoch, since = replies, slot = options.daylist;
			try {
				const songs = songsOf(options.tracks), track_mbids = songs.map((song) => song.track_mbid);
				const name = options.name ?? newName();
				const input = { name, ...(track_mbids.length && payload(songs)), ...(options.folder && { folder_id: options.folder }) };
				// The server keeps one playlist per slot without a key.
				const made = await (slot ? write((api) => api.createPlaylist(input, slot))
					: once([input], signature({ name, folder_id: options.folder ?? null, track_count: track_mbids.length, description: '' }), (request_key) => write((api) => api.createPlaylist({ ...input, request_key }))));
				if (!current(at)) return;
				const row = slot && toldOf(slot, since) ? await settleSlot(made, slot, at) : take(made, slot);
				if (!row || !current(at)) return;
				if (!slot) setTracks(row.id, track_mbids);
				if (!slot) setEntries(row.id, songs.map(entryOf));
				done?.(row);
				return row;
			} catch (cause) {
				let message = 'We couldn’t make that playlist.';
				if (slot && current(at)) {
					// Its answer can be lost after the server has saved. One that was refused changed nothing.
					const lost = !refused(cause), contested = lost && toldOf(slot, since), failed = lost ? shake(slot) : replies;
					await refresh();
					const opened = current(at) ? inSlot(slot) : undefined;
					if (opened && listed <= failed && (contested || unlisted.has(opened.id))) await this.read(opened.id).catch(() => {});
					// A newer save can have been answered during that read.
					const kept = current(at) ? inSlot(slot) : undefined, known = proven(slot, failed);
					if (kept && (known || !(contested || unlisted.has(kept.id) || unsettled.has(slot)))) {
						done?.(kept);
						return kept;
					}
					if (lost && !known && current(at)) {
						unsettled = new Set(unsettled).add(slot);
						if (contested) message = 'We couldn’t check whether that playlist was saved.';
					}
				}
				await recover(at, cause, message, undefined, slot);
			}
		},

		/** What Edit details sent and the server did not save. */
		unsavedDetails: (id: string): PlaylistDetails => checking ? {} : Object.fromEntries(drafts.filter((one) => one.id === id && one.failed).map(({ key, value }) => [key, value])),
		/** Drops only what the dialog opened with: another save can have failed behind it. */
		discardDetails: (id: string, restored: PlaylistDetails) => void (drafts = drafts.filter((one) =>
			one.id !== id || !one.failed || !(one.key in restored) || one.value !== restored[one.key as keyof PlaylistDetails])),

		/** `restored` is what the dialog opened with from an earlier save. */
		saveDetails(id: string, details: PlaylistDetails, restored: PlaylistDetails = {}) {
			const mine = (Object.keys(details) as Draft['key'][]).flatMap((key): Draft[] => {
				const value = details[key], last = drafts.find((one) => one.id === id && one.key === key && one.failed && one.value === value);
				// What is no longer kept was saved or changed elsewhere while the dialog was open.
				return value === undefined || (value === restored[key] && !last) ? [] : [{ id, key, value, failed: false, from: last?.from }];
			});
			// Both take their turn now, so a cover chosen later cannot be overtaken by this one.
			const texts = mine.filter(({ key }) => key !== 'cover'), cover = mine.find(({ key }) => key === 'cover');
			if (texts.length) void keepDraft(texts, (failed) => this.update(id, Object.fromEntries(texts.map(({ key, value }) => [key, value])), failed, texts));
			if (cover) void keepDraft([cover], (failed) => this.setCover(id, cover.value as Blob | null, failed, cover));
		},

		/** `failed` runs as soon as the edit is known not to be saved, before the library is read again. With `drafts`, only those go out that must not be left out. */
		update(id: string, patch: PlaylistPatch, failed?: () => void, drafts?: readonly Draft[]) {
			const name = patch.name === undefined ? undefined : cleanName(patch.name);
			if (name === '') return Promise.resolve(false);
			let next = { ...patch, ...(name !== undefined && { name }) }, skipped = false;
			const message = 'We couldn’t save that change.', show = () => patchRow(id, { ...next, updated_at: now() });
			let signIn: string | undefined;
			const asked = epoch, own = (saved: boolean) => markOwn(asked, id, (had) => Object.fromEntries((['name', 'description'] as const)
				.flatMap((key) => next[key] === undefined ? [] : [[key, saved ? [next[key]] : [...had[key], next[key]]]])));
			const send = async (api: PlaylistClient) => {
				if (!Object.keys(next).length) return;
				try {
					await api.patchPlaylist(id, next, signIn);
					own(true);
				} catch (cause) {
					// It can have been saved all the same.
					if (!refused(cause)) own(false);
					throw cause;
				}
			};
			const { is_public } = patch, unsure = 'We couldn’t check whether that change was saved.';
			if (is_public === undefined) return change(message, show, send, id, () => skipped ? refresh() : undefined, { failed, check: {
				saved: (found) => !!found && Object.entries(next).every(([key, value]) => found[key as keyof PlaylistPatch] === value), unsure,
				sending: drafts && (async (api) => {
					const skip = await beforeSending(api, id, drafts);
					skipped = skip.length > 0;
					next = Object.fromEntries(Object.entries(next).filter(([key]) => !skip.some((one) => one.key === key)));
				})
			} });
			const at = epoch, ask = crypto.randomUUID(), known = (): PlaylistAccess => {
				// Another tab can have stored a change since this one last looked.
				recall();
				return access.get(about(id)) ?? [playlists.find((row) => row.id === id)?.is_public ?? is_public];
			};
			// Who can open it does not depend on the other edits, so it does not wait for them.
			return change(message, show, send, id, () => {
				if (access.get(about(id))?.flat().includes(!is_public)) pushToast('That change was saved, but an earlier one could still undo it.');
			}, {
				lane: `access ${id}`, says: is_public ? 'Making public…' : 'Making private…',
				check: {
					saved: (found) => !!found && current(at) && heard(found) && found.is_public === is_public,
					unsure,
					async sending(api) {
						// What it leaves without an answer is told by what became of its sign-in, so without that it is not sent.
						const { confirmSignIn, signInMark } = await import('./scope.js');
						signIn = (await confirmSignIn()) ?? undefined;
						if (!signIn) throw new Error('No account session');
						const by = await signInMark(signIn);
						// This one is to be the last word, so an earlier sign-in that could still change it ends now. What it has changed by then is read first.
						if (access.has(about(id))) {
							await settleAccess([id], (by) => api.isSignInOver(by, true));
							const found = await api.readPlaylist(id).catch(() => null);
							if (found && current(at)) heard(found);
						}
						if (!current(at)) return;
						const [said, ...sent] = known();
						note(id, said, [...sent, [ask, is_public]], by);
					},
					answered(saved) {
						const [said, ...sent] = known();
						note(id, saved ? is_public : said, sent.filter(([name]) => name !== ask));
						if (saved) agreed(id);
					}
				}
			});
		},

		remove(id: string, done?: () => unknown): Promise<boolean> {
			const at = epoch;
			return change('We couldn’t delete that playlist.', async () => {
				await done?.();
				if (!current(at)) return;
				tell(playlists.find((row) => row.id === id)?.daylist);
				playlists = playlists.filter((row) => row.id !== id);
				dropTracks(id);
			}, (api) => api.deletePlaylist(id), id, undefined, {
				lane: `copy ${id}`, says: 'Deleting…',
				check: { saved: (found) => !found, unsure: 'We couldn’t check whether that playlist was deleted.' }
			});
		},

		async duplicate(id: string, done?: (row: PlaylistSummary) => void): Promise<PlaylistSummary | undefined> {
			if (gone(id, 'We couldn’t duplicate that playlist.')) return;
			const at = epoch;
			try {
				const source = playlists.find((row) => row.id === id)!;
				const match = signature({ ...source, name: [...source.name].slice(0, 93).join('') + ' (copy)' });
				const made = once(['duplicate', id, changes.get(id)], match, (key) => write((api) => api.duplicatePlaylist(id, key), id));
				lanes.set(`copy ${id}`, lanes.get(id)!);
				const row = await made;
				if (!current(at)) return;
				take(row, undefined);
				done?.(row);
				return row;
			} catch (cause) {
				await recover(at, cause, refused(cause) || missing(cause) || cause instanceof NotSent ? 'We couldn’t duplicate that playlist.'
					: 'We couldn’t check whether that playlist was duplicated.');
			}
		},

		async add(id: string, ids: readonly (RecordingId | NewSong)[]): Promise<boolean> {
			const songs = songsOf(ids), mbids = songs.map((song) => song.track_mbid);
			const subset = (keys: string[]) => payload(songs.filter((song) => keys.includes(song.track_mbid)));
			if (!mbids.length) {
				pushToast('That song can’t go in a playlist.');
				return false;
			}
			const message = 'We couldn’t add that song.', have = tracks.get(id);
			const held = new Set(entries.get(id)?.map((row) => row.track_mbid));
			const unseen = have ? mbids.filter((mbid) => !held.has(mbid)) : mbids;
			if (!have || unseen.length === mbids.length) {
				return change(message, () => {
					if (have) {
						setTracks(id, [...have, ...unseen]);
						patchRow(id, { track_count: (playlists.find((row) => row.id === id)?.track_count ?? 0) + unseen.length });
					}
				}, (api) => sendTracks(id, () => api.addPlaylistTracks(id, subset(unseen)), (order) => [...new Set([...order, ...unseen])]), id, () => {
					pushToast(`Added to ${nameOf(id)}`);
					void refresh();
				});
			}
			if (gone(id, message)) return false;
			const at = epoch;
			if (unseen.length) {
				setTracks(id, [...have, ...unseen]);
				patchRow(id, { track_count: (playlists.find((row) => row.id === id)?.track_count ?? 0) + unseen.length });
			}
			let sent = false;
			try {
				// Another device can have removed the song since this page read the playlist, so ask in the same write lane as later edits.
				const run = write(async (api) => {
					const since = replies, found = await api.readPlaylist(id);
					if (!current(at) && !signOutHold?.resumingEpochs.get(at)) return;
					const fresh = mbids.filter((mbid) => !found.entries.some(e => e.track_mbid === mbid));
					if (!fresh.length) return { added: false, playlist: { ...found, track_count: found.entries.length }, since };
					sent = true;
					await sendTracks(id, () => api.addPlaylistTracks(id, subset(fresh)), (order) => [...new Set([...order, ...fresh])]);
					const track_mbids = [...found.track_mbids, ...fresh];
					const entries = [...found.entries, ...fresh.map(key => entryOf(songs.find(s => s.track_mbid === key)!))];
					return { added: true, playlist: { ...found, entries, track_mbids, track_count: entries.length }, since };
				}, id);
				const mine = lanes.get(id);
				const result = await run;
				if (!current(at) || !result) return false;
				const alone = lanes.get(id) === mine && !waiting.some((ask) => ask.id === id);
				if (alone || result.playlist.entries.map((row) => row.id).join() !== [...have, ...unseen].join()) {
					void reconcile(at, result.playlist, result.since, alone);
				}
				if (!result.added) {
					pushToast(`Already in ${nameOf(id)}`);
					return true;
				}
				pushToast(`Added to ${nameOf(id)}`);
				void refresh();
				return true;
			} catch (cause) {
				if (sent || unseen.length || missing(cause)) await recover(at, cause, message, id);
				else if (current(at)) fail(cause, message);
				return false;
			}
		},

		async enhanceTracks(id: string, suggest: () => Promise<readonly (string | NewSong)[]>, owner?: AccountSession) {
			account.prepare();
			const at = epoch, isCurrent = () => current(at) && (!owner || owner.isCurrent());
			const message = 'We couldn’t enhance this playlist. Try again.';
			if (!isCurrent() || gone(id, message)) return;
			const pending = enhancements.get(id);
			const batch = pending ?? { key: crypto.randomUUID(), busy: false };
			if (batch.busy) return;
			batch.busy = true;
			enhancements.set(id, batch);
			try {
				batch.songs ??= await suggest();
				if (!isCurrent()) return;
				if (!batch.songs.length) {
					enhancements.delete(id);
					pushToast('We have no new songs to suggest for this playlist yet.');
					return;
				}
				const songs = batch.songs;
				saveEnhancements();
				const result = await writeBatch((api) => {
					if (!isCurrent()) throw new NotSent('No account session');
					return api.enhancePlaylistTracks(id, payload(songsOf(songs)), batch.key);
				}, id, at);
				if (!result || !isCurrent()) return;
				enhancements.delete(id);
				saveEnhancements();
				return {
					added: result.added_mbids,
					undo: async () => {
						if (!isCurrent()) return;
						try {
							await writeBatch((api) => {
								if (!isCurrent()) throw new NotSent('No account session');
								return api.undoPlaylistEnhance(id, batch.key);
							}, id, at);
						} catch (cause) {
							if (isCurrent()) fail(cause, 'We couldn’t undo Enhance. Try again.');
						}
					}
				};
			} catch (cause) {
				if (!isCurrent()) return;
				// A refused retry can still have an earlier attempt in flight.
				if (!batch.songs || missing(cause) || (!pending && refused(cause))) {
					enhancements.delete(id);
					saveEnhancements();
				}
				fail(cause, message);
			} finally {
				batch.busy = false;
			}
		},

		/** Chooses which of its release's places a row plays, for a song the release lists more than once. */
		placeTrack(id: string, entry: string, place: Place) {
			const have = entries.get(id), row = have?.find((item) => item.id === entry);
			if (!have || !row?.track_mbid || !row.release_mbid) return Promise.resolve(false);
			const song = { track_mbid: row.track_mbid, release_mbid: row.release_mbid, seen: row.place ?? null, place };
			return change('We couldn’t save that choice.', () => setEntries(id, have.map((item) => (item === row ? { ...row, place } : item))),
				(api) => api.placePlaylistTrack(id, entry, song), id);
		},

		removeTrack(id: string, mbid: string) {
			const at = epoch, have = tracks.get(id), without = (order: readonly string[]) => order.filter((entry) => entry !== mbid);
			let before: readonly string[] | undefined;
			return change('We couldn’t remove that song.', () => {
				if (have) setTracks(id, without(have));
				patchRow(id, { track_count: Math.max(0, (playlists.find((row) => row.id === id)?.track_count ?? 1) - 1) });
			}, (api) => {
				before = confirmed.get(id);
				return sendTracks(id, () => api.removePlaylistTrack(id, mbid), without);
			}, id, undefined, {
				check: {
					saved(found) {
						if (!found || found.entries.some(row => row.id === mbid)) return false;
						// A move that is queued now was made from this order, so the server has to refuse it if another device has saved a newer one.
						if (before && current(at)) confirmed.set(id, without(before));
						return true;
					},
					unsure: 'We couldn’t check whether that song was removed.'
				}
			});
		},

		/** Makes the playlist from a file, or finds the one this file already made. `api` belongs to the account that saw the preview. */
		async importExport(source: string, name: string, rows: readonly ImportRow[], api: PlaylistClient, receipt: string): Promise<{ id: string; created: boolean } | undefined> {
			const at = epoch;
			try {
				const made = await write(() => api.confirmImport(source, cleanName(name) || 'Imported playlist', rows, receipt));
				if (!current(at)) return;
				await refresh();
				return current(at) ? made : undefined;
			} catch (cause) {
				await recover(at, cause, 'We couldn’t import that playlist.');
			}
		},

		reorderTracks(id: string, order: readonly string[], from?: readonly string[]) {
			return change('We couldn’t save the new order.', () => setTracks(id, order), (api) => sendTracks(id, (known) => api.reorderPlaylistTracks(id, order, from ?? known), () => order), id);
		},

		/** With a `draft`, a photo that was sent before and has landed is not sent again: it can have been removed on another device since. */
		setCover(id: string, cover: Blob | null, failed?: () => void, draft?: Draft) {
			const at = epoch;
			let done = false;
			return change('We couldn’t save the cover.', () => {}, async (api) => {
				if (done) return;
				await api.writePlaylistCover(id, cover);
				// The count goes up by one. If it went up by more, another device has changed the photo too. Without an answer, one more can be of either device.
				markOwn(at, id, (had) => ({ cover: (draft?.from ?? had.cover).flatMap((from) => typeof from === 'number' ? [from + 1] : cover ? [] : [null]) }));
			}, id, () => {
				if (!cover && !done) patchRow(id, { cover_url: null });
				return refresh();
			}, {
				failed,
				check: {
					// Another device can set a cover too, so a new address does not show that this one was saved. No cover at all does show a removal.
					saved: (found) => !cover && !!found && !found.cover_url, unsure: 'We couldn’t check whether the cover was saved.',
					sending: draft && (async (api) => {
						done = (await beforeSending(api, id, [draft])).length > 0;
					})
				}
			});
		},

		async createFolder(name: string): Promise<PlaylistFolder | undefined> {
			const clean = cleanName(name);
			if (!clean) return;
			const at = epoch;
			try {
				const row = await write((api) => api.createPlaylistFolder(clean));
				if (at !== epoch) return;
				folders = [...folders, row];
				return row;
			} catch (cause) {
				await recover(at, cause, 'We couldn’t make that folder.');
			}
		},

		renameFolder(id: string, name: string) {
			const clean = cleanName(name);
			if (!clean) return Promise.resolve(false);
			return change('We couldn’t rename that folder.', () => (folders = folders.map((row) => (row.id === id ? { ...row, name: clean } : row))),
				(api) => api.renamePlaylistFolder(id, clean), id);
		},

		deleteFolder(id: string) {
			return change('We couldn’t delete that folder.', () => {
				folders = folders.filter((row) => row.id !== id);
				playlists = playlists.map((row) => (row.folder_id === id ? { ...row, folder_id: null } : row));
			}, (api) => api.deletePlaylistFolder(id), id, refresh);
		}
	};
}

export const memberPlaylists = createMemberPlaylists();

/** Whether storage marks an in-flight sign-in transition. */
function authPending() {
	try {
		return Object.keys(window.localStorage).some((key) => key.startsWith(PENDING_PREFIX));
	} catch { return true; }
}

/** Whether an error came from a dropped or aborted network request rather than an HTTP response or auth boundary error. */
const isTransportFailure = (cause: unknown) =>
	cause instanceof TypeError ||
	(typeof DOMException !== 'undefined' && cause instanceof DOMException && cause.name === 'AbortError');

let activeSignOut = false;

async function drainInterruptedWrites(
	hold: SignOutHold,
	getExpectedGen: () => string | null,
	isStopped: () => boolean
): Promise<void> {
	const batch = hold.interrupted.splice(0);
	if (!batch.length) return;
	const genBeforeCapture = generation();
	let freshOwner = await capturePlaylistAccount();
	if (!freshOwner && hold.holding && !isStopped()) {
		await signInSettled().catch(() => {});
		if (hold.holding && !isStopped()) freshOwner = await capturePlaylistAccount();
	}
	if (isStopped()) {
		abortSignOutHold(hold);
		return;
	}
	const expectedGen = getExpectedGen();
	if (!freshOwner) {
		if (hold.holding && (generation() !== expectedGen || generation() !== genBeforeCapture)) {
			hold.interrupted.unshift(...batch);
		}
		return;
	}
	if (expectedGen && freshOwner.generation !== expectedGen) {
		if (hold.holding) hold.interrupted.unshift(...batch);
		return;
	}
	hold.epoch = getPlaylistEpoch();
	const resumedAt = hold.epoch;
	const binding = hold.binding();
	const laneTail = new Map<string, Promise<void>>();
	const requeue: PendingWriteEntry[] = [];
	const all: Promise<void>[] = [];
	for (const item of batch) {
		const prev = item.lane ? laneTail.get(item.lane) : item.id ? laneTail.get(item.id) : undefined;
		const work = (async () => {
			if (prev) await prev.catch(() => {});
			if (item.started && item.wirePromise) {
				await item.wirePromise.catch(() => {});
				return;
			}
			if (isStopped()) return;
			if (!freshOwner.isCurrent()) {
				if (hold.holding) requeue.push(item);
				return;
			}
			const freshApi = pendingPlaylistClient({
				baseUrl: PUBLIC_API_BASE_URL,
				session: { owner: freshOwner },
				fetchFn: makeWireFetch(resumedAt, freshOwner.signal, item, binding ?? undefined)
			});
			hold.resumingEpochs.set(item.at, (hold.resumingEpochs.get(item.at) ?? 0) + 1);
			try {
				await item.send(freshApi);
			} catch {
				if (hold.holding && !isStopped() && !freshOwner.isCurrent()) {
					requeue.push(item);
				}
			} finally {
				const count = (hold.resumingEpochs.get(item.at) ?? 1) - 1;
				if (count > 0) hold.resumingEpochs.set(item.at, count);
				else hold.resumingEpochs.delete(item.at);
			}
		})();
		if (item.id) laneTail.set(item.id, prev ? Promise.all([prev, work]).then(() => {}) : work);
		if (item.lane && item.lane !== item.id) laneTail.set(item.lane, work);
		all.push(work);
	}
	await Promise.all(all);
	if (requeue.length && hold.holding && !isStopped()) {
		hold.interrupted.unshift(...requeue);
	}
}

/**
 * Sends the sign-out of one press, with the `fetch` that `signOut` is given. The server refuses edits afterwards, so it first waits for their answers.
 * A member who leaves the page before that is signed out as they leave. It goes out once, or never (false) if `signIn` is over: that would end someone else's session.
 */
export async function afterEdits(
	path: '/v1/session/logout' | '/v1/session/revoke-all',
	signOut: (send: typeof fetch, isCurrent?: () => boolean) => Promise<boolean>,
	signIn = generation(),
	onWait?: () => void
): Promise<boolean> {
	let currentSignIn = signIn;
	if (currentSignIn && generation() !== currentSignIn) return false;
	const pending = memberPlaylists.answered();
	if (pending && activeSignOut) return false;
	const locks = globalThis.navigator?.locks;
	const swBlocked = !globalThis.navigator?.serviceWorker?.register || signOutSwUnavailable;
	const canTell = Boolean(locks) && !swBlocked;
	let watchId = crypto.randomUUID();
	let next = crypto.randomUUID();
	let originalBinding = pending && currentSignIn ? cachedSessionBinding(currentSignIn) : null;
	const bindingField = () => (originalBinding ? { binding: originalBinding } : {});
	let markerWriteFailed = false;
	if (pending && locks && !canTell && currentSignIn) {
		const from = currentSignIn;
		markerWriteFailed = await locks.request(`${LIVE_SIGN_OUT_LOCK_PREFIX}${watchId}`, () => {
			if (generation() !== from || authPending() || readPendingSignOut()) return false;
			// Keep recovery in other tabs from acting on this record while
			// checking whether the actual write fits without a worker.
			if (!writePendingSignOut({ id: watchId, path, from, gen: next, ...bindingField() })) return true;
			clearPendingSignOut(watchId);
			return false;
		}).catch(() => true);
		if (generation() !== from || activeSignOut) return false;
	}
	const answered = canTell || markerWriteFailed ? pending : undefined;
	const ownsActive = Boolean(answered);
	const myHold: SignOutHold | null = ownsActive
		? { epoch: getPlaylistEpoch(), binding: () => originalBinding, interrupted: [], wires: [], holding: true, resumingEpochs: new Map() }
		: null;
	if (ownsActive) {
		activeSignOut = true;
		signOutHold = myHold;
		onWait?.();
	}
	const forPresser = answered && openedBy();
	const failuresBefore = answered ? memberPlaylists.writeFailures() : 0;
	const rejectionsBefore = answered ? memberPlaylists.writeRejections() : 0;
	const held = heldAccountSession();
	const deadline = Date.now() + SIGN_OUT_MS;
	let sent = false, sendRejected = false, left = false, stale = false, finishing = false;
	let wroteMarker = false, keepMarker = false;
	let verifiedSameSession = false, interruptedUnverified = false;
	let verification: Promise<boolean> | undefined;
	let onLeave: (() => void) | undefined;
	let wakeWait: (() => void) | undefined;
	const earlyWake = new Promise<void>((resolve) => (wakeWait = resolve));
	let known = Boolean(held?.isCurrent() && currentSignIn && held.generation === currentSignIn), back!: (signedOut: boolean) => void;
	const cameBack = new Promise<boolean>((resolve) => (back = resolve));
	const checkSigningIn = answered ? signingIn().then((during) => (known = !during)) : undefined;
	const base = PUBLIC_API_BASE_URL.replace(/\/+$/, '');
	let watchLock = `nntune.signout.watch.${watchId}`;
	let liveLock = `${LIVE_SIGN_OUT_LOCK_PREFIX}${watchId}`;
	const guard = new AbortController();
	let sw: ServiceWorker | null = answered && canTell ? currentSignOutWorker() : null;
	let armPosted = false, disarmed = false;
	let releaseWatch: (() => void) | undefined;
	let releaseLive: (() => void) | undefined;
	const releaseLiveLock = () => {
		const release = releaseLive;
		releaseLive = undefined;
		release?.();
	};
	const postCancel = (): boolean => {
		disarmed = true;
		let cancelFailed = false;
		if (sw && armPosted) {
			try { sw.postMessage({ type: 'cancel', id: watchId }); } catch { cancelFailed = true; }
		}
		const release = releaseWatch;
		releaseWatch = undefined;
		release?.();
		return cancelFailed;
	};
	const writeInitialMarker = () => {
		if (!canTell || markerWriteFailed || !answered || !currentSignIn || !known || stale || disarmed || left || sent ||
			generation() !== currentSignIn || authPending()) return false;
		wroteMarker = writePendingSignOut({ id: watchId, path, from: currentSignIn, gen: next, ...bindingField() });
		if (!wroteMarker) {
			markerWriteFailed = true;
			postCancel();
			clearPendingSignOut(watchId);
		}
		return wroteMarker;
	};
	if (answered && canTell && currentSignIn && !originalBinding) {
		const initialGen = currentSignIn;
		void captureSessionBinding(initialGen).then((binding) => {
			if (binding && !originalBinding && !stale && !left && !sent && generation() === initialGen) {
				originalBinding = binding;
				if (known && !disarmed && !authPending()) {
					if (writeInitialMarker() && sw && armPosted) {
						try { sw.postMessage({ type: 'bind', id: watchId, base, binding }); } catch {}
					}
				}
			}
		});
	}
	const armWatch = async () => {
		const armId = watchId, armLock = watchLock, armFrom = currentSignIn, armNext = next;
		if (!answered || !armFrom || stale || disarmed || left || sent || authPending()) return;
		if (!known && checkSigningIn) await checkSigningIn;
		if (!known || watchId !== armId || stale || disarmed || left || sent || generation() !== armFrom || authPending()) return;
		if (!writeInitialMarker()) return;
		if (!sw) {
			const worker = await registerSignOutWorker(SIGN_OUT_MS);
			if (watchId !== armId || stale || disarmed || left || sent || generation() !== armFrom || authPending()) {
				if (watchId === armId && (stale || (signOutSwUnavailable && !markerWriteFailed))) wakeWait?.();
				return;
			}
			if (!worker) {
				if (signOutSwUnavailable) wakeWait?.();
				return;
			}
			sw = worker;
		}
		if (!sw || watchId !== armId || stale || disarmed || left || sent || generation() !== armFrom || authPending()) return;
		const target = sw;
		const locks = globalThis.navigator?.locks;
		if (!locks || typeof MessageChannel === 'undefined') return;
		try {
			await locks.request(armLock, () => new Promise<void>((resolve) => {
				if (watchId !== armId || stale || disarmed || left || sent || generation() !== armFrom || authPending()) {
					resolve();
					return;
				}
				releaseWatch = resolve;
				const channel = new MessageChannel();
				const timer = setTimeout(() => {
					try { channel.port1.close(); } catch {}
				}, SW_ACK_MS);
				channel.port1.onmessage = () => {
					clearTimeout(timer);
					try { channel.port1.close(); } catch {}
				};
				armPosted = true;
				try {
					target.postMessage({ type: 'arm', id: armId, lock: armLock, base, path, fromGen: armFrom, nextGen: armNext, ...bindingField() }, [channel.port2]);
				} catch {
					clearTimeout(timer);
					try { channel.port1.close(); } catch {}
					armPosted = false;
					releaseWatch = undefined;
					resolve();
				}
			}));
		} catch {}
	};
	const failVerification = (unverified: boolean): false => {
		clearPendingSignOut(watchId);
		postCancel();
		abortSignOutHold(myHold);
		stale = true;
		if (unverified) interruptedUnverified = true;
		releaseLiveLock();
		wakeWait?.();
		return false;
	};
	const verifySessionStillMine = (): Promise<boolean> => {
		if (verification) return verification;
		if (answered && !originalBinding && currentSignIn) {
			originalBinding = cachedSessionBinding(currentSignIn);
		}
		if (!answered || left || sent) {
			return Promise.resolve(failVerification(false));
		}
		const run = (async (): Promise<boolean> => {
			const locks = globalThis.navigator?.locks;
			const verifyDeadline = Math.max(deadline, Date.now() + VERIFY_TOTAL_MS);
			const recoverSameSession = (candidateGen: string): true => {
				const oldWatchId = watchId;
				const oldReleaseWatch = releaseWatch;
				const oldReleaseLive = releaseLive;
				const oldSw = sw;
				const hadOldArm = armPosted;
				currentSignIn = candidateGen;
				if (originalBinding) sessionBinding = { gen: candidateGen, binding: originalBinding };
				else void captureSessionBinding(candidateGen);
				known = true;
				verifiedSameSession = true;
				stale = false;
				next = crypto.randomUUID();
				watchId = crypto.randomUUID();
				watchLock = `nntune.signout.watch.${watchId}`;
				liveLock = `${LIVE_SIGN_OUT_LOCK_PREFIX}${watchId}`;
				disarmed = false;
				armPosted = false;
				releaseWatch = undefined;
				releaseLive = undefined;
				writeInitialMarker();
				if (oldSw && hadOldArm) {
					try { oldSw.postMessage({ type: 'cancel', id: oldWatchId }); } catch {}
				}
				oldReleaseWatch?.();
				const newWatchId = watchId;
				const newLiveLock = liveLock;
				if (locks) {
					void locks.request(newLiveLock, () => new Promise<void>((resolve) => {
						if (watchId !== newWatchId || stale || disarmed || left || sent || generation() !== currentSignIn || authPending()) {
							oldReleaseLive?.();
							resolve();
							return;
						}
						releaseLive = resolve;
						oldReleaseLive?.();
						writeInitialMarker();
						void armWatch();
					})).catch(() => {
						oldReleaseLive?.();
						if (watchId === newWatchId && !stale && !disarmed && !left && !sent && generation() === currentSignIn) {
							writeInitialMarker();
							void armWatch();
						}
					});
				} else {
					oldReleaseLive?.();
					writeInitialMarker();
					void armWatch();
				}
				return true;
			};
			while (!left && !sent && !guard.signal.aborted) {
				const waitRemaining = verifyDeadline - Date.now();
				if (waitRemaining <= 0) break;
				const waitController = new AbortController();
				let waitTimedOut = false;
				const onGuardAbort = () => waitController.abort();
				guard.signal.addEventListener('abort', onGuardAbort, { once: true });
				let waitTimer: ReturnType<typeof setTimeout> | undefined;
				const waitTimeout = new Promise<void>((resolve) => {
					waitTimer = setTimeout(() => {
						waitTimedOut = true;
						waitController.abort();
						resolve();
					}, waitRemaining);
				});
				try {
					await Promise.race([signInSettled(waitController.signal).catch(() => {}), waitTimeout]);
				} finally {
					clearTimeout(waitTimer);
					guard.signal.removeEventListener('abort', onGuardAbort);
				}
				if (waitTimedOut && !guard.signal.aborted) break;
				if (left || sent || guard.signal.aborted) return false;
				const candidateGen = generation();
				if (!candidateGen || authPending()) {
					const retryDelay = Math.min(25, verifyDeadline - Date.now());
					if (retryDelay <= 0) break;
					await new Promise((resolve) => setTimeout(resolve, retryDelay));
					continue;
				}
				const probeTimeout = Math.min(SESSION_PROBE_MS, verifyDeadline - Date.now());
				if (probeTimeout <= 0) break;
				if (generation() !== candidateGen || authPending() || !(await authLockFree())) {
					if (Date.now() >= verifyDeadline) break;
					continue;
				}
				if (!originalBinding && currentSignIn) {
					originalBinding = cachedSessionBinding(currentSignIn);
				}
				if (!originalBinding) {
					const latestMarker = readPendingSignOut();
					if (
						latestMarker &&
						latestMarker.id === watchId &&
						!latestMarker.binding &&
						latestMarker.from === candidateGen &&
						latestMarker.gen === candidateGen
					) {
						return recoverSameSession(candidateGen);
					}
					return failVerification(!wroteMarker || latestMarker?.id === watchId);
				}
				const outcome = await probeSessionBinding(base, probeTimeout, guard.signal);
				if (left || sent || guard.signal.aborted) return false;
				if (outcome.status === 0) {
					if (!outcome.timedOut && !left && !sent && !guard.signal.aborted) {
						await new Promise<void>((resolve) => {
							const wake = () => {
								clearTimeout(graceTimer);
								window.removeEventListener('pagehide', wake, true);
								guard.signal.removeEventListener('abort', wake);
								resolve();
							};
							const graceTimer = setTimeout(wake, SEND_ABORT_GRACE_MS);
							window.addEventListener('pagehide', wake, true);
							guard.signal.addEventListener('abort', wake, { once: true });
						});
					}
					if (left || sent || guard.signal.aborted) return false;
					return failVerification(true);
				}
				if (generation() !== candidateGen || authPending() || !(await authLockFree())) {
					if (Date.now() >= verifyDeadline) break;
					continue;
				}
				if (outcome.status === 200 && outcome.binding === originalBinding) {
					return recoverSameSession(candidateGen);
				}
				const unverified =
					outcome.status !== 401 &&
					outcome.status !== 403 &&
					!(outcome.status === 200 && outcome.binding && outcome.binding !== originalBinding);
				return failVerification(unverified);
			}
			if (left || sent || guard.signal.aborted) return false;
			return failVerification(true);
		})().finally(() => {
			if (verification === run) verification = undefined;
		});
		verification = run;
		return run;
	};
	if (answered) {
		subscribeAuthFenceInvalidation(() => {
			if (!finishing) void verifySessionStillMine();
		}, guard.signal);
	}
	if (answered && canTell && currentSignIn) {
		const locks = globalThis.navigator?.locks;
		if (locks) {
			const initialWatchId = watchId;
			void locks.request(liveLock, () => new Promise<void>((resolve) => {
				if (watchId !== initialWatchId || stale || disarmed || left || sent || generation() !== currentSignIn || authPending()) {
					resolve();
					return;
				}
				releaseLive = resolve;
				writeInitialMarker();
				void armWatch();
			})).catch(() => {
				if (watchId === initialWatchId && !stale && !disarmed && !left && !sent && generation() === currentSignIn) {
					writeInitialMarker();
					void armWatch();
				}
			});
		} else {
			writeInitialMarker();
			void armWatch();
		}
	}
	const waitOnPageshow = (expected: string, ask: (done: (ok: boolean) => void) => void) => {
		// Back can bring the page back as it was. If it cannot tell what became of the request, or someone else signed in, a new load can.
		window.addEventListener('pageshow', () => {
			if (generation() !== expected) {
				window.location.reload();
				back(false);
				return;
			}
			let timer: ReturnType<typeof setTimeout> | undefined;
			void Promise.race([
				new Promise<boolean>((resolve) => {
					timer = setTimeout(resolve, PAGESHOW_MS, false);
					ask(resolve);
				}),
				new Promise<false>((resolve) => (timer ??= setTimeout(resolve, PAGESHOW_MS, false)))
			]).then((signedOut) => {
				clearTimeout(timer);
				if (signedOut && generation() === expected) back(true);
				else {
					window.location.reload();
					back(false);
				}
			});
		}, { once: true });
	};
	/** Nothing here may wait: the page does not run on after it. */
	const leave = () => {
		if (sent) {
			releaseLiveLock();
			return;
		}
		if (markerWriteFailed) {
			left = true;
			wakeWait?.();
			back(false);
			return;
		}
		if (!canTell || !known || stale || !currentSignIn) return;
		const needsVerify = generation() !== currentSignIn || authPending();
		if (needsVerify && !originalBinding) {
			guardPage(false);
			if (authPending()) clearPendingSignOut(watchId);
			else keepMarker = true;
			postCancel();
			abortSignOutHold(myHold);
			stale = true;
			releaseLiveLock();
			wakeWait?.();
			return;
		}
		sent = left = true;
		guardPage(false);
		wakeWait?.();
		onLeave?.();
		const leaveId = finishing ? crypto.randomUUID() : watchId;
		if (finishing) clearPendingSignOut(watchId);
		let expected = needsVerify ? (generation() || currentSignIn) : currentSignIn;
		const writeNextGen = () => {
			try {
				window.localStorage.setItem(AUTH_GENERATION_KEY, next);
				expected = next;
			} catch {}
		};
		const activeWorker = sw && sw.state !== 'redundant' ? sw : currentSignOutWorker();
		if (!needsVerify) writeNextGen();
		let posted = false;
		if (activeWorker) {
			try {
				activeWorker.postMessage({
					type: 'leave',
					id: leaveId,
					base,
					path,
					fromGen: currentSignIn,
					nextGen: expected,
					...bindingField(),
					...(needsVerify && { verifyBinding: true })
				});
				posted = true;
			} catch {}
		}
		if (posted && activeWorker) {
			writePendingSignOut({ id: leaveId, path, from: currentSignIn, gen: expected, leftAt: Date.now(), ...bindingField() });
			releaseLiveLock();
			const release = releaseWatch;
			releaseWatch = undefined;
			release?.();
			waitOnPageshow(expected, (done) => {
				if (typeof MessageChannel === 'undefined') {
					done(false);
					return;
				}
				let closed = false;
				const channel = new MessageChannel();
				const finish = (ok: boolean) => {
					if (closed) return;
					closed = true;
					clearTimeout(timer);
					try { channel.port1.close(); } catch {}
					if (ok) clearPendingSignOut(leaveId);
					done(ok);
				};
				const timer = setTimeout(() => finish(false), PAGESHOW_MS);
				channel.port1.onmessage = ({ data }) => finish(Boolean(data && typeof data === 'object' && 'ok' in data && data.ok));
				try {
					activeWorker.postMessage({ type: 'status', id: leaveId }, [channel.port2]);
				} catch {
					finish(false);
				}
			});
			return;
		}
		const mayFireInSw = postCancel();
		writePendingSignOut({ id: leaveId, path, from: currentSignIn, gen: expected, ...(mayFireInSw ? { leftAt: Date.now() } : {}), ...bindingField() });
		releaseLiveLock();
		waitOnPageshow(expected, (done) => done(false));
	};
	const send: typeof fetch = (url, init) => {
		if (sent) return Promise.reject(new Error('This sign-out was sent already'));
		sent = true;
		postCancel();
		const genNow = generation();
		if (answered && canTell && !markerWriteFailed && currentSignIn && genNow) {
			writePendingSignOut({ id: watchId, path, from: currentSignIn, gen: genNow, leftAt: Date.now(), dispatched: true, ...bindingField() });
		}
		return fetch(url, init).then((response) => {
			if (answered && (response.ok || response.status === 401)) clearPendingSignOut(watchId);
			return response;
		}, (error) => {
			if (answered && isTransportFailure(error)) sendRejected = true;
			throw error;
		});
	};
	const inTurn = async () => {
		if (!answered || !forPresser) {
			if (currentSignIn && generation() !== currentSignIn) return false;
			return signOut(send);
		}
		const ensureStillMine = async (): Promise<boolean> => {
			if (verification) await verification;
			if (left || stale) {
				if (interruptedUnverified) throw new Error('Sign-out interrupted');
				return false;
			}
			if (currentSignIn && generation() !== currentSignIn) {
				const stillMine = await verifySessionStillMine();
				if (!stillMine || left || stale) {
					if (interruptedUnverified) throw new Error('Sign-out interrupted');
					return false;
				}
			}
			return true;
		};
		let timer: ReturnType<typeof setTimeout> | undefined;
		let editsConfirmed = false;
		await Promise.race([
			answered.then(() => { editsConfirmed = true; }),
			new Promise((resolve) => (timer = setTimeout(resolve, Math.max(0, deadline - Date.now())))),
			earlyWake
		]);
		clearTimeout(timer);
		if (!await ensureStillMine()) return false;
		const canSendWithoutMarker = () => {
			if (!markerWriteFailed || (editsConfirmed && memberPlaylists.writeRejections() === rejectionsBefore)) return true;
			pushToast('Some playlist changes couldn’t be confirmed. Try signing out again.');
			return false;
		};
		while (!left && !stale && !signOutSwUnavailable && myHold && myHold.interrupted.length > 0) {
			const rem = deadline - Date.now();
			if (rem <= 0) break;
			let drainTimer: ReturnType<typeof setTimeout> | undefined;
			await Promise.race([
				drainInterruptedWrites(myHold, () => currentSignIn, () => left || stale || guard.signal.aborted),
				new Promise<void>((resolve) => (drainTimer = setTimeout(resolve, rem))),
				earlyWake
			]);
			clearTimeout(drainTimer);
			if (!await ensureStillMine()) return false;
		}
		const remaining = deadline - Date.now();
		if (!left && !stale && !signOutSwUnavailable && remaining > 0 && (!currentSignIn || generation() === currentSignIn) && memberPlaylists.writeFailures() > failuresBefore) {
			await new Promise<void>((resolve) => {
				const wake = () => {
					clearTimeout(settleTimer);
					onLeave = undefined;
					resolve();
				};
				const settleTimer = setTimeout(wake, remaining);
				onLeave = wake;
				guard.signal.addEventListener('abort', wake, { once: true });
				void earlyWake.then(wake);
			});
		}
		if (!await ensureStillMine() || !canSendWithoutMarker()) return false;
		if (verifiedSameSession) {
			const isVerifiedCurrent = () =>
				verifiedSameSession && !left && !stale && (!currentSignIn || generation() === currentSignIn);
			if (!isVerifiedCurrent()) return false;
			finishing = true;
			return await signOut(send, isVerifiedCurrent);
		}
		const sending: Promise<boolean>[] = [];
		if (!left) await forPresser(() => {
			if (left || stale || (currentSignIn && generation() !== currentSignIn) || !canSendWithoutMarker()) return;
			finishing = true;
			sending.push(signOut(send));
		});
		return sending[0] ?? false;
	};
	if (answered) window.addEventListener?.('pagehide', leave, true);
	try {
		return await Promise.race([cameBack, inTurn().then((done) => left ? cameBack : done, (cause) => {
			if (left) return cameBack;
			throw cause;
		})]);
	} finally {
		if (myHold) {
			if (stale || !left || markerWriteFailed) abortSignOutHold(myHold);
			else myHold.holding = false;
			if (signOutHold === myHold) signOutHold = null;
		}
		if (ownsActive) activeSignOut = false;
		guard.abort();
		if (answered) window.removeEventListener?.('pagehide', leave, true);
		let holdLive = false;
		if (!left && !keepMarker) {
			postCancel();
			const rotated = sendRejected && !stale && !authPending() ? generation() : null;
			if (answered && canTell && !markerWriteFailed && currentSignIn && rotated &&
				writePendingSignOut({ id: watchId, path, from: currentSignIn, gen: rotated, leftAt: Date.now(), dispatched: true, ...bindingField() })) {
				holdLive = true;
				const cleanup = () => {
					clearTimeout(graceTimer);
					window.removeEventListener?.('pagehide', onAbortLeave, true);
					clearPendingSignOut(watchId);
					releaseLiveLock();
				};
				const onAbortLeave = () => {
					clearTimeout(graceTimer);
					window.removeEventListener?.('pagehide', onAbortLeave, true);
					releaseLiveLock();
				};
				const graceTimer = setTimeout(cleanup, SEND_ABORT_GRACE_MS);
				window.addEventListener?.('pagehide', onAbortLeave, true);
			} else {
				clearPendingSignOut(watchId);
			}
		}
		if (!holdLive) releaseLiveLock();
	}
}

function songsOf(items: readonly (RecordingId | NewSong)[] = []): NewSong[] {
	const songs = new Map<string, NewSong>();
	for (const item of items) {
		const song = typeof item === 'string' ? { track_mbid: item } : item;
		if (isMbid(song.track_mbid) && !songs.has(song.track_mbid)) songs.set(song.track_mbid, song);
	}
	return [...songs.values()];
}

function payload(songs: readonly NewSong[]) {
	return songs.some((song) => song.track_id || song.release_mbid) ? { tracks: [...songs] } : { track_mbids: songs.map((song) => song.track_mbid) };
}
