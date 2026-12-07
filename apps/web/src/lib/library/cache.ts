/**
 * Offline-friendly library snapshot cache.
 *
 * The library view renders a last-good `/api/library` payload from
 * tab-scoped `sessionStorage` after authentication succeeds in the current
 * page. A fresh success always replaces the snapshot. The badge text always
 * starts with `stale — updated` so the journey specs can pin it by substring.
 *
 * Bounded growth: the snapshot is capped by item count AND serialized
 * bytes. Eviction keeps the head of the list (the API's order) and drops
 * the tail first — oldest-last display order is preserved, the snapshot
 * never keeps more than `MAX_SNAPSHOT_ITEMS` entries or
 * `MAX_SNAPSHOT_BYTES` bytes, and `evictToCap` is the single place that
 * enforces both limits.
 */

import { clearUsageWarnings } from '../billing/usageWarnings.js';
import type { AccountSession } from '../auth-fence.js';

export interface LibraryItem {
	id: string;
	title?: string;
	artist?: string;
	[key: string]: unknown;
}

export interface LibrarySnapshot {
	/** ISO timestamp of the last successful fetch that produced this snapshot. */
	savedAt: string;
	items: LibraryItem[];
}

/** Base key for snapshots; the tab's authentication context scopes each value. */
export const LIBRARY_SNAPSHOT_KEY = 'nntune.library.snapshot.v1';
/** The queue stores only arranged IDs and the current ID under the verified tab context. */
export const LIBRARY_QUEUE_KEY = 'nntune.library.queue.v1';
export const LIBRARY_AUTH_CONTEXT_KEY = 'nntune.library.auth-context.v1';
/** Session-only provenance: JSON [auth-context, verified session binding]. */
export const LIBRARY_SESSION_BINDING_KEY = 'nntune.library.session-binding.v1';
export const LIBRARY_AUTH_TRANSITION_KEY = 'nntune.library.auth-transition.v1';
/**
 * Base key for device-local favorites. Values live in `localStorage` under
 * `${LIBRARY_FAVORITES_KEY}.${auth-context}` — the same session auth-context
 * scoping discipline as the snapshot keys — as a JSON array of track-id
 * strings. The bare base key is the legacy unscoped value, cleared (never
 * read) at the auth boundary.
 */
export const LIBRARY_FAVORITES_KEY = 'nntune.library.favorites.v1';
/**
 * Base key for device-local recent find queries; same auth-context scoping
 * and legacy-base-key handling as favorites (see `recent-finds.ts`).
 */
export const LIBRARY_RECENT_FINDS_KEY = 'nntune.library.recent-finds.v1';
/** Base key for device-local saved albums, artists and playlists (see `saved.svelte.ts`). */
export const LIBRARY_SAVED_KEY = 'nntune.library.saved.v1';

function libraryContext(session: SnapshotStorage | null): string | null {
	try { return session?.getItem(LIBRARY_AUTH_CONTEXT_KEY) || null; } catch { return null; }
}

export function libraryContextKey(session: SnapshotStorage | null, base: string): string | null {
	const context = libraryContext(session);
	return context ? `${base}.${context}` : null;
}

/** Pin the existing tab context to the account that verified the listing. */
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

/** A verified account label alone never authorizes import. */
export function verifiedFavoritesKey(session: SnapshotStorage | null, binding: string): string | null {
	const proof = provenance(session);
	return proof && proof[1] === binding ? `${LIBRARY_FAVORITES_KEY}.${proof[0]}` : null;
}

/** After verification, bind only a newly minted, unused scope. */
export function establishVerifiedLibraryScope(session: SnapshotStorage | null, binding: string): string | undefined {
	try {
		if (!session || session.getItem(LIBRARY_AUTH_CONTEXT_KEY)) return verifiedFavoritesKey(session, binding) ?? undefined;
		const context = crypto.randomUUID(), key = `${LIBRARY_FAVORITES_KEY}.${context}`;
		if (browserStorage('local')?.getItem(key) !== null) return;
		// Publish the context last; a failed write leaves no usable provenance.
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

/** Maximum tracks kept in the snapshot (count cap). */
export const MAX_SNAPSHOT_ITEMS = 200;

/** Maximum serialized snapshot size in bytes (byte cap). */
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

/** Occurrence identity is separate from the legacy playback id. */
export function libraryItemKey(item: LibraryItem): string {
	return typeof item.occurrence_key === 'string' && item.occurrence_key.length > 0
		? `occurrence:${item.occurrence_key}`
		: `id:${item.id}`;
}

/** Keep the first copy of each occurrence, preserving the API's order. */
function dedupeByKey(items: LibraryItem[]): LibraryItem[] {
	const seen = new Set<string>();
	return items.filter((item) => {
		const key = libraryItemKey(item);
		if (seen.has(key)) return false;
		seen.add(key);
		return true;
	});
}

/**
 * Normalize an unknown API payload into a list of items. Accepts either a
 * bare array (the documented `/api/library` shape) or `{ items: [...] }`
 * and drops entries without a string `id` so one malformed row can never
 * blank the list. Duplicate occurrence keys (or legacy ids) keep their
 * first row so repeated recordings survive without duplicate render keys.
 */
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

/** Serialized byte size of a snapshot candidate (items + timestamp). */
export function snapshotByteSize(items: LibraryItem[], savedAt: string): number {
	return utf8Bytes(JSON.stringify({ savedAt, items }));
}

/**
 * Enforce both caps. Count first, then bytes: repeatedly drop the tail
 * until the serialized form fits. Keeping the head preserves the API's
 * order; dropping the tail is the documented eviction.
 */
export function evictToCap(
	items: LibraryItem[],
	maxItems: number = MAX_SNAPSHOT_ITEMS,
	maxBytes: number = MAX_SNAPSHOT_BYTES
): LibraryItem[] {
	const kept = items.slice(0, Math.max(0, maxItems));
	const probeAt = new Date().toISOString();
	if (snapshotByteSize(kept, probeAt) <= maxBytes) return kept;

	// Find the largest head prefix that fits without repeatedly serializing each tail drop.
	let low = 0;
	let high = kept.length;
	while (low < high) {
		const middle = Math.ceil((low + high) / 2);
		if (snapshotByteSize(kept.slice(0, middle), probeAt) <= maxBytes) low = middle;
		else high = middle - 1;
	}
	// An oversized single item is dropped rather than persisting over the cap.
	return kept.slice(0, low);
}

export function encodeSnapshot(items: LibraryItem[], nowMs: number = Date.now()): LibrarySnapshot {
	return { savedAt: new Date(nowMs).toISOString(), items: evictToCap(items) };
}

/** Parse a raw stored value; returns null for missing/corrupt/foreign shapes. */
export function decodeSnapshot(raw: string | null): LibrarySnapshot | null {
	if (!raw) return null;
	try {
		const parsed = JSON.parse(raw) as Partial<LibrarySnapshot>;
		if (typeof parsed.savedAt !== 'string' || Number.isNaN(Date.parse(parsed.savedAt))) {
			return null;
		}
		if (!Array.isArray(parsed.items)) return null;
		// Deduplicate before capping: a repeated row must not consume count
		// or byte budget that a unique row behind it would otherwise get,
		// and restored rows must satisfy the same keyed-list uniqueness
		// rule as freshly normalized API rows.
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

/** Persist a fresh fetch result, enforcing caps; returns what was stored. */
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
	} catch {
		// Quota or privacy mode: the in-memory snapshot still renders this
		// visit; the next load simply has no stale fallback.
	}
	return snapshot;
}

export function clearLibraryQueue(storage: SnapshotStorage | null): void {
	const key = libraryContextKey(storage, LIBRARY_QUEUE_KEY);
	try { if (key) storage?.removeItem(key); } catch { /* Storage may be unavailable. */ }
}

export function clearSnapshot(storage: SnapshotStorage | null): void {
	if (!storage) return;
	clearLibraryQueue(storage);
	try {
		const key = snapshotKey(storage);
		// Revoke access to the snapshot before attempting to remove its bytes.
		storage.removeItem(LIBRARY_AUTH_CONTEXT_KEY);
		storage.removeItem(LIBRARY_SESSION_BINDING_KEY);
		if (key) storage.removeItem(key);
		storage.removeItem(LIBRARY_SNAPSHOT_KEY);
	} catch {
		// Best effort; a stale key is never read without its auth context.
	}
}

/** Notify other open tabs that the browser is crossing an auth boundary. */
export function broadcastAuthTransition(storage: SnapshotStorage | null): void {
	if (!storage) return;
	try {
		const transitionId = globalThis.crypto?.randomUUID?.() ?? `${Date.now()}-${Math.random()}`;
		storage.setItem(LIBRARY_AUTH_TRANSITION_KEY, transitionId);
		storage.removeItem(LIBRARY_AUTH_TRANSITION_KEY);
	} catch {
		// Storage may be unavailable in privacy-restricted browser contexts.
	}
}

export async function withFavoritesLock<T>(key: string, run: () => T | Promise<T>, unavailable?: () => void): Promise<T | null> {
	try {
		const locks = globalThis.navigator?.locks;
		if (locks) return await locks.request(key, { mode: 'exclusive' }, (lock) => lock ? run() : null);
	} catch { /* A rejected lock must not enable an unlocked edit. */ }
	unavailable?.();
	return null;
}

// Session storage carries only purge markers (no favorite IDs) across a redirect.
export async function purgeFavorites(session: SnapshotStorage | null, local: SnapshotStorage, key: string) {
	try { session?.setItem(key, ''); } catch { /* Storage may be full or blocked. */ }
	const remove = () => {
		try {
			local.removeItem(key);
			session?.removeItem(key);
		} catch { /* Best effort; keep the marker if removal failed. */ }
	};
	await withFavoritesLock(key, remove, remove); // Deletion only when locks are unavailable.
}

export function resumeFavoritesPurges(): void {
	const session = browserStorage('session');
	const local = browserStorage('local');
	if (!session || !local) return;
	for (const key of Object.keys(session)) {
		if (key.startsWith(`${LIBRARY_FAVORITES_KEY}.`)) void purgeFavorites(session, local, key);
	}
}

/**
 * Drop legacy favorites, recent finds and saved items at the auth boundary; values are
 * removed, never parsed, so a corrupt value is cleared without error.
 */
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
	} catch {
		// Best effort; a key without its auth context is never read.
	}
}

/**
 * Cross an auth boundary: drop this tab's snapshots (current session-scoped
 * and the legacy shared localStorage copy) and its device-local favorites,
 * clear the billing usage-warning flags (keyed period+threshold with no
 * account identity, so they must not survive into the next account on a
 * shared browser), and tell other tabs to do the same. Never throws, so
 * it is safe to call right after a credential exchange succeeds.
 */
export async function invalidateLibraryCache(): Promise<void> {
	const session = browserStorage('session');
	// Capture the auth context before clearSnapshot revokes it: the scoped
	// favorites key in localStorage derives from it.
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
	broadcastAuthTransition(local);
	if (purge) await Promise.race([purge, new Promise<void>((resolve) => setTimeout(resolve, 500))]);
}

/**
 * Badge copy for a stale snapshot. Always prefixed with `stale — updated`
 * (em dash) so specs can assert the prefix without depending on locale
 * date formatting.
 */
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
