import { describe, expect, it } from 'vitest';
import { savedSongs } from './playlist-rows.js';
import { rowsFromLibrary } from './library-rows.js';

describe('rowsFromLibrary', () => {
	const mbid = '5b11f4ce-a62d-471e-81fc-a69a8278c7da';
	it('saves the recording with its playable copy and never guesses a recording from a private ID', () => {
		const id = '11111111-2222-4333-8444-555555555555';
		const copy = { id, occurrence_key: `private:${id}`, like_target_id: null };
		expect(savedSongs(rowsFromLibrary([{ ...copy, recording_mbids: [mbid] }]))).toEqual([
			{ track_mbid: mbid, track_id: id }
		]);
		const other = '11111111-2222-4333-8444-555555555556';
		expect(savedSongs(rowsFromLibrary([copy, { ...copy, recording_mbids: [] },
			{ ...copy, recording_mbids: [mbid, other] }]))).toEqual([]);
		expect(savedSongs(rowsFromLibrary([{ id: other, recording_mbids: [mbid, other] }]))).toEqual([{ track_mbid: other }]);
	});

	it('saves the selected occurrence of a private recording across discs and editions', () => {
		const id = '11111111-2222-4333-8444-555555555555';
		const copy = { id, recording_mbids: [mbid], like_target_id: null };
		const release = '22222222-2222-4333-8444-555555555555';
		const other = '33333333-2222-4333-8444-555555555555';
		const rows = rowsFromLibrary([
			{ ...copy, occurrence_key: 'a', release_mbid: release, medium_no: 1, track_no: 3 },
			{ ...copy, occurrence_key: 'b', release_mbid: release, medium_no: 2, track_no: 7 },
			{ ...copy, occurrence_key: 'c', release_mbid: other, medium_no: 1, track_no: null },
			{ ...copy, occurrence_key: 'd', release_mbid: null, medium_no: 2, track_no: 7 }
		]);
		const song = { track_mbid: mbid, track_id: id };
		expect(savedSongs([rows[1]])).toEqual([{ ...song, release_mbid: release, place: { medium_no: 2, track_no: 7 } }]);
		expect(savedSongs([rows[2]])).toEqual([{ ...song, release_mbid: other }]);
		expect(savedSongs([rows[3]])).toEqual([song]);
	});

	it('links artist and album only for real MBIDs and keeps the like target', () => {
		const [first, second] = rowsFromLibrary([
			{ id: 't1', title: 'One', artist: 'Ann', artist_mbid: mbid, release: 'Rel', release_mbid: mbid, duration_ms: 1000, like_target_id: 't1', occurrence_key: 'k1' },
			{ id: 't2', artist_mbid: 'nope', like_target_id: null }
		]);
		expect(first).toMatchObject({ key: 'occurrence:k1', artistHref: `/artist/${mbid}`, albumHref: `/album/${mbid}`, likeTargetId: 't1', durationMs: 1000 });
		expect(second).toMatchObject({ title: 't2', artist: null, album: null, playable: true });
		expect(second?.artistHref).toBeUndefined();
		expect(second?.likeTargetId).toBeUndefined();
	});
});
