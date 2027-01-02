import { writable } from 'svelte/store';
import type { PlayId } from '../catalogue/ids.js';
import { resolveStreamUrl } from '../library/stream-url.js';
import type { SnapshotStorage } from '../library/cache.js';
import { createLibraryQueuePersistence } from './libraryQueuePersistence.js';
import { createQueue, currentTrack, selectTrack, type QueueState, type Track } from './queue.js';
import { createQueueRevision } from './queueRevision.js';

export type LibrarySources = ReadonlyMap<string, ReadonlySet<string>>;
export interface QueuedPlaySource {
	streamUrl: string;
	isCurrent: () => boolean;
}

/** One place in the queue. It keeps its name through every edit, and a song that is taken out and added again gets a new one. */
export type QueueEntry = symbol;

/** Where an edit left the entry that was at a position. Undefined if it took that one out, or if nobody can tell. */
export type MovedTo = (at: number) => number | undefined;

function onlyPlaces<Key>(tracks: readonly Track[], keyOf: (track: Track) => Key): Map<Key, number | undefined> {
	const places = new Map<Key, number | undefined>();
	tracks.forEach((track, at) => places.set(keyOf(track), places.has(keyOf(track)) ? undefined : at));
	return places;
}

/** For an edit that says no more than its result. It can have put one copy of a song past another, so the song alone does not say
 * which entry is which. An entry is followed only where there is no doubt. */
function followSure(before: QueueState, after: QueueState): MovedTo {
	const follow = <Key>(keyOf: (track: Track) => Key) => {
		const from = onlyPlaces(before.tracks, keyOf), to = onlyPlaces(after.tracks, keyOf);
		return (track: Track) => from.get(keyOf(track)) === undefined ? undefined : to.get(keyOf(track));
	};
	const byObject = follow((track) => track), bySong = follow(({ id }) => id);
	const inPlace = before.tracks.every(({ id }, at) => after.tracks[at]?.id === id);
	return (at) => {
		const track = before.tracks[at];
		if (!track) return;
		const known = byObject(track) ?? (inPlace ? at : undefined);
		if (known !== undefined) return known;
		return at === before.currentIndex && currentTrack(after)?.id === track.id ? after.currentIndex : bySong(track);
	};
}

export type QueueCommitKind = 'replace' | 'enrich' | 'move' | 'remove' | 'clear' | 'select' | 'trim';

export function createQueueController(initial: QueueState) {
	let snapshot = initial;
	let librarySources: LibrarySources = new Map();
	let operation = 0;
	let selectionGeneration = 0;
	let alive = true;
	let purging = false;
	const revision = createQueueRevision();
	const store = writable(initial);
	const persistence = createLibraryQueuePersistence();
	let libraryBinding: string | undefined;
	let entries: QueueEntry[] = [];
	let choices = 0;
	nameEntries(initial.tracks);

	function nameEntries(tracks: readonly Track[], moved?: MovedTo): void {
		const names = tracks.map((): QueueEntry => Symbol());
		entries.forEach((entry, at) => {
			const to = moved?.(at);
			if (to !== undefined) names[to] = entry;
		});
		entries = names;
	}

	function isCurrentOperation(receipt: number): boolean {
		return alive && !purging && operation === receipt;
	}

	return {
		get snapshot() { return snapshot; },
		get selectionGeneration() { return selectionGeneration; },
		get purging() { return purging; },
		get revision() { return revision.revision; },
		subscribe: store.subscribe,
		setLibraryBinding(binding: string): boolean {
			const replaced = libraryBinding !== undefined && libraryBinding !== binding;
			libraryBinding = binding;
			return replaced;
		},
		restoreLibraryQueue: (storage: SnapshotStorage, catalogue: () => Track[], live = snapshot) =>
			alive && !purging ? persistence.restore(storage, live, catalogue) : null,
		clearSavedLibraryQueue: persistence.clear,
		begin(next: QueueState, kind: QueueCommitKind, withLibrary = false): number {
			if (!alive || purging) return -1;
			const queueChanged = kind !== 'replace' || next !== snapshot;
			if (!queueChanged && !withLibrary) return operation;
			const receipt = ++operation;
			if (queueChanged && kind !== 'enrich') revision.revoke();
			return receipt;
		},
		prepareLibrary(items: readonly { id: string; streamUrl?: unknown }[]) {
			const sources = new Map<string, Set<string>>();
			for (const item of items) {
				const urls = sources.get(item.id) ?? new Set<string>();
				urls.add(resolveStreamUrl(item));
				sources.set(item.id, urls);
			}
			const kept = snapshot.tracks.flatMap((track, index) => (sources.has(track.id) ? [{ track, index }] : []));
			if (kept.length === snapshot.tracks.length) {
				return { next: snapshot, sources };
			}
			const selected = kept.findIndex(({ index }) => index === snapshot.currentIndex);
			return { next: { tracks: kept.map(({ track }) => track), currentIndex: kept.length ? Math.max(0, selected) : -1 }, sources };
		},
		adoptCatalogueTracks(ids: readonly PlayId[]): void {
			if (!alive || purging) return;
			const added = ids.filter((id) => !librarySources.has(id));
			if (!added.length) return;
			librarySources = new Map([...librarySources, ...added.map((id) => [id, new Set([''])] as const)]);
		},
		hasLibraryTrack(id: PlayId): boolean {
			return alive && librarySources.has(id);
		},
		hasLibrarySource(id: string, streamUrl: string): boolean {
			return alive && librarySources.get(id)?.has(streamUrl) === true;
		},
		sourceForQueuedPlay(id: PlayId, preferred?: string): QueuedPlaySource | null {
			const evidence = librarySources;
			const urls = evidence.get(id);
			if (!alive || !urls) return null;
			const usePreferred = preferred !== undefined && (urls.has(preferred) ||
				(preferred !== '' && snapshot.tracks.some((track) => track.id === id && resolveStreamUrl(track) === preferred)));
			return {
				streamUrl: usePreferred ? preferred : (urls.values().next().value ?? ''),
				isCurrent: () => alive && librarySources === evidence
			};
		},
		/** The entry that `state` has as current, as long as `state` holds the songs that the queue holds now. */
		entry: (state: QueueState = snapshot): QueueEntry | undefined => state.tracks === snapshot.tracks ? entries[state.currentIndex] : undefined,
		/** The queue as it is now with `entry` as current, or undefined once that one was taken out or an edit left it in doubt. */
		withEntry(entry: QueueEntry | undefined): QueueState | undefined {
			const at = entry ? entries.indexOf(entry) : -1;
			return at < 0 ? undefined : selectTrack(snapshot, at);
		},
		/** Counts every time another entry was chosen. An edit that moves or takes out the current one is not a choice. */
		get choices() { return choices; },
		publish(next: QueueState, receipt: number, sources?: LibrarySources, moved?: MovedTo): void {
			if (!isCurrentOperation(receipt)) return;
			if (sources) librarySources = sources;
			if (snapshot === next) return;
			if (currentTrack(snapshot)?.id !== currentTrack(next)?.id) selectionGeneration++;
			const follow = snapshot.tracks === next.tracks ? undefined : moved ?? followSure(snapshot, next);
			const stays = follow ? follow(snapshot.currentIndex) : snapshot.currentIndex;
			if (stays !== undefined && stays !== next.currentIndex) choices++;
			if (follow) nameEntries(next.tracks, follow);
			snapshot = next;
			store.set(next);
			if (isCurrentOperation(receipt)) persistence.save(next);
		},
		purgeAtAuthBoundary(retirePlayer: () => void): void {
			if (!alive || purging) return;
			purging = true;
			libraryBinding = undefined;
			persistence.clear();
			operation += 1;
			revision.revoke();
			librarySources = new Map();
			const previous = snapshot;
			selectionGeneration++;
			choices++;
			if (previous.tracks.length || previous.currentIndex !== -1) snapshot = createQueue([]);
			nameEntries(snapshot.tracks);
			try {
				retirePlayer();
			} finally {
				try {
					if (previous !== snapshot) store.set(snapshot);
				} finally {
					purging = false;
				}
			}
		},
		isCurrentOperation,
		revoke: revision.revoke,
		isCurrent: revision.isCurrent,
		destroy(): void {
			alive = false;
			operation += 1;
			revision.destroy();
		}
	};
}
