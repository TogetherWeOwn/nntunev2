import { id as mbid } from '../catalogue/client.js';
import { browserStorage, clearLibraryQueue, libraryContextKey, LIBRARY_QUEUE_KEY, type SnapshotStorage } from '../library/cache.js';
import { MAX_SERIALIZED_CHARS } from './localStateBounds.js';
import { decodeQueue, dedupeTracks, mergeTrackIdentity, serializeQueue, type QueueState, type Track } from './queue.js';

const MAX_SAVED_LENGTH = 524_288;

const isTrack = (value: unknown): value is Track => typeof value === 'object' && value !== null &&
	(['id', 'title', 'artist', 'streamUrl'] as const).every((field) => typeof (value as Partial<Track>)[field] === 'string');

/** A saved song. The hidden check would throw on a damaged recording or artist id, or miss the song, so only real ids are kept. */
function savedTrack(value: unknown): Track[] {
	if (!isTrack(value)) return [];
	const { recordingMbid, artistMbid, artistName, ...track } = value;
	const recording = mbid(recordingMbid), artist = mbid(artistMbid);
	return [{
		...track, streamUrl: '', ...(recording && { recordingMbid: recording }), ...(artist && { artistMbid: artist }),
		...(typeof artistName === 'string' && { artistName })
	}];
}

/** Library rebuilds a song from its id when its row has all the song had. A song it does not list, or lists without the recording or artist, is saved whole. */
function encode(state: QueueState, listed: ReadonlyMap<string, Track>): string | null {
	const order = serializeQueue(state);
	if (order.length > MAX_SERIALIZED_CHARS) return null;
	const whole = dedupeTracks(state.tracks).filter((track) => {
		const row = listed.get(track.id);
		return !row || mergeTrackIdentity(row, track) !== row;
	}).map((track) => ({ ...track, streamUrl: '' }));
	if (!whole.length) return order;
	const raw = JSON.stringify({ ...JSON.parse(order), tracks: whole });
	return raw.length <= MAX_SAVED_LENGTH ? raw : null;
}

function decode(raw: string, catalogue: readonly Track[]): QueueState | null {
	try {
		const { tracks, ...order } = JSON.parse(raw);
		if (!Array.isArray(tracks)) return decodeQueue(raw, catalogue);
		const saved = new Map(tracks.flatMap(savedTrack).map((track) => [track.id, track]));
		const rows = catalogue.map((row) => {
			const track = saved.get(row.id);
			saved.delete(row.id);
			return track ? mergeTrackIdentity(row, track) : row;
		});
		return decodeQueue(JSON.stringify(order), [...rows, ...saved.values()]);
	} catch {
		return null;
	}
}

export function createLibraryQueuePersistence() {
	let scope: { storage: SnapshotStorage; key: string; listed: ReadonlyMap<string, Track>; saved: string | null } | undefined;

	function restore(storage: SnapshotStorage, live: QueueState, catalogue: () => readonly Track[]): QueueState | null {
		const key = libraryContextKey(storage, LIBRARY_QUEUE_KEY);
		if (!key) return null;
		const items = catalogue();
		const previous = scope?.key === key ? scope : undefined;
		scope = { storage, key, listed: new Map(items.map((track) => [track.id, track])), saved: previous?.saved ?? null };
		if (live.tracks.length) save(live);
		if (previous || live.tracks.length) return null;
		try {
			const raw = storage.getItem(key);
			if (raw === null) return null;
			const restored = raw.length <= MAX_SAVED_LENGTH ? decode(raw, items) : null;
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
		if (raw !== null && raw === saved) return;
		try {
			if (raw === null) storage.removeItem(key);
			else storage.setItem(key, raw);
			scope.saved = raw;
		} catch {
			// Keep the last successful snapshot so it can still be restored and this edit can be retried.
		}
	}

	function clear(): void {
		scope = undefined;
		clearLibraryQueue(browserStorage('session'));
	}

	return { restore, save, clear };
}
