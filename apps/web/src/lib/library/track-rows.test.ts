import { describe, expect, it } from 'vitest';
import { arrangeRows, rowsFromLibrary, sortChoices, SORTS, type SortId, type TrackRow } from './track-rows.js';

const row = (id: string, extra: Partial<TrackRow> = {}): TrackRow =>
	({ key: id, id, title: id, artist: null, album: null, artUrl: null, durationMs: null, playable: true, ...extra });

const rows = [
	row('c', { title: 'Cello', artist: 'Zed', album: 'Bow', durationMs: 90_000, addedAt: 10 }),
	row('a', { title: 'alpha', artist: 'Yan', album: 'Aria', durationMs: 300_000, addedAt: 30 }),
	row('b', { title: 'Beta', artist: 'Yan', album: null, durationMs: 120_000, addedAt: 20 })
];

describe('arrangeRows', () => {
	it.each<[SortId, string]>([
		['custom', 'c,a,b'],
		['title', 'a,b,c'],
		['artist', 'a,b,c'],
		['album', 'b,a,c'],
		['added', 'a,b,c'],
		['duration', 'c,b,a']
	])('sorts by %s', (sort, expected) => {
		expect(arrangeRows(rows, { sort, query: '' }).map((r) => r.id).join()).toBe(expected);
	});

	it('has a sort entry for every choice and never reorders the input', () => {
		const before = rows.map((r) => r.id).join();
		for (const id of sortChoices(rows)) arrangeRows(rows, { sort: id, query: '' });
		expect(rows.map((r) => r.id).join()).toBe(before);
		expect(Object.keys(SORTS)).toEqual(sortChoices(rows));
	});

	it('filters title, artist and album case-insensitively, then sorts the matches', () => {
		expect(arrangeRows(rows, { sort: 'title', query: ' YAN ' }).map((r) => r.id)).toEqual(['a', 'b']);
		expect(arrangeRows(rows, { sort: 'custom', query: 'bow' }).map((r) => r.id)).toEqual(['c']);
		expect(arrangeRows(rows, { sort: 'custom', query: 'nothing' })).toEqual([]);
	});
});

describe('sortChoices', () => {
	it('offers Date added only when a row has a date', () => {
		expect(sortChoices([row('x')])).not.toContain('added');
		expect(sortChoices(rows)).toContain('added');
	});
});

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
