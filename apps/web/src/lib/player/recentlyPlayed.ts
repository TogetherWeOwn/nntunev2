import { MAX_OPAQUE_ID_CHARS, MAX_SERIALIZED_CHARS } from './localStateBounds.js';

export const RECENTLY_PLAYED_STORAGE_KEY = 'nntune:demo-recently-played:v1';
export const MAX_RECENTLY_PLAYED = 10;

export interface RecentEntry {
	trackId: string;
	playedAt: number;
}

export interface RecentlyPlayedStoreDeps {
	storage: Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;
	storageKey?: string;
	now?: () => number;
}

export interface RecentlyPlayedStore {
	entries(): RecentEntry[];
	record(trackId: string, playedAt?: number): void;
	replay(trackId: string): void;
	forget(trackId: string): void;
	clear(): void;
}

function isValidId(trackId: unknown): trackId is string {
	return (
		typeof trackId === 'string' &&
		trackId.trim() !== '' &&
		trackId.length <= MAX_OPAQUE_ID_CHARS
	);
}

function isValidPlayedAt(playedAt: unknown): playedAt is number {
	return typeof playedAt === 'number' && Number.isFinite(playedAt) && playedAt >= 0;
}

function isValidEntry(value: unknown): value is RecentEntry {
	if (typeof value !== 'object' || value === null) return false;
	const { trackId, playedAt } = value as Record<string, unknown>;
	return isValidId(trackId) && isValidPlayedAt(playedAt);
}

export function createRecentlyPlayedStore({
	storage,
	storageKey = RECENTLY_PLAYED_STORAGE_KEY,
	now = Date.now
}: RecentlyPlayedStoreDeps): RecentlyPlayedStore {
	let cached: RecentEntry[] | null = null;

	function readStorage(): RecentEntry[] | null {
		let raw: string | null;
		try {
			raw = storage.getItem(storageKey);
		} catch {
			return null;
		}
		if (raw === null) return [];
		if (raw.length > MAX_SERIALIZED_CHARS) return [];
		let parsed: unknown;
		try {
			parsed = JSON.parse(raw);
		} catch {
			return [];
		}
		if (!Array.isArray(parsed)) return [];
		const seen = new Set<string>();
		const entries: RecentEntry[] = [];
		for (const item of parsed) {
			if (!isValidEntry(item)) continue;
			if (seen.has(item.trackId)) continue;
			seen.add(item.trackId);
			entries.push({ trackId: item.trackId, playedAt: item.playedAt });
			if (entries.length >= MAX_RECENTLY_PLAYED) break;
		}
		return entries;
	}

	function write(entries: RecentEntry[]): void {
		try {
			storage.setItem(storageKey, JSON.stringify(entries));
		} catch {}
	}

	function current(): RecentEntry[] {
		if (cached === null) {
			const fresh = readStorage();
			if (fresh === null) return [];
			cached = fresh;
		}
		return cached;
	}

	function commit(next: RecentEntry[]): void {
		if (cached !== null) cached = next;
		write(next);
	}

	function snapshot(entries: RecentEntry[]): RecentEntry[] {
		return entries.map((entry) => ({ trackId: entry.trackId, playedAt: entry.playedAt }));
	}

	return {
		entries() {
			return snapshot(current());
		},
		record(trackId, playedAt = now()) {
			if (!isValidId(trackId) || !isValidPlayedAt(playedAt)) return;
			const rest = current().filter((entry) => entry.trackId !== trackId);
			if (cached === null) return;
			commit([{ trackId, playedAt }, ...rest].slice(0, MAX_RECENTLY_PLAYED));
		},
		replay(trackId) {
			if (!isValidId(trackId)) return;
			const list = current();
			if (!list.some((entry) => entry.trackId === trackId)) return;
			const playedAt = now();
			if (!isValidPlayedAt(playedAt)) return;
			const rest = list.filter((entry) => entry.trackId !== trackId);
			commit([{ trackId, playedAt }, ...rest].slice(0, MAX_RECENTLY_PLAYED));
		},
		forget(trackId) {
			if (!isValidId(trackId)) return;
			const list = current();
			if (!list.some((entry) => entry.trackId === trackId)) return;
			commit(list.filter((entry) => entry.trackId !== trackId));
		},
		clear() {
			commit([]);
		}
	};
}

export function formatRecentPlayedAt(playedAt: number, now: number): string {
	const elapsed = now - playedAt;
	if (elapsed < 60_000) return 'just now';
	if (elapsed < 3_600_000) return `${Math.floor(elapsed / 60_000)} min ago`;
	if (elapsed < 86_400_000) return `${Math.floor(elapsed / 3_600_000)} hr ago`;
	return `${Math.floor(elapsed / 86_400_000)} d ago`;
}
