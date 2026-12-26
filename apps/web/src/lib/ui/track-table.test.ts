import { describe, expect, it } from 'vitest';
import { arrangeRows, rowsSummary, songCount, sortChoices, SORTS, type SortId, type TrackRow } from './track-table.js';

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
		const undated = row('x');
		const withDate: SortId[] = ['custom', 'title', 'artist', 'album', 'added', 'duration'];
		expect(sortChoices([undated])).toEqual(['custom', 'title', 'artist', 'album', 'duration']);
		expect(sortChoices([undated, row('y', { addedAt: 10 })])).toEqual(withDate);
		expect(sortChoices(rows)).toEqual(withDate);
	});
});


describe('rowsSummary', () => {
	it('names the count and the total play time', () => {
		expect(rowsSummary(rows)).toBe('3 songs, 9 min');
		expect(rowsSummary([row('x', { durationMs: 3_900_000 })])).toBe('1 song, 1 hr 5 min');
		expect(rowsSummary([row('x')])).toBe('1 song');
		expect(songCount(0)).toBe('0 songs');
	});
});
