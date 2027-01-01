import { describe, expect, it } from 'vitest';
import { LIBRARY_AUTH_CONTEXT_KEY, LIBRARY_QUEUE_KEY, type SnapshotStorage } from '../library/cache.js';
import { createLibraryQueuePersistence } from './libraryQueuePersistence.js';
import {
	addTrack,
	appendTracks,
	createQueue,
	currentTrack,
	decodeQueue,
	dedupeTracks,
	insertTracks,
	insertTracksNext,
	naturalEndPolicy,
	previousTrack,
	recordingOf,
	restoreQueue,
	selectTrack,
	serializeQueue,
	type QueueState,
	type Track
} from './queue.js';

function track(id: string, extra: Partial<Track> = {}): Track {
	return { id, title: `Title ${id}`, artist: `Artist ${id}`, streamUrl: `/audio/${id}`, ...extra };
}

function queue(ids: string[], current = 0): QueueState {
	return { tracks: ids.map((id) => track(id)), currentIndex: current };
}

const ids = (state: QueueState) => state.tracks.map((t) => t.id);

describe('insertTracks', () => {
	it('does not mutate the state or the incoming array', () => {
		const state = queue(['a', 'b', 'c'], 1);
		const incoming = [track('c'), track('x')];
		const stateSnapshot = structuredClone(state);
		const tracksRef = state.tracks;
		const incomingSnapshot = structuredClone(incoming);
		const result = insertTracks(state, incoming, 'a');
		expect(result).not.toBe(state);
		expect(result.tracks).not.toBe(tracksRef);
		expect(state).toEqual(stateSnapshot);
		expect(state.tracks).toBe(tracksRef);
		expect(incoming).toEqual(incomingSnapshot);
	});

	it('inserts new tracks before the destination and keeps the current identity', () => {
		const state = queue(['a', 'b', 'c'], 1);
		const result = insertTracks(state, [track('x'), track('y')], 'b');
		expect(ids(result)).toEqual(['a', 'x', 'y', 'b', 'c']);
		expect(currentTrack(result)?.id).toBe('b');
		expect(result.currentIndex).toBe(3);
	});

	it('keeps existing slot metadata instead of the incoming copy', () => {
		const state: QueueState = {
			tracks: [track('a'), track('b', { title: 'Original', artworkUrl: '/art/b' }), track('c')],
			currentIndex: 0
		};
		const result = insertTracks(state, [track('b', { title: 'Replaced', artworkUrl: null })], null);
		expect(ids(result)).toEqual(['a', 'c', 'b']);
		expect(result.tracks[2]).toBe(state.tracks[1]);
		expect(result.tracks[2]?.title).toBe('Original');
	});

	it('moves several existing tracks together in input order', () => {
		const state = queue(['a', 'b', 'c', 'd', 'e'], 2);
		const result = insertTracks(state, [track('e'), track('a'), track('d')], 'c');
		expect(ids(result)).toEqual(['b', 'e', 'a', 'd', 'c']);
		expect(currentTrack(result)?.id).toBe('c');
	});

	it('preserves current identity when the current track is among those moved', () => {
		const state = queue(['a', 'b', 'c', 'd'], 1);
		const result = insertTracks(state, [track('b'), track('a')], null);
		expect(ids(result)).toEqual(['c', 'd', 'b', 'a']);
		expect(currentTrack(result)?.id).toBe('b');
		expect(result.currentIndex).toBe(2);
	});

	it('keeps every copy of a song listed twice, and the playing copy', () => {
		const played = insertTracks(createQueue([]), [track('c'), track('n'), track('n'), track('c')], null);
		expect(ids(played)).toEqual(['c', 'n', 'n', 'c']);
		const second = { ...played, currentIndex: 2 };
		const result = insertTracks(second, [track('x')], 'c');
		expect(ids(result)).toEqual(['c', 'n', 'n', 'x', 'c']);
		expect(result.currentIndex).toBe(2);
	});

	it('fills an empty queue and selects the first track', () => {
		const result = insertTracks(createQueue([]), [track('x'), track('y')], null);
		expect(ids(result)).toEqual(['x', 'y']);
		expect(result.currentIndex).toBe(0);
	});

	it('is a no-op (same object) for a stale destination, even with new tracks', () => {
		const state = queue(['a', 'b']);
		expect(insertTracks(state, [track('x')], 'gone')).toBe(state);
		expect(insertTracks(createQueue([]), [track('x')], 'gone')).toEqual(createQueue([]));
	});

	it('is a no-op when the destination is inside the moving set', () => {
		const state = queue(['a', 'b', 'c'], 0);
		expect(insertTracks(state, [track('b'), track('c')], 'c')).toBe(state);
		expect(insertTracks(state, [track('x'), track('b')], 'b')).toBe(state);
	});

	it('returns the identical state when the order would not change', () => {
		const state = queue(['a', 'b', 'c', 'd'], 2);
		expect(insertTracks(state, [track('b'), track('c')], 'd')).toBe(state);
		expect(insertTracks(state, [track('d')], null)).toBe(state);
		expect(insertTracks(state, [track('a')], 'b')).toBe(state);
	});
});

describe('insertTracksNext', () => {

	it('places new and existing tracks right after the current one in input order', () => {
		const state = queue(['a', 'b', 'c', 'd', 'e'], 1);
		const result = insertTracksNext(state, [track('e'), track('x'), track('c')]);
		expect(ids(result)).toEqual(['a', 'b', 'e', 'x', 'c', 'd']);
		expect(currentTrack(result)?.id).toBe('b');
		expect(result.currentIndex).toBe(1);
	});

	it('skips the moving current track', () => {
		const state = queue(['a', 'b', 'c'], 1);
		const result = insertTracksNext(state, [track('b'), track('x')]);
		expect(ids(result)).toEqual(['a', 'b', 'x', 'c']);
		expect(result.currentIndex).toBe(1);
	});

	it('moves a selection from before the current track after it, keeping current identity', () => {
		const state = queue(['a', 'b', 'c', 'd'], 2);
		const result = insertTracksNext(state, [track('a'), track('b')]);
		expect(ids(result)).toEqual(['c', 'a', 'b', 'd']);
		expect(currentTrack(result)?.id).toBe('c');
		expect(result.currentIndex).toBe(0);
	});

	it('appends at the end (null destination) when the current track is last', () => {
		const state = queue(['a', 'b', 'c'], 2);
		const result = insertTracksNext(state, [track('a'), track('x')]);
		expect(ids(result)).toEqual(['b', 'c', 'a', 'x']);
		expect(currentTrack(result)?.id).toBe('c');
		expect(result.currentIndex).toBe(1);
	});

	it('returns the same state for empty input', () => {
		const state = queue(['a', 'b']);
		expect(insertTracksNext(state, [])).toBe(state);
		const empty = createQueue([]);
		expect(insertTracksNext(empty, [])).toBe(empty);
	});

	it('keeps existing metadata for moved rows', () => {
		const state: QueueState = {
			tracks: [track('a'), track('b'), track('c', { title: 'Kept' })],
			currentIndex: 0
		};
		const result = insertTracksNext(state, [track('c', { title: 'Other' })]);
		expect(ids(result)).toEqual(['a', 'c', 'b']);
		expect(result.tracks[1]).toBe(state.tracks[2]);
	});
});

describe('playing next a song already queued without its recording or artist', () => {
	const known = { recordingMbid: 'recording-1', artistMbid: 'artist-1' };
	const older = track('library', { album: 'Kept' });
	const queued: QueueState = { tracks: [track('current'), track('visible'), older], currentIndex: 0 };
	const again = track('library', { ...known, artistName: 'Lead', title: 'Other', album: 'Other' });
	const afterEnd = (state: QueueState, hidden?: string) => {
		const { queue: next, action } = naturalEndPolicy(state, {
			repeat: 'off', radioActive: false, continueRadio: false, playing: true, validEnd: true, sleepComplete: false,
			skip: (t) => hidden !== undefined && (recordingOf(t) === hidden || t.artistMbid === hidden)
		});
		return [action, currentTrack(next)?.id];
	};

	it.each([
		['the recording is hidden', known.recordingMbid, 'visible'],
		['the artist is hidden', known.artistMbid, 'visible'],
		['nothing is hidden', undefined, 'library']
	])('when %s, the next song is the same as without the older entry', (_, hidden, expected) => {
		expect(afterEnd(insertTracksNext(queue(['current', 'visible']), [again]), hidden)).toEqual(['play', expected]);
		expect(afterEnd(insertTracksNext(queued, [again]), hidden)).toEqual(['play', expected]);
	});

	it('moves the older entry with only its missing identity filled in', () => {
		const result = insertTracksNext(queued, [again]);
		expect(ids(result)).toEqual(['current', 'library', 'visible']);
		expect(result.currentIndex).toBe(0);
		expect(result.tracks[1]).toEqual({ ...older, ...known, artistName: 'Lead' });
		expect(queued.tracks[2]).toEqual(track('library', { album: 'Kept' }));
	});

	it('fills the identity of an entry that is already next', () => {
		const next: QueueState = { tracks: [track('current'), older, track('visible')], currentIndex: 0 };
		const result = insertTracksNext(next, [again]);
		expect(ids(result)).toEqual(['current', 'library', 'visible']);
		expect(afterEnd(result, known.recordingMbid)).toEqual(['play', 'visible']);
		expect(insertTracksNext(result, [again])).toBe(result);
	});

	it('replaces a play id that a Library row stored as the recording', () => {
		const state: QueueState = { tracks: [track('current'), track('visible'), track('library', { recordingMbid: 'library' })], currentIndex: 0 };
		expect(afterEnd(insertTracksNext(state, [again]), known.recordingMbid)).toEqual(['play', 'visible']);
	});

	it.each([
		[{ recordingMbid: 'recording-0' }, { recordingMbid: 'recording-0', artistMbid: 'artist-1', artistName: 'Lead' }],
		[{ artistMbid: 'artist-0' }, { recordingMbid: 'recording-1', artistMbid: 'artist-0' }]
	])('never replaces an identity the entry already has: %o', (own, expected) => {
		const state: QueueState = { tracks: [track('current'), track('visible'), track('library', own)], currentIndex: 0 };
		expect(insertTracksNext(state, [again]).tracks[1]).toEqual(track('library', expected));
	});

	describe('that repeats', () => {
		const later = track('last');
		const hiddenIds = [['recording', known.recordingMbid], ['artist', known.artistMbid]] as const;

		it.each(hiddenIds)('skips every copy once its %s is hidden, whichever copy knew it', (_, hidden) => {
			const copies = [[older, again], [again, older], [older, older, again]];
			for (const incoming of copies) {
				for (const start of [queue(['current']), { tracks: [track('current'), older], currentIndex: 0 }, { tracks: [track('current'), older, again], currentIndex: 0 }, { tracks: [track('current'), again, older], currentIndex: 0 }]) {
					const state = insertTracks(insertTracksNext(start, incoming), [later]);
					expect(ids(state)).toEqual(['current', ...incoming.map(({ id }) => id), 'last']);
					expect(afterEnd(state, hidden)).toEqual(['play', 'last']);
					expect(afterEnd(state)).toEqual(['play', 'library']);
				}
			}
		});

		it.each(hiddenIds)('keeps skipping a copy that knew its %s when only the other one is queued again', (_, hidden) => {
			const state: QueueState = { tracks: [track('current'), again, track('visible'), older], currentIndex: 0 };
			const result = insertTracksNext(state, [older]);
			expect(ids(result)).toEqual(['current', 'library', 'visible', 'library']);
			expect(afterEnd(result, hidden)).toEqual(['play', 'visible']);
			expect(afterEnd(selectTrack(result, 2), hidden)).toEqual(['stop', 'visible']);
		});

		it.each(hiddenIds)('plays the copy the listener chooses though its %s is hidden, and then goes on after it', (_, hidden) => {
			const state = insertTracks(insertTracksNext(queue(['current', 'visible']), [older, again]), [older, later, again]);
			for (const index of state.tracks.flatMap(({ id }, at) => id === 'library' ? [at] : [])) {
				const chosen = selectTrack(state, index);
				expect([chosen.currentIndex, currentTrack(chosen)?.id]).toEqual([index, 'library']);
				const rest = ids(state).slice(index + 1).find((id) => id !== 'library');
				expect(afterEnd(chosen, hidden)).toEqual(rest ? ['play', rest] : ['stop', 'library']);
			}
		});
	});

	it('still lets the listener choose the hidden song', () => {
		const result = selectTrack(insertTracksNext(queued, [again]), 1);
		expect(currentTrack(result)?.id).toBe('library');
	});

	it('fills the identity of a stale currently playing entry so repeat wrap and previous skip it', () => {
		const playingStale: QueueState = { tracks: [older, track('visible')], currentIndex: 0 };
		const result = insertTracksNext(playingStale, [again]);
		expect(ids(result)).toEqual(['library', 'visible']);
		expect(result.currentIndex).toBe(0);
		expect(result.tracks[0]).toEqual({ ...older, ...known, artistName: 'Lead' });
		expect(insertTracksNext(result, [again])).toBe(result);

		const atVisible = selectTrack(result, 1);
		const skip = (t: Track) => recordingOf(t) === known.recordingMbid || t.artistMbid === known.artistMbid;
		const wrapped = naturalEndPolicy(atVisible, {
			repeat: 'queue', radioActive: false, continueRadio: false, playing: true, validEnd: true, sleepComplete: false, skip
		});
		expect([wrapped.action, currentTrack(wrapped.queue)?.id]).toEqual(['play', 'visible']);
		expect(currentTrack(previousTrack(atVisible, skip))?.id).toBe('visible');
	});

	it('merges identity across repeated incoming entries for the same track', () => {
		const result = insertTracksNext(queue(['current', 'visible']), [older, again]);
		expect(ids(result)).toEqual(['current', 'library', 'library', 'visible']);
		expect(afterEnd(result, known.recordingMbid)).toEqual(['play', 'visible']);
		expect(afterEnd(result, known.artistMbid)).toEqual(['play', 'visible']);
	});

	it('treats blank recording and artist ids as missing and never overwrites real ids with blanks', () => {
		const blank: QueueState = {
			tracks: [track('current'), track('visible'), track('library', { recordingMbid: '', artistMbid: '   ', artist: '' })],
			currentIndex: 0
		};
		const solo = track('library', { ...known, artist: 'Solo Band' });
		const filled = insertTracksNext(blank, [solo]);
		expect(filled.tracks[1]).toMatchObject({ ...known, artistName: 'Solo Band' });
		expect(afterEnd(filled, known.recordingMbid)).toEqual(['play', 'visible']);
		expect(afterEnd(filled, known.artistMbid)).toEqual(['play', 'visible']);

		const blankIncoming = track('library', { recordingMbid: '', artistMbid: '  ' });
		expect(insertTracksNext(filled, [blankIncoming])).toBe(filled);
	});

	it('enriches a stale duplicate in place through addTrack and appendTracks without moving it', () => {
		const viaAdd = addTrack(queued, again);
		expect(ids(viaAdd)).toEqual(['current', 'visible', 'library']);
		expect(viaAdd.currentIndex).toBe(0);
		expect(viaAdd.tracks[2]).toEqual({ ...older, ...known, artistName: 'Lead' });
		expect(addTrack(viaAdd, again)).toBe(viaAdd);

		const viaAppend = appendTracks(queued, [again, track('added')]);
		expect(ids(viaAppend)).toEqual(['current', 'visible', 'library', 'added']);
		expect(viaAppend.tracks[2]).toEqual({ ...older, ...known, artistName: 'Lead' });
		expect(appendTracks(viaAppend, [again])).toBe(viaAppend);
	});

	it('dedupeTracks preserves identity across rich-then-stale and stale-then-rich duplicates', () => {
		const rich = track('library', { ...known, artistName: 'Lead', album: 'Rich Album', artworkUrl: '/art/rich', durationMs: 210_000 });
		const stale = track('library', { recordingMbid: 'library', album: 'Stale Album' });
		const bare = track('library', { recordingMbid: 'library' });

		const richFirst = dedupeTracks([rich, stale, track('visible')]);
		expect(richFirst.map((t) => t.id)).toEqual(['library', 'visible']);
		expect(richFirst[0]).toEqual(rich);

		const staleFirst = dedupeTracks([stale, rich, track('visible')]);
		expect(staleFirst.map((t) => t.id)).toEqual(['library', 'visible']);
		expect(staleFirst[0]).toEqual({ ...stale, ...known, artistName: 'Lead', artworkUrl: '/art/rich', durationMs: 210_000 });

		const bareFirst = dedupeTracks([bare, rich, track('visible')]);
		expect(bareFirst[0]).toEqual({ ...bare, ...known, artistName: 'Lead', album: 'Rich Album', artworkUrl: '/art/rich', durationMs: 210_000 });
	});
});

describe('queue persistence preserves enriched recording and artist identity', () => {
	const PLAY_ID = '50000000-0000-4000-8000-000000000001';
	const RECORDING = '40000000-0000-4000-8000-000000000001';
	const ARTIST = '10000000-0000-4000-8000-000000000001';
	const OTHER_ARTIST = '10000000-0000-4000-8000-000000000009';

	it('omits identities for ordinary Library rows so long queues stay under the 65,536-char cap', () => {
		const plain = createQueue([track('cur'), track(PLAY_ID, { recordingMbid: PLAY_ID, artistMbid: ARTIST })]);
		expect(JSON.parse(serializeQueue(plain))).toEqual({
			orderIds: ['cur', PLAY_ID],
			currentId: 'cur'
		});

		const libraryTracks = Array.from({ length: 1_500 }, (_, i) => {
			const id = `50000000-0000-4000-8000-${String(i).padStart(12, '0')}`;
			return track(id, { recordingMbid: id, artistMbid: ARTIST });
		});
		const raw = serializeQueue(createQueue(libraryTracks));
		expect(raw.length).toBeLessThanOrEqual(65_536);
		expect(JSON.parse(raw)).not.toHaveProperty('identities');
		expect(decodeQueue(raw, libraryTracks)?.tracks).toHaveLength(1_500);
	});

	it('persists artistMbid-only enrichment when mergeTrackIdentity fills a stale same-id row', () => {
		const stale = track(RECORDING, { recordingMbid: RECORDING });
		const rich = track(RECORDING, { recordingMbid: RECORDING, artistMbid: ARTIST, artistName: 'Lead' });
		const enriched = appendTracks(createQueue([stale]), [rich]);
		const raw = serializeQueue(enriched);
		expect(JSON.parse(raw)).toEqual({
			orderIds: [RECORDING],
			currentId: RECORDING,
			identities: { [RECORDING]: { artistMbid: ARTIST, artistName: 'Lead' } }
		});
		const restored = decodeQueue(raw, [stale]);
		expect(restored?.tracks[0]).toMatchObject({ id: RECORDING, artistMbid: ARTIST, artistName: 'Lead' });
		expect(JSON.parse(serializeQueue(restored!))).toEqual(JSON.parse(raw));
	});

	it('fits realistic enriched Library sizes (50 API page max and 200 snapshot cap) and fails closed on overflow without stripping blocks', () => {
		for (const count of [50, 200]) {
			const enrichedTracks = Array.from({ length: count }, (_, i) => {
				const id = `50000000-0000-4000-8000-${String(i).padStart(12, '0')}`;
				const rec = `40000000-0000-4000-8000-${String(i).padStart(12, '0')}`;
				return track(id, { recordingMbid: rec, artistMbid: ARTIST, artistName: 'Lead Artist Name' });
			});
			const staleCatalogue = enrichedTracks.map((t) => track(t.id, { recordingMbid: t.id as string }));
			const raw = serializeQueue(createQueue(enrichedTracks));
			expect(raw.length).toBeLessThanOrEqual(65_536);
			const restored = decodeQueue(raw, staleCatalogue);
			expect(restored?.tracks).toHaveLength(count);
			expect(restored?.tracks[count - 1]).toMatchObject({
				recordingMbid: enrichedTracks[count - 1]!.recordingMbid,
				artistMbid: ARTIST
			});
		}

		const store = new Map<string, string>([[LIBRARY_AUTH_CONTEXT_KEY, 'ctx-overflow']]);
		const storage: SnapshotStorage = {
			getItem: (key) => store.get(key) ?? null,
			setItem: (key, value) => { store.set(key, value); },
			removeItem: (key) => { store.delete(key); }
		};
		const huge = Array.from({ length: 1_500 }, (_, i) => {
			const id = `50000000-0000-4000-8000-${String(i).padStart(12, '0')}`;
			return i < 50
				? track(id, { recordingMbid: `40000000-0000-4000-8000-${String(i).padStart(12, '0')}`, artistMbid: ARTIST, artistName: 'Lead' })
				: track(id, { recordingMbid: id });
		});
		const staleHuge = huge.map((t) => track(t.id, { recordingMbid: t.id as string }));
		expect(serializeQueue(createQueue(huge)).length).toBeGreaterThan(65_536);
		const persistence = createLibraryQueuePersistence();
		persistence.restore(storage, createQueue(staleHuge), () => staleHuge);
		expect(store.has(`${LIBRARY_QUEUE_KEY}.ctx-overflow`)).toBe(true);
		persistence.save(createQueue(huge));
		expect(store.has(`${LIBRARY_QUEUE_KEY}.ctx-overflow`)).toBe(false);
		expect(createLibraryQueuePersistence().restore(storage, createQueue([]), () => staleHuge)).toBeNull();
	});

	it('saves only the songs Library lists, and the last of them that was selected', () => {
		const store = new Map<string, string>([[LIBRARY_AUTH_CONTEXT_KEY, 'ctx-outside']]), key = `${LIBRARY_QUEUE_KEY}.ctx-outside`;
		const storage: SnapshotStorage = {
			getItem: (key) => store.get(key) ?? null,
			setItem: (key, value) => { store.set(key, value); },
			removeItem: (key) => { store.delete(key); }
		};
		const listed = [track('a'), track('b')], outside = track('outside');
		const persistence = createLibraryQueuePersistence();
		persistence.restore(storage, createQueue([]), () => listed);
		persistence.save({ tracks: [listed[0]!, outside, listed[1]!, listed[0]!], currentIndex: 3 });
		expect(JSON.parse(store.get(key)!)).toEqual({ orderIds: ['a', 'b', 'a'], currentId: 'a', currentIndex: 2 });
		persistence.save({ tracks: [...listed, outside], currentIndex: 1 });
		persistence.save({ tracks: [...listed, outside], currentIndex: 2 });

		const restored = createLibraryQueuePersistence().restore(storage, createQueue([]), () => listed)!;
		expect(restored.tracks.map(({ id }) => id)).toEqual(['a', 'b']);
		expect(currentTrack(restored)?.id).toBe('b');
		expect(JSON.parse(store.get(key)!)).toEqual({ orderIds: ['a', 'b'], currentId: 'b' });

		// While a song outside the list is selected, the same copy of a repeated song stays selected in what is saved.
		persistence.save({ tracks: [listed[0]!, listed[1]!, listed[0]!, outside], currentIndex: 2 });
		persistence.save({ tracks: [listed[0]!, listed[1]!, listed[0]!, outside], currentIndex: 3 });
		expect(JSON.parse(store.get(key)!)).toEqual({ orderIds: ['a', 'b', 'a'], currentId: 'a', currentIndex: 2 });
		persistence.save({ tracks: [listed[1]!, listed[0]!, outside], currentIndex: 2 });
		expect(JSON.parse(store.get(key)!)).toEqual({ orderIds: ['b', 'a'], currentId: 'a' });
	});

	it('round-trips enriched MBIDs over a stale catalogue without overriding fresher catalogue identity', () => {
		const staleCatalogue = [
			track('cur'),
			track(PLAY_ID, { recordingMbid: PLAY_ID, album: 'Kept' }),
			track('vis')
		];
		const enriched: QueueState = {
			tracks: [
				staleCatalogue[0]!,
				{ ...staleCatalogue[1]!, recordingMbid: RECORDING, artistMbid: ARTIST, artistName: 'Lead' },
				staleCatalogue[2]!
			],
			currentIndex: 0
		};

		const raw = serializeQueue(enriched);
		const restored = decodeQueue(raw, staleCatalogue);
		expect(restored).toEqual(enriched);

		const fresherCatalogue = [
			staleCatalogue[0]!,
			track(PLAY_ID, { recordingMbid: PLAY_ID, artistMbid: OTHER_ARTIST, album: 'Kept' }),
			staleCatalogue[2]!
		];
		const merged = decodeQueue(raw, fresherCatalogue);
		expect(merged?.tracks[1]).toMatchObject({
			id: PLAY_ID,
			recordingMbid: RECORDING,
			artistMbid: OTHER_ARTIST
		});
		expect(merged?.tracks[1]?.artistName).toBeUndefined();
	});

	it('folds duplicate catalogue rows during decodeQueue so a trailing stale row does not drop identity', () => {
		const rich = track(PLAY_ID, { recordingMbid: PLAY_ID, artistMbid: ARTIST, album: 'Rich' });
		const stale = track(PLAY_ID, { recordingMbid: PLAY_ID });
		const legacy = JSON.stringify({ orderIds: ['cur', PLAY_ID], currentId: 'cur' });
		const decoded = decodeQueue(legacy, [track('cur'), rich, stale]);
		expect(decoded?.tracks[1]).toEqual(rich);
	});

	it.each([
		['array identities', `{"orderIds":["${PLAY_ID}"],"currentId":"${PLAY_ID}","identities":[]}`],
		['null identities', `{"orderIds":["${PLAY_ID}"],"currentId":"${PLAY_ID}","identities":null}`],
		['unknown track id', `{"orderIds":["${PLAY_ID}"],"currentId":"${PLAY_ID}","identities":{"other":{"artistMbid":"${ARTIST}"}}}`],
		['non-MBID artistMbid', `{"orderIds":["${PLAY_ID}"],"currentId":"${PLAY_ID}","identities":{"${PLAY_ID}":{"artistMbid":"../../evil"}}}`],
		['non-MBID recordingMbid', `{"orderIds":["${PLAY_ID}"],"currentId":"${PLAY_ID}","identities":{"${PLAY_ID}":{"recordingMbid":"not-a-uuid"}}}`],
		['extra property', `{"orderIds":["${PLAY_ID}"],"currentId":"${PLAY_ID}","identities":{"${PLAY_ID}":{"artistMbid":"${ARTIST}","extra":"x"}}}`],
		['artistName without artistMbid', `{"orderIds":["${PLAY_ID}"],"currentId":"${PLAY_ID}","identities":{"${PLAY_ID}":{"artistName":"Lead"}}}`],
		['empty identity object', `{"orderIds":["${PLAY_ID}"],"currentId":"${PLAY_ID}","identities":{"${PLAY_ID}":{}}}`],
		['overlong artistName', `{"orderIds":["${PLAY_ID}"],"currentId":"${PLAY_ID}","identities":{"${PLAY_ID}":{"artistMbid":"${ARTIST}","artistName":"${'a'.repeat(257)}"}}}`],
		['empty queue with non-empty identities', `{"orderIds":[],"currentId":null,"identities":{"${PLAY_ID}":{"artistMbid":"${ARTIST}"}}}`]
	])('rejects hostile saved payload fail-closed (%s)', (_, raw) => {
		const catalogue = [track(PLAY_ID)];
		expect(decodeQueue(raw, catalogue)).toBeNull();
		expect(restoreQueue(raw, catalogue)).toEqual(createQueue(catalogue));
	});

	it('handles __proto__ track ids without prototype pollution', () => {
		const protoTrack = track('__proto__', { recordingMbid: RECORDING, artistMbid: ARTIST, artistName: 'Lead' });
		const raw = serializeQueue(createQueue([protoTrack]));
		const decoded = decodeQueue(raw, [track('__proto__')]);
		expect(decoded?.tracks[0]).toMatchObject({ id: '__proto__', recordingMbid: RECORDING, artistMbid: ARTIST, artistName: 'Lead' });
		expect(Object.getPrototypeOf({})).toBe(Object.prototype);
		expect(({} as Record<string, unknown>)['recordingMbid']).toBeUndefined();
	});
});

describe('Play Next with repeated entries', () => {
	it('moves one occurrence per request and preserves each slot’s metadata', () => {
		const state = queue(['a', 'b', 'c', 'a', 'd', 'a', 'e'], 1);
		state.tracks[0]!.title = 'First';
		state.tracks[3]!.title = 'Second';
		state.tracks[5]!.title = 'Third';
		const result = insertTracksNext(state, [track('a'), track('x'), track('a')]);
		expect(ids(result)).toEqual(['b', 'a', 'x', 'a', 'c', 'd', 'a', 'e']);
		expect(result.currentIndex).toBe(0);
		expect(result.tracks.filter(({ id }) => id === 'a').map(({ title }) => title)).toEqual(['First', 'Second', 'Third']);
	});

	it('keeps a later repeat when the song is already next', () => {
		const state = queue(['a', 'b', 'c', 'b']);
		expect(insertTracksNext(state, [track('b')])).toBe(state);
	});

	it.each(['recording', 'artist'])('a press on the playing song identifies it and its later copies for a hidden %s', (hidden) => {
		const state = queue(['b', 'a', 'b', 'c', 'a', 'a', 'd'], 1);
		const next = insertTracksNext(state, [track('a', { recordingMbid: 'recording', artistMbid: 'artist' })]);
		expect(ids(next)).toEqual(ids(state));
		expect(next.currentIndex).toBe(1);
		expect(currentTrack(next)).toMatchObject({ recordingMbid: 'recording', artistMbid: 'artist' });
		const result = naturalEndPolicy(selectTrack(next, 3), {
			repeat: 'off', radioActive: false, continueRadio: false, playing: true, validEnd: true, sleepComplete: false,
			skip: (t) => recordingOf(t) === hidden || t.artistMbid === hidden
		});
		expect(currentTrack(result.queue)?.id).toBe('d');
		expect(currentTrack(selectTrack(next, 5))?.id).toBe('a');
	});
});
