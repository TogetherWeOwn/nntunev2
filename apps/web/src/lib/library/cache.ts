import { clearUsageWarnings } from '../billing/usageWarnings.js';
import type { AccountSession } from '../auth-fence.js';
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

function libraryContext(session: SnapshotStorage | null): string | null | undefined {
	try { return session?.getItem(LIBRARY_AUTH_CONTEXT_KEY) || null; } catch { return undefined; }
}

export function readLibraryContextKey(session: SnapshotStorage | null, base: string): string | null | undefined {
	const context = libraryContext(session);
	return context == null ? context : `${base}.${context}`;
}

export function libraryContextKey(session: SnapshotStorage | null, base: string): string | null {
	return readLibraryContextKey(session, base) ?? null;
}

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

export function establishVerifiedLibraryScope(session: SnapshotStorage | null, binding: string): string | undefined {
	try {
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
	const key = libraryContextKey(storage, LIBRARY_QUEUE_KEY);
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

export type AuthTransitionKind = 'signout' | 'signin';

export const isAuthTransitionEvent = (
	event: Pick<StorageEvent, 'key'> & Partial<Pick<StorageEvent, 'oldValue' | 'newValue'>>
): boolean => event.key === LIBRARY_AUTH_TRANSITION_KEY && !(event.oldValue != null && event.newValue === null);

export const isSignInTransition = (
	event: Pick<StorageEvent, 'key'> & Partial<Pick<StorageEvent, 'oldValue' | 'newValue'>>
): boolean => isAuthTransitionEvent(event) && typeof event.newValue === 'string' && event.newValue.startsWith('signin:');

export function broadcastAuthTransition(storage: SnapshotStorage | null, kind: AuthTransitionKind = 'signout'): void {
	if (!storage) return;
	try {
		const transitionId = globalThis.crypto?.randomUUID?.() ?? `${Date.now()}-${Math.random()}`;
		storage.setItem(LIBRARY_AUTH_TRANSITION_KEY, kind === 'signin' ? `signin:${transitionId}` : transitionId);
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

function clearFavoritesKeys(storage: SnapshotStorage | null, context: string | null): void {
	if (!storage) return;
	try {
		storage.removeItem(LIBRARY_FAVORITES_KEY);
		if (context) {
			storage.removeItem(`${LIBRARY_RECENT_FINDS_KEY}.${context}`);
			storage.removeItem(`${LIBRARY_SAVED_KEY}.${context}`);
		}
		storage.removeItem(LIBRARY_RECENT_FINDS_KEY);
		storage.removeItem(LIBRARY_SAVED_KEY);
	} catch {}
}

export async function invalidateLibraryCache(kind: AuthTransitionKind = 'signout'): Promise<void> {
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
	clearFavoritesKeys(local, context);
	const purge = context && local ? purgeFavorites(session, local, `${LIBRARY_FAVORITES_KEY}.${context}`) : null;
	clearUsageWarnings();
	broadcastAuthTransition(local, kind);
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
