import { browserStorage, clearLibraryQueue, libraryContextKey, LIBRARY_QUEUE_KEY, type SnapshotStorage } from '../library/cache.js';
import { createQueue, decodeQueue, followCopies, selectTrack, serializeQueue, type QueueState, type Track } from './queue.js';

const MAX_QUEUE_LENGTH = 65_536;

export function createLibraryQueuePersistence() {
	let scope: { storage: SnapshotStorage; key: string; saved: string | null; listed: Set<string>; kept: QueueState } | undefined;

	/** A queue in `live` replaces the saved one. */
	function restore(storage: SnapshotStorage, live: QueueState, catalogue: () => Track[]): QueueState | null {
		const key = libraryContextKey(storage, LIBRARY_QUEUE_KEY);
		if (!key) return null;
		const items = catalogue();
		const listed = new Set(items.map(({ id }) => id));
		if (scope?.key === key) {
			scope.storage = storage;
			scope.listed = listed;
			return null;
		}
		scope = { storage, key, saved: null, listed, kept: createQueue([]) };
		if (live.tracks.length) {
			save(live);
			return null;
		}
		try {
			const raw = storage.getItem(key);
			if (raw === null) return null;
			const restored = raw.length <= MAX_QUEUE_LENGTH ? decodeQueue(raw, items) : null;
			if (restored) {
				scope.saved = raw;
				scope.kept = restored;
			} else storage.removeItem(key);
			return restored;
		} catch {
			return null;
		}
	}

	function save(state: QueueState): void {
		if (!scope) return;
		const { storage, key, saved, listed } = scope;
		// Library can restore only what it lists. One other song would make it drop the whole queue.
		const keeps = state.tracks.map(({ id }) => listed.has(id));
		const tracks = state.tracks.filter((_, index) => keeps[index]);
		const kept = { tracks, currentIndex: keeps[state.currentIndex] ? keeps.slice(0, state.currentIndex).filter(Boolean).length : -1 };
		const moved = followCopies(scope.kept.tracks, kept.tracks)(scope.kept.currentIndex);
		scope.kept = kept.currentIndex < 0 && moved !== undefined ? selectTrack(kept, moved) : kept;
		const raw = serializeQueue(scope.kept);
		if (raw === saved) return;
		try {
			if (raw.length > MAX_QUEUE_LENGTH) storage.removeItem(key);
			else storage.setItem(key, raw);
			scope.saved = raw.length > MAX_QUEUE_LENGTH ? null : raw;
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
