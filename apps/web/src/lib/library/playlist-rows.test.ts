import { expect, it } from 'vitest';
import { albumRows, catalogueRow } from '../catalogue/track-rows.js';
import { queuedTrack } from '../catalogue/play.js';
import { rowFromCatalogue } from './library-rows.js';
import { retainedSongs, moved, recordingIds, requestedPlace, savedSongs, trackRow, unavailable } from './playlist-rows.js';

it('moves one entry and leaves the list alone when the move goes nowhere', () => {
	expect(moved(['a', 'b', 'c', 'd'], 0, 2)).toEqual(['b', 'c', 'a', 'd']);
	expect(moved(['a', 'b', 'c', 'd'], 3, 1)).toEqual(['a', 'd', 'b', 'c']);
	expect(moved(['a', 'b'], 0, 5)).toEqual(['a', 'b']);
	expect(moved(['a', 'b'], -1, 0)).toEqual(['a', 'b']);
});

const MBID = 'b1a9c0e9-d55b-4e5c-8b5d-3b6a1f0c2d41';
const LIBRARY_TRACK = '11111111-2222-4333-8444-555555555555';
const release = '22222222-2222-4333-8444-555555555555';
const song = { ...unavailable(MBID), title: 'Song', available: true, track_id: LIBRARY_TRACK };

it('adds the recording MBID, not the player id, from every kind of row and from the queue', () => {
	const rows = [trackRow(song), catalogueRow(song, 0), albumRows([song])[0]!, rowFromCatalogue(MBID, song)];
	for (const row of rows) {
		expect(row.id).toBe(LIBRARY_TRACK);
		expect(recordingIds([row])).toEqual([MBID]);
	}
	expect(recordingIds(rows)).toEqual([MBID]);
	const queued = queuedTrack(song);
	expect(queued.id).toBe(LIBRARY_TRACK);
	expect(recordingIds([queued])).toEqual([MBID]);
});

it('leaves out songs that have no recording MBID', () => {
	expect(recordingIds([{}, { recordingMbid: 'not-an-mbid' }, undefined])).toEqual([]);
});

it('keeps disc two when filing a missing album row and the played copy when filing it from the queue', () => {
	const missing = { ...unavailable(MBID), medium_no: 2, track_no: 1 };
	const row = albumRows([missing], release)[0]!;
	expect(savedSongs([row])).toEqual([{ track_mbid: MBID, release_mbid: release, place: { medium_no: 2, track_no: 1 } }]);
	expect(savedSongs([queuedTrack(song)])).toEqual([{ track_mbid: MBID, track_id: LIBRARY_TRACK }]);
});

const unplaced = { mbid: MBID, release_mbid: release, place: null };
const placed = { ...unplaced, place: { medium_no: 2, track_no: 1 } };

it('does not turn a repeated recording’s display position into a saved selection', () => {
	const display = { ...unavailable(MBID), release_mbid: release, medium_no: 1, track_no: 1 };
	expect(savedSongs([trackRow(display, unplaced)])).toEqual([{ track_mbid: MBID, release_mbid: release }]);
	expect(savedSongs([trackRow(display, { mbid: MBID })])).toEqual([{ track_mbid: MBID }]);
});

it('keeps a playlist selection when the catalogue cannot find the track', () => {
	expect(savedSongs([trackRow(unavailable(MBID), placed)])).toEqual([{ track_mbid: MBID, release_mbid: release, place: placed.place }]);
});

it('keeps the saved place on a Liked Songs row and in bulk even when the song disappears', () => {
	const missing = { ...unavailable(MBID), release_mbid: release, ...placed.place };
	const expected = { track_mbid: MBID, release_mbid: release, place: placed.place };
	for (const track of [missing, unavailable(MBID)]) {
		const row = rowFromCatalogue(MBID, track, placed);
		expect(savedSongs([row])).toEqual([expected]);
		expect(savedSongs([row, trackRow(unavailable(LIBRARY_TRACK))])).toEqual([expected, { track_mbid: LIBRARY_TRACK }]);
	}
});

it('asks for a missing song where its release lists it now, after MusicBrainz renumbered it', () => {
	const listed = { ...unavailable(MBID), release_mbid: release, medium_no: 2, track_no: 9 };
	expect(requestedPlace(placed, listed)).toEqual({ medium_no: 2, track_no: 9 });
	expect(requestedPlace(unplaced, listed)).toBeUndefined();
	expect(requestedPlace({ mbid: MBID }, listed)).toBeUndefined();
});

it('requires a new edition read when a removed recording returns, even at the same index', () => {
	const first = { id: MBID, track_mbid: MBID, release_mbid: release, place: null };
	const other = { ...first, id: LIBRARY_TRACK, track_mbid: LIBRARY_TRACK };
	const initial = { id: 'a', name: 'Mix', description: '', is_public: false, folder_id: null, track_count: 2, cover_url: null, updated_at: 1, track_mbids: [MBID, LIBRARY_TRACK], entries: [first, other] };
	const remaining = retainedSongs(initial, [LIBRARY_TRACK]);
	const readded = retainedSongs(remaining, initial.track_mbids);
	expect(readded.entries).toEqual([other]);
	expect(initial.track_mbids.filter((id) => !readded.track_mbids.includes(id))).toEqual([MBID]);
	expect(retainedSongs(initial, [LIBRARY_TRACK, MBID])).toBe(initial);
});
