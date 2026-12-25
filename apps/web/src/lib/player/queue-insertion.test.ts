import { describe, expect, it } from 'vitest';
import {
	createQueue,
	currentTrack,
	insertTracks,
	insertTracksNext,
	naturalEndPolicy,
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

	it('keeps both inserted copies and skips both when the playing copy is a repeat', () => {
		const state = { tracks: [track('current'), ...queued.tracks], currentIndex: 1 };
		const result = insertTracksNext(state, [again, again]);
		expect(ids(result)).toEqual(['current', 'current', 'library', 'library', 'visible']);
		expect(result.currentIndex).toBe(1);
		expect(afterEnd(result, known.recordingMbid)).toEqual(['play', 'visible']);
		expect(afterEnd(result, known.artistMbid)).toEqual(['play', 'visible']);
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

	it.each(['recording', 'artist'])('a press on the playing song identifies its later copies for a hidden %s', (hidden) => {
		const state = queue(['b', 'a', 'b', 'c', 'a', 'a', 'd'], 1);
		const next = insertTracksNext(state, [track('a', { recordingMbid: 'recording', artistMbid: 'artist' })]);
		expect(ids(next)).toEqual(ids(state));
		expect(next.currentIndex).toBe(1);
		expect(currentTrack(next)).toBe(currentTrack(state));
		const result = naturalEndPolicy(selectTrack(next, 3), {
			repeat: 'off', radioActive: false, continueRadio: false, playing: true, validEnd: true, sleepComplete: false,
			skip: (t) => recordingOf(t) === hidden || t.artistMbid === hidden
		});
		expect(currentTrack(result.queue)?.id).toBe('d');
		expect(currentTrack(selectTrack(next, 5))?.id).toBe('a');
	});
});
