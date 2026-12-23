import { clearUsageWarnings } from '../billing/usageWarnings.js';
import { AUTH_GENERATION_KEY, type AccountSession } from '../auth-fence.js';
import { LIBRARY_AUTH_TRANSITION_KEY, LIBRARY_FAVORITES_KEY } from './storage-keys.js';

export { LIBRARY_AUTH_TRANSITION_KEY, LIBRARY_FAVORITES_KEY };

export interface LibraryItem {
	id: string;
	title?: string;
	artist?: string;
	[key: string]: unknown;
}

export interface LibrarySnapshot {
	savedAt: string;
	items: LibraryItem[];
}

export const LIBRARY_SNAPSHOT_KEY = 'nntune.library.snapshot.v1';
export const LIBRARY_QUEUE_KEY = 'nntune.library.queue.v1';
export const LIBRARY_AUTH_CONTEXT_KEY = 'nntune.library.auth-context.v1';
export const LIBRARY_SESSION_BINDING_KEY = 'nntune.library.session-binding.v1';
export const LIBRARY_RECENT_FINDS_KEY = 'nntune.library.recent-finds.v1';
export const LIBRARY_SAVED_KEY = 'nntune.library.saved.v1';
export const LIBRARY_OPENED_KEY = 'nntune.library.opened.v1';
export const PLAYLIST_ACCESS_KEY = 'nntune.playlist.access.v1';
/** Whose the account data in this browser is: the auth generation it was last checked in, and that sign-in's session binding once it is known. */
export const LIBRARY_OWNER_KEY = 'nntune.library.owner.v1';
/** The key of `signed-in-email.ts`. Importing it from there puts `/login` over its first-load limit. */
const SIGNED_IN_EMAIL_KEY = 'nntune:signed-in-email';

function libraryContext(session: SnapshotStorage | null): string | null {
	try { return session?.getItem(LIBRARY_AUTH_CONTEXT_KEY) || null; } catch { return null; }
}

function storageOwner(): string[] {
	try { return browserStorage('local')?.getItem(LIBRARY_OWNER_KEY)?.split(' ') ?? []; } catch { return []; }
}

export const ownsStorage = (generation: string | undefined) => !!generation && storageOwner()[0] === generation;

/** The sign-in that the stored data belongs to, once the server has named it. */
export const storageSignIn = (): string | undefined => storageOwner()[1];

/** True while what is stored can be another account's: someone tried to sign in after it was checked, this tab's part is from before that, or no one has checked it. */
export function ownerInDoubt(session = browserStorage('session')): boolean {
	const [generation, binding] = storageOwner(), tab = provenance(session)?.[1];
	if (changes().some(({ signIn }) => signIn !== binding && (binding || signIn !== NOBODY))) return true;
	if (!generation) return !!tab;
	try { return browserStorage('local')?.getItem(AUTH_GENERATION_KEY) !== generation || (!!tab && tab !== binding); } catch { return true; }
}

/** The key to clear something under. That must work whoever's it is, so it ignores doubt about the owner. */
export function storedContextKey(session: SnapshotStorage | null, base: string): string | null {
	const context = libraryContext(session);
	return context ? `${base}.${context}` : null;
}

export const libraryContextKey = (session: SnapshotStorage | null, base: string) => ownerInDoubt(session) ? null : storedContextKey(session, base);

export function scopeLibraryStorage(session: SnapshotStorage | null, owner?: AccountSession): SnapshotStorage | null {
	const context = libraryContext(session);
	if (!session || !context) return null;
	const current = () => (!owner || owner.isCurrent()) && libraryContext(session) === context;
	const requireCurrent = () => {
		if (!current()) throw new DOMException('Library storage scope ended', 'AbortError');
	};
	return {
		getItem: (key) => current() ? session.getItem(key) : null,
		setItem: (key, value) => { requireCurrent(); session.setItem(key, value); },
		removeItem: (key) => { requireCurrent(); session.removeItem(key); }
	};
}

function provenance(session: SnapshotStorage | null): [string, string] | null {
	try {
		const context = session?.getItem(LIBRARY_AUTH_CONTEXT_KEY);
		const proof: unknown = JSON.parse(session?.getItem(LIBRARY_SESSION_BINDING_KEY) ?? 'null');
		return context && Array.isArray(proof) && proof.length === 2 && proof[0] === context &&
			typeof proof[1] === 'string' && proof[1] ? [context, proof[1]] : null;
	} catch { return null; }
}

export const libraryScopeBinding = (session: SnapshotStorage | null) => provenance(session)?.[1] ?? null;

export function verifiedFavoritesKey(session: SnapshotStorage | null, binding: string): string | null {
	const proof = provenance(session);
	return proof && proof[1] === binding ? `${LIBRARY_FAVORITES_KEY}.${proof[0]}` : null;
}

/**
 * Settles whose the stored data is, now that the server has named this sign-in. The cookie of a sign-in can arrive without the page that asked for it
 * ever running again, so its own cleanup is not enough. One that failed leaves the same binding, and everything stays.
 */
function claimStorage(session: SnapshotStorage, binding: string, earlier?: EarlierSignIn, held?: HeldPlaylists): void {
	const local = browserStorage('local'), [generation, owner] = storageOwner(), now = local?.getItem(AUTH_GENERATION_KEY), [context, tab] = provenance(session) ?? [];
	if (!local || !now) return;
	if (earlier && earlier.signIn !== binding) sortUnsent((playlist) => playlist.signIn !== earlier.signIn || earlier.sameMember === undefined ? undefined
		: earlier.sameMember ? { ...playlist, signIn: binding, sent: false } : playlist.sent ? undefined : null);
	settleAccess(local, binding, earlier, held);
	const replaced = !!generation && owner !== binding && (!!owner || generation !== now), foreign = !!tab && tab !== binding;
	if (replaced) void invalidateLibraryCache('sign-in');
	else if (foreign) {
		for (const base of TAB_KEYS) clearRecord(`${base}.${context}`, true);
		void purgeFavorites(session, local, `${LIBRARY_FAVORITES_KEY}.${context}`);
		clearSnapshot(session);
	}
	if (replaced || foreign) session.removeItem(SIGNED_IN_EMAIL_KEY);
	local.setItem(LIBRARY_OWNER_KEY, `${now} ${binding}`);
}

/** A sign-in from before, and whether the server said that it was this member's. An API from before does not say. */
export type EarlierSignIn = { signIn: string; sameMember?: boolean };

/** Per playlist that was looked for: whether the one who is signed in has it. */
export type HeldPlaylists = ReadonlyMap<string, boolean>;

/**
 * The unsent playlists and the unanswered changes of `earlier` come along or are removed. Those of a sign-in that nobody asked about keep waiting, and so do
 * playlists that were on their way, or if the server does not say whose `earlier` was.
 */
export function establishVerifiedLibraryScope(session: SnapshotStorage | null, binding: string, earlier?: EarlierSignIn, held?: HeldPlaylists): string | undefined {
	try {
		if (session) claimStorage(session, binding, earlier, held);
		if (!session || session.getItem(LIBRARY_AUTH_CONTEXT_KEY)) return verifiedFavoritesKey(session, binding) ?? undefined;
		const context = crypto.randomUUID(), key = `${LIBRARY_FAVORITES_KEY}.${context}`;
		if (browserStorage('local')?.getItem(key) !== null) return;
		session.setItem(LIBRARY_SESSION_BINDING_KEY, JSON.stringify([context, binding]));
		session.setItem(LIBRARY_AUTH_CONTEXT_KEY, context);
		return verifiedFavoritesKey(session, binding) ?? undefined;
	} catch { return undefined; }
}

function snapshotKey(storage: SnapshotStorage | null, createContext = false): string | null {
	if (!storage) return null;
	let context: string | null;
	try {
		context = storage.getItem(LIBRARY_AUTH_CONTEXT_KEY);
		if (!context && createContext) {
			context = globalThis.crypto?.randomUUID?.() ?? `${Date.now()}-${Math.random()}`;
			storage.setItem(LIBRARY_AUTH_CONTEXT_KEY, context);
		}
	} catch {
		return null;
	}
	return context ? `${LIBRARY_SNAPSHOT_KEY}.${context}` : null;
}

export const MAX_SNAPSHOT_ITEMS = 200;

export const MAX_SNAPSHOT_BYTES = 200 * 1024;

export interface SnapshotStorage {
	getItem(key: string): string | null;
	setItem(key: string, value: string): void;
	removeItem(key: string): void;
}

export type StorageKind = 'session' | 'local';

/**
 * Resolve a Web Storage area without ever throwing. Merely reading
 * `window.sessionStorage` / `window.localStorage` raises a `SecurityError`
 * where storage is blocked (disabled cookies, sandboxed or opaque origins),
 * so call sites must never evaluate the getter themselves: a throw there
 * lands in their auth catch after the session cookie is already set.
 */
export function browserStorage(kind: StorageKind): SnapshotStorage | null {
	try {
		return kind === 'session' ? window.sessionStorage : window.localStorage;
	} catch {
		return null;
	}
}

export function isLibraryItem(value: unknown): value is LibraryItem {
	if (typeof value !== 'object' || value === null) return false;
	const id = (value as Record<string, unknown>).id;
	return typeof id === 'string' && id.length > 0;
}

export function libraryItemKey(item: LibraryItem): string {
	return typeof item.occurrence_key === 'string' && item.occurrence_key.length > 0
		? `occurrence:${item.occurrence_key}`
		: `id:${item.id}`;
}

function dedupeByKey(items: LibraryItem[]): LibraryItem[] {
	const seen = new Set<string>();
	return items.filter((item) => {
		const key = libraryItemKey(item);
		if (seen.has(key)) return false;
		seen.add(key);
		return true;
	});
}

export function toLibraryItems(payload: unknown): LibraryItem[] | null {
	const raw = Array.isArray(payload)
		? payload
		: typeof payload === 'object' && payload !== null
			? (payload as Record<string, unknown>).items
			: undefined;
	if (!Array.isArray(raw)) return null;
	const items = dedupeByKey(raw.filter(isLibraryItem));
	return raw.length > 0 && items.length === 0 ? null : items;
}

function utf8Bytes(text: string): number {
	return new TextEncoder().encode(text).length;
}

export function snapshotByteSize(items: LibraryItem[], savedAt: string): number {
	return utf8Bytes(JSON.stringify({ savedAt, items }));
}

export function evictToCap(
	items: LibraryItem[],
	maxItems: number = MAX_SNAPSHOT_ITEMS,
	maxBytes: number = MAX_SNAPSHOT_BYTES
): LibraryItem[] {
	const kept = items.slice(0, Math.max(0, maxItems));
	const probeAt = new Date().toISOString();
	if (snapshotByteSize(kept, probeAt) <= maxBytes) return kept;

	let low = 0;
	let high = kept.length;
	while (low < high) {
		const middle = Math.ceil((low + high) / 2);
		if (snapshotByteSize(kept.slice(0, middle), probeAt) <= maxBytes) low = middle;
		else high = middle - 1;
	}
	return kept.slice(0, low);
}

export function encodeSnapshot(items: LibraryItem[], nowMs: number = Date.now()): LibrarySnapshot {
	return { savedAt: new Date(nowMs).toISOString(), items: evictToCap(items) };
}

export function decodeSnapshot(raw: string | null): LibrarySnapshot | null {
	if (!raw) return null;
	try {
		const parsed = JSON.parse(raw) as Partial<LibrarySnapshot>;
		if (typeof parsed.savedAt !== 'string' || Number.isNaN(Date.parse(parsed.savedAt))) {
			return null;
		}
		if (!Array.isArray(parsed.items)) return null;
		const items = dedupeByKey(parsed.items.filter(isLibraryItem));
		if (parsed.items.length > 0 && items.length === 0) return null;
		return { savedAt: parsed.savedAt, items: evictToCap(items) };
	} catch {
		return null;
	}
}

export function loadSnapshot(storage: SnapshotStorage | null): LibrarySnapshot | null {
	const key = snapshotKey(storage);
	if (!storage || !key) return null;
	try {
		return decodeSnapshot(storage.getItem(key));
	} catch {
		return null;
	}
}

export function saveSnapshot(
	storage: SnapshotStorage | null,
	items: LibraryItem[],
	nowMs: number = Date.now(),
	createContext = true
): LibrarySnapshot {
	const snapshot = encodeSnapshot(items, nowMs);
	const key = snapshotKey(storage, createContext);
	try {
		if (storage && key) storage.setItem(key, JSON.stringify(snapshot));
	} catch {}
	return snapshot;
}

export function clearLibraryQueue(storage: SnapshotStorage | null): void {
	const key = storedContextKey(storage, LIBRARY_QUEUE_KEY);
	try { if (key) storage?.removeItem(key); } catch {}
}

export function clearSnapshot(storage: SnapshotStorage | null): void {
	if (!storage) return;
	clearLibraryQueue(storage);
	try {
		const key = snapshotKey(storage);
		storage.removeItem(LIBRARY_AUTH_CONTEXT_KEY);
		storage.removeItem(LIBRARY_SESSION_BINDING_KEY);
		if (key) storage.removeItem(key);
		storage.removeItem(LIBRARY_SNAPSHOT_KEY);
	} catch {}
}

export function broadcastAuthTransition(storage: SnapshotStorage | null): void {
	if (!storage) return;
	try {
		const transitionId = globalThis.crypto?.randomUUID?.() ?? `${Date.now()}-${Math.random()}`;
		storage.setItem(LIBRARY_AUTH_TRANSITION_KEY, transitionId);
		storage.removeItem(LIBRARY_AUTH_TRANSITION_KEY);
	} catch {}
}

export async function withFavoritesLock<T>(key: string, run: () => T | Promise<T>, unavailable?: () => void): Promise<T | null> {
	try {
		const locks = globalThis.navigator?.locks;
		if (locks) return await locks.request(key, { mode: 'exclusive' }, (lock) => lock ? run() : null);
	} catch {}
	unavailable?.();
	return null;
}

export async function purgeFavorites(session: SnapshotStorage | null, local: SnapshotStorage, key: string) {
	try { session?.setItem(key, ''); } catch {}
	const remove = () => {
		try {
			local.removeItem(key);
			session?.removeItem(key);
		} catch {}
	};
	await withFavoritesLock(key, remove, remove);
}

export function resumeFavoritesPurges(): void {
	const session = browserStorage('session');
	const local = browserStorage('local');
	if (!session || !local) return;
	for (const key of Object.keys(session)) {
		if (key.startsWith(`${LIBRARY_FAVORITES_KEY}.`)) void purgeFavorites(session, local, key);
	}
}

function clearFavoritesKeys(storage: SnapshotStorage | null, context: string | null, keepUnsent: boolean): void {
	if (!storage) return;
	try {
		storage.removeItem(LIBRARY_FAVORITES_KEY);
		if (context) {
			storage.removeItem(`${LIBRARY_RECENT_FINDS_KEY}.${context}`);
			clearRecord(`${LIBRARY_SAVED_KEY}.${context}`, keepUnsent);
		}
		storage.removeItem(LIBRARY_RECENT_FINDS_KEY);
		storage.removeItem(LIBRARY_SAVED_KEY);
	} catch {}
}

/** Every tab stores these under its own name, and a closed tab cannot clear them. */
const TAB_KEYS = [LIBRARY_OPENED_KEY, LIBRARY_SAVED_KEY, LIBRARY_RECENT_FINDS_KEY];

function clearAccountKeys(storage: SnapshotStorage | null, keepUnsent: boolean, keepAccess: boolean, leaves: string | null): void {
	if (!storage) return;
	try {
		for (const key of Object.keys(storage)) {
			if (TAB_KEYS.some((base) => key.startsWith(`${base}.`))) clearRecord(key, keepUnsent);
		}
		// They stay together: a tab takes up changes only from a storage that has an owner.
		const sent = changes();
		if (!keepAccess || !sent.length) {
			for (const change of sent) if (change.signIn === leaves && !change.cameAlong) storage.removeItem(change.key); else seal(storage, change);
			storage.removeItem(LIBRARY_OWNER_KEY);
		}
	} catch {}
}

/** A playlist from before playlists moved to the server. Until it is imported, this browser can have the only copy. `signIn` is the session binding it belongs to. */
export interface LegacyPlaylist {
	id: string;
	title: string;
	trackIds: string[];
	signIn?: string;
	/** It is on its way to the server, which has not answered or refused it because someone else was signed in. So nobody knows yet that its member has it. */
	sent?: boolean;
}

/** The kind of a playlist that waits for the server to name the next sign-in. Earlier versions do not know it, so they show and send it to nobody. */
const WAITING = 'waiting';
/**
 * One that is on its way names its sign-in as `sentBy`. That is as long as `signIn`, so a full storage has room for it both ways. Earlier versions do not read
 * either, so one that is served again sends the playlists of its tab like any other.
 */
export const storedLegacy = ({ sent, signIn, ...playlist }: LegacyPlaylist, kind = WAITING) => ({ kind, ...playlist, ...(signIn && { [sent ? 'sentBy' : 'signIn']: signIn }) });

export function parseLegacy(value: unknown): LegacyPlaylist | null {
	if (!value || typeof value !== 'object') return null;
	const { kind, id, title, trackIds, sentBy, signIn = sentBy } = value as Record<string, unknown>;
	if (!['playlist', WAITING].includes(kind as string) || typeof id !== 'string' || !id || typeof title !== 'string') return null;
	return {
		id, title, trackIds: Array.isArray(trackIds) ? trackIds.filter((track) => typeof track === 'string') : [],
		...(typeof signIn === 'string' && { signIn }), ...(!!sentBy && { sent: true })
	};
}

/** The entries of a record if one of them can be a playlist that names its sign-in. */
function unsentEntries(key: string): unknown[] {
	try {
		const raw = browserStorage('local')?.getItem(key), entries: unknown = raw && /"(signIn|sentBy)"/.test(raw) && JSON.parse(raw);
		return Array.isArray(entries) ? entries : [];
	} catch { return []; }
}

/** Removing needs no room, so what must not stay goes even if the browser refuses the shorter record. */
function storeRecord(key: string, entries: readonly unknown[], oldCanStay: boolean) {
	const local = browserStorage('local');
	try {
		if (entries.length) local?.setItem(key, JSON.stringify(entries));
		else local?.removeItem(key);
	} catch { if (!oldCanStay) local?.removeItem(key); }
}

/**
 * Clears what a tab stored. With `keepUnsent`, its playlists that were not sent stay in it and wait. This can be the only copy, and a full storage has no room
 * for another one, only for less. One that names no sign-in can be anyone's, because earlier versions stored it for whoever was signed in, so it goes.
 * One that was on its way when the one who leaves now came waits for its own member.
 */
function clearRecord(key: string, keepUnsent: boolean) {
	const unsent = unsentEntries(key).flatMap((entry) => parseLegacy(entry) ?? []).filter(({ signIn, sent }) => signIn && (keepUnsent || (sent && signIn !== storageSignIn())));
	storeRecord(key, unsent.map((playlist) => storedLegacy(playlist)), keepUnsent);
}

const savedRecords = () => {
	try { return Object.keys(browserStorage('local') ?? {}).filter((key) => key.startsWith(`${LIBRARY_SAVED_KEY}.`)); } catch { return []; }
};

/** Decides for each playlist that names its sign-in, in the records of all tabs: it waits as returned, is removed (`null`) or stays as it is. */
function sortUnsent(decide: (playlist: LegacyPlaylist) => LegacyPlaylist | null | undefined) {
	for (const key of savedRecords()) {
		const before = unsentEntries(key), after = before.flatMap((entry) => {
			const playlist = parseLegacy(entry), next = playlist?.signIn ? decide(playlist) : undefined;
			return next === undefined ? [entry] : next ? [storedLegacy(next)] : [];
		});
		if (JSON.stringify(after) !== JSON.stringify(before)) storeRecord(key, after, after.length === before.length);
	}
}

/** What a playlist's visibility is not certain of: whether the server last said it is public, then each change to that without an answer. */
export type PlaylistAccess = readonly [said: boolean, ...sent: SentAccess[]];
/** A change of visibility: a name of its own, so that another one's answer does not end it, and what it asked for. */
export type SentAccess = readonly [name: string, is_public: boolean];

/**
 * A change without an answer. Each is stored under its own name, so two tabs that store at the same moment cannot undo each other. `said` is what the server last
 * said about the playlist, and `signIn` who sent the change. Whenever another tab looks or writes, an entry is whole. One of `NOBODY` can be anyone's.
 * One that came along from an earlier sign-in still has the session of that, also after this one signs out.
 */
type Change = { key: string; id: string; said: boolean; is_public: boolean; signIn: string; cameAlong: boolean };

/**
 * In place of the sign-in when the server could not say whose it is. It is never the owner's: another account can be signed in by the time a tab stores this.
 * Only a list of playlists tells. It is as long as the name of a sign-in, so that one fits in its place even in a full storage.
 */
const NOBODY = '?'.repeat(43);
export const isAccessKey = (key: string | null) => key === PLAYLIST_ACCESS_KEY || !!key?.startsWith(`${PLAYLIST_ACCESS_KEY}.`);

/** How long a change is remembered for someone who is not signed in any more. A request that is not there by then does not arrive. */
const SEALED_FOR = 24 * 60 * 60 * 1000;
/**
 * A change of another member can still land when that one is back. Until then nothing says which playlist it is about or who sent it, and only the owner's own list
 * can tell. It stays as long as it was, so it fits in its place even in a full storage, and so does the change when it is opened.
 */
function seal(local: SnapshotStorage, change: Change) {
	const { id, key } = change;
	try { storeChange(local, { ...change, id: '?'.repeat(id.length), signIn: `?${mark(id)}?${Date.now()}`.padEnd(43, '?') }); } catch { local.removeItem(key); }
}
const sealed = ({ signIn }: Change) => /^\?\w/.test(signIn);
/** Playlist ids are random and much longer than this, so nobody can find one from it. */
const mark = (id: string) => ([...id].reduce((hash, letter) => Math.imul(hash ^ letter.charCodeAt(0), 16777619), 2166136261) >>> 0).toString(36);

/** Opens the sealed changes to these playlists, which the one who is signed in has, and says which ones have any. A storage without an owner is then of `generation`. */
export function openAccess(ids: readonly string[], generation: string): string[] {
	const marks = new Map(ids.map((id) => [mark(id), id])), opened: string[] = [];
	for (const change of entries().filter(sealed)) {
		const local = browserStorage('local')!, [, about, at] = change.signIn.split('?'), id = marks.get(about!);
		try {
			if (Math.abs(Date.now() - Number(at)) > SEALED_FOR) local.removeItem(change.key);
			else if (id) {
				opened.push(id);
				claimFor(local, generation);
				storeChange(local, { ...change, id, signIn: NOBODY });
			}
		} catch {}
	}
	return opened;
}

/** A change needs an owner next to it. Until the server names the sign-in, that is only the auth generation. */
export const claimFor = (local: SnapshotStorage | null, generation: string) => { if (!local?.getItem(LIBRARY_OWNER_KEY)) local?.setItem(LIBRARY_OWNER_KEY, generation); };

const changes = () => entries().filter((change) => !sealed(change));
function entries(): Change[] {
	const local = browserStorage('local');
	if (!local) return [];
	try {
		splitRecord(local);
		return Object.keys(local).filter(isAccessKey).flatMap((key) => {
			try {
				const [id, said, is_public, signIn, cameAlong] = JSON.parse(local.getItem(key)!);
				return [{ key, id, said: !!said, is_public: !!is_public, signIn: signIn ?? NOBODY, cameAlong: !!cameAlong }];
			} catch {
				// It is gone by now, or says nothing. It must not hide the others.
				local.removeItem(key);
				return [];
			}
		});
	} catch { return []; }
}

const storeChange = (local: SnapshotStorage, { key, id, said, is_public, signIn, cameAlong }: Change) =>
	local.setItem(key, JSON.stringify([id, +said, +is_public, signIn, +cameAlong]));

/** The version before kept all changes in one record, some without a sign-in. A shorter name and no sign-in fit in the place of that, even in a full storage. */
function splitRecord(local: SnapshotStorage) {
	const record = local.getItem(PLAYLIST_ACCESS_KEY);
	if (!record) return;
	local.removeItem(PLAYLIST_ACCESS_KEY);
	for (const [id, [said, ...sent], signIn] of JSON.parse(record) as [string, PlaylistAccess, string?][]) {
		for (const [name, is_public] of sent) local.setItem(`${PLAYLIST_ACCESS_KEY}.${name.slice(0, 8)}`, JSON.stringify([id, +said, +is_public, signIn, 1]));
	}
}

export const changedPlaylists = () => [...new Set(changes().map(({ id }) => id))];
export const hasAccessOfNobody = () => changes().some(({ signIn }) => signIn === NOBODY);

/** What is stored without an answer, per playlist. It shows only to who has that one. */
export function storedAccess(): Map<string, PlaylistAccess> {
	const all = new Map<string, PlaylistAccess>();
	for (const { key, id, said, is_public } of changes()) all.set(id, [said, ...(all.get(id)?.slice(1) as SentAccess[] ?? []), [key.slice(PLAYLIST_ACCESS_KEY.length + 1), is_public]]);
	return all;
}

/**
 * Stores what a playlist is left with. False if the browser refused, and then the earlier ones stay. `signIn` is whose a new change is, if the server just said so.
 * It need not be the owner any more: another tab can have learned of the next one since.
 */
export function storeAccess(id: string, [said, ...sent]: PlaylistAccess, signIn = NOBODY): boolean {
	const local = browserStorage('local'), before = changes().filter((change) => change.id === id);
	try {
		for (const { key } of before) if (!sent.some(([name]) => key.endsWith(`.${name}`))) local?.removeItem(key);
		for (const [name, is_public] of sent) {
			const key = `${PLAYLIST_ACCESS_KEY}.${name}`, change = before.find((one) => one.key === key);
			if (local && change?.said !== said) storeChange(local, { signIn, cameAlong: false, ...change, key, id, said, is_public });
		}
		return true;
	} catch { return false; }
}

/**
 * Decides whose the unanswered changes are. A new sign-in leaves the old one valid, so a change can still land: those of `earlier` come along if the server said
 * that it was this member's. One to a playlist that this member has is this member's. One to a playlist that was looked for and is not there goes, or is sealed if
 * it can be someone else's. All others wait, also if the server does not say whose `earlier` was. No entry gets longer, so a full storage cannot stop this. If
 * storage takes nothing at all, only a new name is missing, and every playlist stays in doubt.
 */
function settleAccess(local: SnapshotStorage, binding: string, earlier?: EarlierSignIn, held?: HeldPlaylists) {
	for (const change of changes()) {
		const has = held?.get(change.id), before = change.signIn === earlier?.signIn, mine = change.signIn === binding || (before && earlier.sameMember);
		if (has === false || (!has && before && earlier.sameMember === false)) {
			if (mine) local.removeItem(change.key);
			else seal(local, change);
		} else if (change.signIn !== binding && (has || mine)) try { storeChange(local, { ...change, signIn: binding, cameAlong: true }); } catch {}
	}
}

/** An earlier sign-in to ask the server about, if a playlist or an unanswered change of one is still here. Not one of `asked`: the answer can leave it as it is. */
export function earlierSignIn(current?: string, asked: readonly string[] = []): string | undefined {
	const next = (signIn?: string) => !!signIn && signIn !== NOBODY && signIn !== current && !asked.includes(signIn);
	const signIn = changes().map(({ signIn }) => signIn).find(next);
	if (signIn) return signIn;
	for (const key of savedRecords()) {
		const signIn = unsentEntries(key).map((entry) => parseLegacy(entry)?.signIn).find(next);
		if (signIn) return signIn;
	}
}

/** The playlists of this sign-in that no tab holds as its own. Two tabs can have left the same one. */
export function waitingPlaylists(signIn: string): LegacyPlaylist[] {
	const waiting = savedRecords().flatMap(unsentEntries).filter((entry) => (entry as { kind?: string } | null)?.kind === WAITING);
	return [...new Map(waiting.flatMap((entry) => parseLegacy(entry) ?? []).filter((playlist) => playlist.signIn === signIn).map((playlist) => [playlist.id, playlist])).values()];
}

/** These playlists of this sign-in are on their way to the server, or it answered and still does not have them. */
export const markUnsent = (signIn: string, ids: readonly string[], sent: boolean) =>
	sortUnsent((playlist) => playlist.signIn === signIn && ids.includes(playlist.id) && !!playlist.sent !== sent ? { ...playlist, sent } : undefined);

/** Forgets playlists that the server now has. */
export function dropUnsent(signIn: string, ids: readonly string[]) {
	sortUnsent((playlist) => playlist.signIn === signIn && ids.includes(playlist.id) ? null : undefined);
}

/**
 * `why` is the refusal or the sign-in that asks for this. Then playlists that were not sent stay, out of sight, until the server says whose the next sign-in is.
 * After a sign-in the changes without an answer do too. A 401 or a sign-out ends the session of the one who leaves, so it removes the changes that needed it. One
 * that can be of another session is sealed. Without `why`, as after a sign-out, nothing else stays.
 * A 403 leaves the account signed in, so it keeps what is known about its playlists.
 */
export async function invalidateLibraryCache(why?: number | 'sign-in'): Promise<void> {
	const session = browserStorage('session');
	let context: string | null = null;
	try {
		context = session?.getItem(LIBRARY_AUTH_CONTEXT_KEY) ?? null;
	} catch {
		context = null;
	}
	const leaves = libraryScopeBinding(session);
	clearSnapshot(session);
	const local = browserStorage('local');
	clearSnapshot(local);
	clearFavoritesKeys(local, context, !!why);
	const hearts = new Set(context ? [`${LIBRARY_FAVORITES_KEY}.${context}`] : []);
	if (why !== 403) {
		clearAccountKeys(local, !!why, why === 'sign-in', leaves);
		for (const key of Object.keys(local ?? {})) if (key.startsWith(`${LIBRARY_FAVORITES_KEY}.`)) hearts.add(key);
	}
	const purge = local && hearts.size ? Promise.all([...hearts].map((key) => purgeFavorites(session, local, key))) : null;
	clearUsageWarnings();
	broadcastAuthTransition(local);
	if (purge) await Promise.race([purge, new Promise<void>((resolve) => setTimeout(resolve, 500))]);
}

export function staleLabel(savedAtIso: string, nowMs: number = Date.now()): string {
	const saved = new Date(savedAtIso);
	if (Number.isNaN(saved.getTime())) return 'stale — updated recently';
	const diffMs = Math.max(0, nowMs - saved.getTime());
	const minutes = Math.floor(diffMs / 60_000);
	let when: string;
	if (minutes < 1) when = 'just now';
	else if (minutes < 60) when = `${minutes}m ago`;
	else {
		const hours = Math.floor(minutes / 60);
		when = hours < 24 ? `${hours}h ago` : saved.toLocaleString();
	}
	return `stale — updated ${when}`;
}
