import { id as mbid } from '../catalogue/client.js';
import { browserStorage, clearLibraryQueue, libraryContextKey, LIBRARY_QUEUE_KEY, type SnapshotStorage } from '../library/cache.js';
import { decodeQueue, serializeQueue, withIdentity, type QueueState, type Track } from './queue.js';

const MAX_SAVED_LENGTH = 524_288;

const isTrack = (value: unknown): value is Track => typeof value === 'object' && value !== null &&
	(['id', 'title', 'artist', 'streamUrl'] as const).every((field) => typeof (value as Partial<Track>)[field] === 'string');

/** A saved song. The hidden check would throw on a damaged recording or artist id, or miss the song, so only real ids are kept. */
function savedTrack(value: unknown): Track[] {
	if (!isTrack(value)) return [];
	const { recordingMbid, artistMbid, artistName, ...track } = value;
	const recording = mbid(recordingMbid), artist = mbid(artistMbid);
	return [{
		...track, ...(recording && { recordingMbid: recording }), ...(artist && { artistMbid: artist }),
		...(typeof artistName === 'string' && { artistName })
	}];
}

/** Library rebuilds a song from its id when its row has all the song had. A song it does not list, or lists without the recording or artist, is saved whole. */
function encode(state: QueueState, listed: ReadonlyMap<string, Track>): string {
	const order = serializeQueue(state);
	const whole = new Map(state.tracks.filter((track) => {
		const row = listed.get(track.id);
		return !row || withIdentity(row, track) !== row;
	}).map((track) => [track.id, { ...track, streamUrl: '' }]));
	return whole.size ? JSON.stringify({ ...JSON.parse(order), tracks: [...whole.values()] }) : order;
}

function decode(raw: string, catalogue: readonly Track[]): QueueState | null {
	try {
		const { tracks, ...order } = JSON.parse(raw);
		if (!Array.isArray(tracks)) return decodeQueue(raw, catalogue);
		const saved = new Map(tracks.flatMap(savedTrack).map((track) => [track.id, track]));
		return decodeQueue(JSON.stringify(order), [...saved.values(), ...catalogue.map((row) => withIdentity(row, saved.get(row.id) ?? row))]);
	} catch {
		return null;
	}
}

export function createLibraryQueuePersistence() {
	let scope: { storage: SnapshotStorage; key: string; listed: ReadonlyMap<string, Track>; saved: string | null } | undefined;

	function restore(storage: SnapshotStorage, live: QueueState, catalogue: readonly Track[]): QueueState | null {
		const key = libraryContextKey(storage, LIBRARY_QUEUE_KEY);
		if (!key) return null;
		const previous = scope?.key === key ? scope : undefined;
		scope = { storage, key, listed: new Map(catalogue.map((track) => [track.id, track])), saved: previous?.saved ?? null };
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
