import { writable } from 'svelte/store';
import type { PlayId } from '../catalogue/ids.js';
import { resolveStreamUrl } from '../library/stream-url.js';
import type { SnapshotStorage } from '../library/cache.js';
import { createLibraryQueuePersistence } from './libraryQueuePersistence.js';
import { createQueue, currentTrack, selectSame, selectTrack, type QueueState, type Track } from './queue.js';
import { createQueueRevision } from './queueRevision.js';

export type LibrarySources = ReadonlyMap<string, ReadonlySet<string>>;
export interface QueuedPlaySource {
	streamUrl: string;
	isCurrent: () => boolean;
}

/** Where an edit left the entry that is current in the queue it is given. Undefined if it took that one out. */
export type FollowEntry = (entry: QueueState) => QueueState | undefined;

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
	/** What each edit did to the entries, by the songs that the queue held before it. */
	const edits = new WeakMap<readonly Track[], FollowEntry>();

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
		restoreLibraryQueue: (storage: SnapshotStorage, catalogue: () => Track[]) =>
			alive && !purging ? persistence.restore(storage, snapshot, catalogue) : null,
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
		/** The queue as it is now, with the entry current that `state` has as current, or undefined once that one is gone. A song can be
		 * in the queue twice, so this follows the entry through the edits since then and never takes another copy for a removed one. */
		sameEntry(state: QueueState): QueueState | undefined {
			let entry: QueueState | undefined = state;
			while (entry && entry.tracks !== snapshot.tracks) {
				const follow = edits.get(entry.tracks);
				entry = follow ? follow(entry) : selectSame(entry, snapshot);
			}
			return entry && selectTrack(snapshot, entry.currentIndex);
		},
		publish(next: QueueState, receipt: number, sources?: LibrarySources, follow: FollowEntry = (entry) => selectSame(entry, next)): void {
			if (!isCurrentOperation(receipt)) return;
			if (sources) librarySources = sources;
			if (snapshot === next) return;
			if (currentTrack(snapshot)?.id !== currentTrack(next)?.id) selectionGeneration++;
			if (snapshot.tracks !== next.tracks) edits.set(snapshot.tracks, follow);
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
			if (previous.tracks.length || previous.currentIndex !== -1) snapshot = createQueue([]);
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
