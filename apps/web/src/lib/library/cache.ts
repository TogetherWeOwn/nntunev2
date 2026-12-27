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
/** Playlists that never reached the server, locked by `unsent.ts`. */
export const UNSENT_KEY = 'nntune.unsent.v1';
/** Those that only the tab they were in can open. */
export const UNSENT_TAB_KEY = `${UNSENT_KEY}.tab`;
/** Whose the account data in this browser is: the auth generation it was last checked in, and that sign-in's session binding. Only `-` once that is over. */
export const LIBRARY_OWNER_KEY = 'nntune.library.owner.v1';
/** The key of `signed-in-email.ts`. Importing it from there puts `/login` over its first-load limit. */
const SIGNED_IN_EMAIL_KEY = 'nntune:signed-in-email';

function libraryContext(session: SnapshotStorage | null): string | null | undefined {
	try { return session?.getItem(LIBRARY_AUTH_CONTEXT_KEY) || null; } catch { return undefined; }
}

export function readLibraryContextKey(session: SnapshotStorage | null, base: string): string | null | undefined {
	if (ownerInDoubt(session)) return undefined;
	const context = libraryContext(session);
	return context == null ? context : `${base}.${context}`;
}

/** Empty if no page of this version has checked it yet. */
export function storageOwner(): [generation?: string, binding?: string] {
	try { return browserStorage('local')?.getItem(LIBRARY_OWNER_KEY)?.split(' ') as [string, string?] ?? []; } catch { return []; }
}

/** True while what is stored can be another account's: someone tried to sign in after it was checked, this tab's part is from before that, or no one has checked it. */
export function ownerInDoubt(session = browserStorage('session')): boolean {
	const [generation, binding] = storageOwner(), tab = provenance(session)?.[1];
	if (!binding) return !!tab;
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
function claimStorage(session: SnapshotStorage, binding: string): void {
	const local = browserStorage('local'), [, owner] = storageOwner(), now = local?.getItem(AUTH_GENERATION_KEY), [context, tab] = provenance(session) ?? [];
	if (!local || !now) return;
	const replaced = !!owner && owner !== binding, foreign = !!tab && tab !== binding;
	// Without an owner nobody knows whose the records of the other tabs are.
	if (!owner) clearTabs(local, context);
	if (replaced) void invalidateLibraryCache();
	else if (foreign) {
		for (const base of TAB_KEYS) clearRecord(`${base}.${context}`, tab);
		void purgeFavorites(session, local, `${LIBRARY_FAVORITES_KEY}.${context}`);
		clearSnapshot(session);
	}
	if (replaced || foreign) session.removeItem(SIGNED_IN_EMAIL_KEY);
	local.setItem(LIBRARY_OWNER_KEY, `${now} ${binding}`);
}

export function establishVerifiedLibraryScope(session: SnapshotStorage | null, binding: string): string | undefined {
	try {
		if (session) claimStorage(session, binding);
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
		const key = snapshotKey(storage), tabs = unsentTabs(storage);
		// Only this tab can say whose its playlists are, until they are locked.
		if (tabs.length && hasUnsent()) storage.setItem(UNSENT_TAB_KEY, JSON.stringify(tabs));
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

function clearFavoritesKeys(storage: SnapshotStorage | null, context: string | null, signIn: string | null): void {
	if (!storage) return;
	try {
		storage.removeItem(LIBRARY_FAVORITES_KEY);
		if (context) {
			storage.removeItem(`${LIBRARY_RECENT_FINDS_KEY}.${context}`);
			clearRecord(`${LIBRARY_SAVED_KEY}.${context}`, signIn);
		}
		storage.removeItem(LIBRARY_RECENT_FINDS_KEY);
		storage.removeItem(LIBRARY_SAVED_KEY);
	} catch {}
}

/** Every tab stores these under its own name, and a closed tab cannot clear them. */
const TAB_KEYS = [LIBRARY_OPENED_KEY, LIBRARY_SAVED_KEY, LIBRARY_RECENT_FINDS_KEY];

/** A playlist from before playlists moved to the server. Until it is imported, this browser can have the only copy. `signIn` is the session binding it belongs to. */
export interface LegacyPlaylist {
	id: string;
	title: string;
	trackIds: string[];
	signIn?: string;
	/** `unsent.ts` has locked a copy for its member, so this one goes with the sign-in. */
	locked?: boolean;
}

/** The kind of a playlist that waits to be locked. Earlier versions do not know it, so they show and send it to nobody. */
const WAITING = 'waiting';
/** Earlier versions do not read the sign-in, so one that is served again sends the playlists of its tab like any other. */
export const storedLegacy = ({ locked, signIn, ...playlist }: LegacyPlaylist, kind = WAITING) => ({ kind, ...playlist, ...(signIn && { [locked ? 'locked' : 'signIn']: signIn }) });

export function parseLegacy(value: unknown): LegacyPlaylist | null {
	if (!value || typeof value !== 'object') return null;
	const { kind, id, title, trackIds, locked, signIn = locked } = value as Record<string, unknown>;
	if (!['playlist', WAITING].includes(kind as string) || typeof id !== 'string' || !id || typeof title !== 'string') return null;
	return {
		id, title, trackIds: Array.isArray(trackIds) ? trackIds.filter((track) => typeof track === 'string') : [],
		...(typeof signIn === 'string' && { signIn }), ...(!!locked && { locked: true })
	};
}

/** What a tab has in its record of saved items. */
export function savedEntries(key: string): unknown[] {
	try {
		const entries: unknown = JSON.parse(browserStorage('local')?.getItem(key) ?? '[]');
		return Array.isArray(entries) ? entries : [];
	} catch { return []; }
}

/**
 * Clears what a tab stored. A playlist that is not locked stays and waits for that, because this can be the only copy. `signIn` is whose it is if it does not say so.
 * One without a name is a copy if the storage has had an owner, see `readable` in `unsent.ts`.
 */
function clearRecord(key: string, signIn?: string | null) {
	const local = browserStorage('local'), [checked] = storageOwner();
	const unsent = key.startsWith(LIBRARY_SAVED_KEY) ? savedEntries(key).flatMap((entry) => parseLegacy(entry) ?? []).filter((playlist) => !playlist.locked && (playlist.signIn || !checked)) : [];
	try {
		if (unsent.length) local?.setItem(key, JSON.stringify(unsent.map((playlist) => storedLegacy({ ...(signIn && { signIn }), ...playlist }))));
		else local?.removeItem(key);
	} catch {}
}

function clearTabs(local: SnapshotStorage, except?: string) {
	for (const key of Object.keys(local)) if (TAB_KEYS.some((base) => key.startsWith(`${base}.`)) && !(except && key.endsWith(except))) clearRecord(key);
}

/** The context and the sign-in of this tab, and of each that it had before while there can be playlists that only it can open. */
export function unsentTabs(session: SnapshotStorage): [context: string, signIn: string][] {
	const own = provenance(session);
	try { return [...new Map<string, string>([...(own ? [own] : []), ...JSON.parse(session.getItem(UNSENT_TAB_KEY) ?? '[]')])]; } catch { return own ? [own] : []; }
}

/** True if this browser can have playlists that never reached the server. */
export function hasUnsent(): boolean {
	try {
		return Object.entries(window.localStorage).some(([key, value]) => key.startsWith(UNSENT_KEY) || (key.startsWith(LIBRARY_SAVED_KEY) && /"(playlist|waiting)"/.test(value)));
	} catch { return false; }
}

/** A 403 leaves the account signed in, so it keeps what the other tabs have. */
export async function invalidateLibraryCache(status?: number): Promise<void> {
	const session = browserStorage('session');
	let context: string | null = null;
	try {
		context = session?.getItem(LIBRARY_AUTH_CONTEXT_KEY) ?? null;
	} catch {
		context = null;
	}
	const signIn = libraryScopeBinding(session);
	clearSnapshot(session);
	const local = browserStorage('local');
	clearSnapshot(local);
	clearFavoritesKeys(local, context, signIn);
	const hearts = new Set(context ? [`${LIBRARY_FAVORITES_KEY}.${context}`] : []);
	if (status !== 403) {
		if (local) clearTabs(local);
		try { if (storageOwner()[0]) local?.setItem(LIBRARY_OWNER_KEY, '-'); } catch {}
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
