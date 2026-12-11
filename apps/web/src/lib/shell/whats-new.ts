import { browserStorage, libraryContextKey, type SnapshotStorage } from '../library/cache.js';

export const WHATS_NEW_SEEN_KEY = 'nntune.library.whats-new-seen.v1';
export const WHATS_NEW_RELEASES_KEY = 'nntune.library.whats-new-releases.v1';
const SEEN_RELEASES_CAP = 100;

export function unreadCount(times: readonly (number | null)[], seenAt: number | null): number {
	return seenAt === null ? 0 : times.filter((time) => time !== null && time > seenAt).length;
}

export function unreadReleases(ids: readonly string[], seen: readonly string[] | null): number {
	return seen === null ? 0 : ids.filter((id) => !seen.includes(id)).length;
}

export function rememberReleases(seen: readonly string[] | null, ids: readonly string[]): string[] {
	return [...new Set([...ids, ...(seen ?? [])])].slice(0, SEEN_RELEASES_CAP);
}

function read(session: SnapshotStorage | null, base: string, local: SnapshotStorage | null): string | null {
	const key = libraryContextKey(session, base);
	if (!key || !local) return null;
	try {
		return local.getItem(key);
	} catch {
		return null;
	}
}

function write(session: SnapshotStorage | null, base: string, value: string, local: SnapshotStorage | null): void {
	const key = libraryContextKey(session, base);
	if (!key || !local) return;
	try {
		local.setItem(key, value);
	} catch {}
}

export function loadSeenAt(session: SnapshotStorage | null, local: SnapshotStorage | null = browserStorage('local')): number | null {
	const value = Number(read(session, WHATS_NEW_SEEN_KEY, local));
	return Number.isFinite(value) && value > 0 ? value : null;
}

export function saveSeenAt(session: SnapshotStorage | null, seenAt: number, local: SnapshotStorage | null = browserStorage('local')): void {
	write(session, WHATS_NEW_SEEN_KEY, String(seenAt), local);
}

export function loadSeenReleases(session: SnapshotStorage | null, local: SnapshotStorage | null = browserStorage('local')): string[] | null {
	try {
		const ids: unknown = JSON.parse(read(session, WHATS_NEW_RELEASES_KEY, local) ?? 'null');
		return Array.isArray(ids) && ids.every((id) => typeof id === 'string') ? ids.slice(0, SEEN_RELEASES_CAP) : null;
	} catch {
		return null;
	}
}

export function saveSeenReleases(session: SnapshotStorage | null, ids: readonly string[], local: SnapshotStorage | null = browserStorage('local')): void {
	write(session, WHATS_NEW_RELEASES_KEY, JSON.stringify(ids), local);
}
