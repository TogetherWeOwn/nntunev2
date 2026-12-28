import { browserStorage, clearLibraryQueue, libraryContextKey, LIBRARY_QUEUE_KEY, type SnapshotStorage } from '../library/cache.js';
import { currentTrack, decodeQueue, serializeQueue, type QueueState, type Track } from './queue.js';

const MAX_QUEUE_LENGTH = 65_536;

export function createLibraryQueuePersistence() {
	let scope: { storage: SnapshotStorage; key: string; saved: string | null; listed: Set<string>; currentId?: string } | undefined;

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
		scope = { storage, key, saved: null, listed };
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
				scope.currentId = currentTrack(restored)?.id;
			} else storage.removeItem(key);
			return restored;
		} catch {
			return null;
		}
	}

	function save(state: QueueState): void {
		if (!scope) return;
		const { storage, key, saved, listed, currentId } = scope;
		// Library can restore only what it lists. One other song would make it drop the whole queue.
		const kept = state.tracks.map(({ id }) => listed.has(id));
		const tracks = state.tracks.filter((_, index) => kept[index]);
		const currentIndex = kept[state.currentIndex] ? kept.slice(0, state.currentIndex).filter(Boolean).length
			: tracks.findIndex(({ id }) => id === currentId);
		scope.currentId = tracks[currentIndex]?.id;
		const raw = serializeQueue({ tracks, currentIndex });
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
