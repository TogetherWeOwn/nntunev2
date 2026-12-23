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
	if (accessEntries().map(sentBy).some((signIn) => signIn !== binding && (binding || signIn !== NOBODY))) return true;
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
	settleAccess(binding, earlier, held);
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

function clearAccountKeys(storage: SnapshotStorage | null, keepUnsent: boolean, keepAccess: boolean): void {
	if (!storage) return;
	try {
		for (const key of Object.keys(storage)) {
			if (TAB_KEYS.some((base) => key.startsWith(`${base}.`))) clearRecord(key, keepUnsent);
		}
		// They stay together: the owner can be all that says whose the changes are, and the version before removes them for another member only if it finds it.
		if (!keepAccess || !accessEntries().length) {
			storage.removeItem(PLAYLIST_ACCESS_KEY);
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

/** As in `storeAccess`, what must not stay goes even if the browser refuses the shorter record. */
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

/**
 * Per playlist whether the server last said it is public, then each change to that without an answer, then the sign-in that sent them. The entry never moves, so
 * whenever another tab looks or writes, it is whole. One of `NOBODY`, or without a name as the version before stored it, can be anyone's.
 */
type AccessEntry = [id: string, access: PlaylistAccess, signIn?: string];
export type PlaylistAccess = readonly [said: boolean, ...sent: (readonly [name: string, is_public: boolean])[]];

function accessEntries(): AccessEntry[] {
	try {
		const entries: unknown = JSON.parse(browserStorage('local')?.getItem(PLAYLIST_ACCESS_KEY) ?? '[]');
		return Array.isArray(entries) ? entries : [];
	} catch { return []; }
}

/**
 * In place of the sign-in when the server could not say whose it is. It is never the owner's: another account can be signed in by the time a tab stores this.
 * Only a list of playlists tells. It is as long as the name of a sign-in, so that one fits in its place even in a full storage.
 */
const NOBODY = '?'.repeat(43);
const sentBy = ([, , signIn = NOBODY]: AccessEntry) => signIn;

export const changedPlaylists = () => accessEntries().map(([id]) => id);
export const hasAccessOfNobody = () => accessEntries().some((entry) => sentBy(entry) === NOBODY);

/** What the owner of the storage left without an answer, or can have left. It is about a playlist, so it shows only to who has that one. */
export const ownAccess = () => accessEntries().filter((entry) => [storageSignIn(), NOBODY].includes(sentBy(entry))).map(([id, access]) => [id, access] as const);

/**
 * False if the browser refused, and then the earlier ones stay. `signIn` is whose the change of `made` is, if the server just said so.
 * It need not be the owner any more: another tab can have learned of the next one since.
 */
export function storeOwnAccess(own: ReadonlyMap<string, PlaylistAccess>, made?: string, signIn = NOBODY): boolean {
	const before = accessEntries(), others = before.filter((entry) => ![storageSignIn(), NOBODY].includes(sentBy(entry)));
	const names = new Map(before.filter((entry) => !others.includes(entry)).map((entry) => [entry[0], sentBy(entry)]));
	return storeAccess([...others, ...[...own].map(([id, access]): AccessEntry => [id, access, names.get(id) ?? (id === made ? signIn : NOBODY)])], true);
}

/** Removing needs no room, so a record that must not stay goes even if the new one cannot be stored. */
function storeAccess(entries: AccessEntry[], oldCanStay: boolean): boolean {
	const local = browserStorage('local');
	try {
		local?.setItem(PLAYLIST_ACCESS_KEY, JSON.stringify(entries));
		return true;
	} catch {
		if (!oldCanStay) local?.removeItem(PLAYLIST_ACCESS_KEY);
		return false;
	}
}

/**
 * Decides whose the unanswered changes are. A new sign-in leaves the old one valid, so a change can still land: those of `earlier` come along if the server said
 * that it was this member's. One to a playlist that this member has is this member's, and one to a playlist that was looked for and is not there goes. All others
 * wait, also if the server does not say whose `earlier` was. No entry gets longer, so a full storage cannot stop this. If storage takes nothing at all, only a new name is missing, and every playlist stays in doubt.
 */
function settleAccess(binding: string, earlier?: EarlierSignIn, held?: HeldPlaylists) {
	const before = accessEntries(), after = before.flatMap((entry): AccessEntry[] => {
		const [id, access] = entry, signIn = sentBy(entry), has = held?.get(id);
		if (has === false) return [];
		if (has || signIn === binding || (earlier?.sameMember && signIn === earlier.signIn)) return [[id, access, binding]];
		return signIn === earlier?.signIn && earlier.sameMember === false ? [] : [entry];
	});
	if (JSON.stringify(after) !== JSON.stringify(before)) storeAccess(after, after.length === before.length);
}

/** An earlier sign-in to ask the server about, if a playlist or an unanswered change of one is still here. Not one of `asked`: the answer can leave it as it is. */
export function earlierSignIn(current?: string, asked: readonly string[] = []): string | undefined {
	const next = (signIn?: string) => !!signIn && signIn !== NOBODY && signIn !== current && !asked.includes(signIn);
	const signIn = accessEntries().map(sentBy).find(next);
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
 * After a sign-in the changes without an answer do too. A 401 ends the session they need, so it removes them. Without `why`, as after a sign-out, nothing stays.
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
	clearSnapshot(session);
	const local = browserStorage('local');
	clearSnapshot(local);
	clearFavoritesKeys(local, context, !!why);
	const hearts = new Set(context ? [`${LIBRARY_FAVORITES_KEY}.${context}`] : []);
	if (why !== 403) {
		clearAccountKeys(local, !!why, why === 'sign-in');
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
