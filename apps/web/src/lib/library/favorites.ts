import {
	LIBRARY_FAVORITES_KEY,
	libraryContextKey,
	purgeFavorites,
	storedContextKey,
	withFavoritesLock,
	type SnapshotStorage
} from './cache.js';

export function favoritesKey(session: SnapshotStorage | null): string | null {
	return libraryContextKey(session, LIBRARY_FAVORITES_KEY);
}

function isStoredId(value: unknown): value is string {
	return typeof value === 'string' && value.length > 0;
}

export function loadFavorites(
	session: SnapshotStorage | null,
	local: SnapshotStorage | null,
	fallback: readonly string[] = []
): string[] {
	const key = favoritesKey(session);
	if (!local || !key) return [...fallback];
	let raw: string | null;
	try {
		raw = local.getItem(key);
	} catch {
		return [...fallback];
	}
	try {
		if (!raw) return [];
		const parsed: unknown = JSON.parse(raw);
		if (!Array.isArray(parsed)) return [];
		return [...new Set(parsed.filter(isStoredId))];
	} catch {
		return [];
	}
}

export async function updateStoredFavorites(
	session: SnapshotStorage | null,
	local: SnapshotStorage | null,
	key: string | null,
	update: (latest: string[]) => readonly string[],
	verify?: () => Promise<boolean>,
	runIfCurrent?: <T>(commit: () => T) => Promise<T | undefined>
): Promise<string[] | null> {
	if (!local || !key || favoritesKey(session) !== key) return null;
	const commit = () => {
		if (favoritesKey(session) !== key) return null;
		const raw = local.getItem(key);
		const parsed: unknown = raw === null ? [] : JSON.parse(raw);
		if (!Array.isArray(parsed) || !parsed.every(isStoredId)) return null;
		const latest = [...new Set<string>(parsed)];
		const committed = [...new Set(update(latest.slice()))];
		if (!committed.every(isStoredId) || favoritesKey(session) !== key) return null;
		const encoded = JSON.stringify(committed);
		if (encoded !== JSON.stringify(latest)) local.setItem(key, encoded);
		return committed;
	};
	return withFavoritesLock(key, async () => {
		if (favoritesKey(session) !== key || (verify && !(await verify()))) return null;
		return runIfCurrent ? (await runIfCurrent(commit)) ?? null : commit();
	});
}

export function saveFavorites(
	session: SnapshotStorage | null,
	local: SnapshotStorage | null,
	ids: readonly string[]
): boolean {
	const key = favoritesKey(session);
	if (!local || !key) return false;
	try {
		local.setItem(key, JSON.stringify(ids.filter(isStoredId)));
		return true;
	} catch {
		return false;
	}
}

export function selectFavoriteItems<T extends { id: string }>(
	orderedItems: readonly T[],
	favoriteIds: readonly string[]
): T[] {
	const starred = new Set(favoriteIds);
	return orderedItems.filter((item) => starred.has(item.id));
}

export async function clearFavoritesAtAuthBoundary(
	session: SnapshotStorage | null,
	local: SnapshotStorage | null
): Promise<void> {
	if (!local) return;
	const key = storedContextKey(session, LIBRARY_FAVORITES_KEY);
	try {
		local.removeItem(LIBRARY_FAVORITES_KEY);
	} catch {}
	if (key) await purgeFavorites(session, local, key);
}
