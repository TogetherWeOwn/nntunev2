import { browserStorage, clearLibraryQueue, libraryContextKey, LIBRARY_QUEUE_KEY, type SnapshotStorage } from '../library/cache.js';
import { decodeQueue, serializeQueue, type QueueState, type Track } from './queue.js';

const MAX_SAVED_LENGTH = 524_288;

const isTrack = (value: unknown): value is Track => typeof value === 'object' && value !== null &&
	(['id', 'title', 'artist', 'streamUrl'] as const).every((field) => typeof (value as Partial<Track>)[field] === 'string');

/** Library rebuilds the songs it lists from their ids. It cannot rebuild an album's edition, so other songs are saved whole. */
function encode(state: QueueState, listed: ReadonlySet<string>): string {
	const order = serializeQueue(state);
	const unlisted = new Map(state.tracks.filter(({ id }) => !listed.has(id)).map((track) => [track.id, { ...track, streamUrl: '' }]));
	return unlisted.size ? JSON.stringify({ ...JSON.parse(order), tracks: [...unlisted.values()] }) : order;
}

function decode(raw: string, catalogue: readonly Track[]): QueueState | null {
	try {
		const { tracks, ...order } = JSON.parse(raw);
		return Array.isArray(tracks)
			? decodeQueue(JSON.stringify(order), [...tracks.filter(isTrack), ...catalogue])
			: decodeQueue(raw, catalogue);
	} catch {
		return null;
	}
}

export function createLibraryQueuePersistence() {
	let scope: { storage: SnapshotStorage; key: string; listed: ReadonlySet<string>; saved: string | null } | undefined;

	function restore(storage: SnapshotStorage, live: QueueState, catalogue: readonly Track[]): QueueState | null {
		const key = libraryContextKey(storage, LIBRARY_QUEUE_KEY);
		if (!key) return null;
		const previous = scope?.key === key ? scope : undefined;
		scope = { storage, key, listed: new Set(catalogue.map(({ id }) => id)), saved: previous?.saved ?? null };
		if (live.tracks.length) save(live);
		if (previous || live.tracks.length) return null;
		try {
			const raw = storage.getItem(key);
			if (raw === null) return null;
			const restored = raw.length <= MAX_SAVED_LENGTH ? decode(raw, catalogue) : null;
			if (restored) scope.saved = raw;
			else storage.removeItem(key);
			return restored;
		} catch {
			return null;
		}
	}

	function save(state: QueueState): void {
		if (!scope) return;
		const { storage, key, listed, saved } = scope;
		const raw = encode(state, listed);
		if (raw === saved) return;
		try {
			if (raw.length > MAX_SAVED_LENGTH) storage.removeItem(key);
			else storage.setItem(key, raw);
			scope.saved = raw.length > MAX_SAVED_LENGTH ? null : raw;
		} catch {
			scope.saved = null;
			try { storage.removeItem(key); } catch {}
		}
	}

	function clear(): void {
		scope = undefined;
		clearLibraryQueue(browserStorage('session'));
	}

	return { restore, save, clear };
}
