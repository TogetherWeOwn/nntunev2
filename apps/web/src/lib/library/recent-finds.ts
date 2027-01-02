import {
	LIBRARY_RECENT_FINDS_KEY,
	libraryContextKey,
	storedContextKey,
	type SnapshotStorage
} from './cache.js';

export const MAX_RECENT_FINDS = 5;
export const MAX_RECENT_FIND_LENGTH = 120;

export function recentFindsKey(session: SnapshotStorage | null): string | null {
	return libraryContextKey(session, LIBRARY_RECENT_FINDS_KEY);
}

function isStoredQuery(value: unknown): value is string {
	return (
		typeof value === 'string' &&
		value.length > 0 &&
		value === value.trim() &&
		value.length <= MAX_RECENT_FIND_LENGTH
	);
}

export function recordRecentFind(list: readonly string[], query: unknown): readonly string[] {
	if (typeof query !== 'string') return list;
	const trimmed = query.trim();
	if (!isStoredQuery(trimmed)) return list;
	if (list[0] === trimmed) return list;
	return [trimmed, ...list.filter((entry) => entry !== trimmed)].slice(0, MAX_RECENT_FINDS);
}

export function loadRecentFinds(
	session: SnapshotStorage | null,
	local: SnapshotStorage | null
): string[] {
	const key = recentFindsKey(session);
	if (!local || !key) return [];
	try {
		const raw = local.getItem(key);
		if (!raw) return [];
		const parsed: unknown = JSON.parse(raw);
		if (!Array.isArray(parsed) || parsed.length > MAX_RECENT_FINDS) return [];
		return [...new Set(parsed.filter(isStoredQuery))];
	} catch {
		return [];
	}
}

export function saveRecentFinds(
	session: SnapshotStorage | null,
	local: SnapshotStorage | null,
	queries: readonly string[]
): void {
	const key = recentFindsKey(session);
	if (!local || !key) return;
	try {
		local.setItem(key, JSON.stringify(queries.filter(isStoredQuery).slice(0, MAX_RECENT_FINDS)));
	} catch {}
}

export function clearRecentFindsAtAuthBoundary(
	session: SnapshotStorage | null,
	local: SnapshotStorage | null
): void {
	if (!local) return;
	const key = storedContextKey(session, LIBRARY_RECENT_FINDS_KEY);
	try {
		if (key) local.removeItem(key);
		local.removeItem(LIBRARY_RECENT_FINDS_KEY);
	} catch {}
}
