import { describe, expect, it } from 'vitest';
import {
	addTrack,
	appendTracks,
	createQueue,
	currentTrack,
	insertTracks,
	insertTracksNext,
	naturalEndPolicy,
	previousTrack,
	recordingOf,
	selectTrack,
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
		expect(ids(result)).toEqual(['current', 'library', 'visible']);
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
});
