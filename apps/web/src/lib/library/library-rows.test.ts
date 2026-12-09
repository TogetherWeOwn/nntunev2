import { describe, expect, it } from 'vitest';
import { rowsFromLibrary } from './library-rows.js';

describe('rowsFromLibrary', () => {
	const mbid = '5b11f4ce-a62d-471e-81fc-a69a8278c7da';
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
