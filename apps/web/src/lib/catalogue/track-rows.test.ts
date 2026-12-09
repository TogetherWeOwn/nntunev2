import { describe, expect, it } from 'vitest';
import type { CatalogueTrack } from './client.js';
import { albumRows } from './track-rows.js';

const track = (mbid: string, medium_no: number | null, track_no: number | null, other_edition?: true): CatalogueTrack => ({
	mbid, title: mbid, artist: 'A', artist_mbid: null, release_mbid: null, release: 'R', year: null, duration_ms: null,
	medium_no, track_no, art_url: null, available: true, ...(other_edition && { other_edition })
});

describe('albumRows', () => {
	it('headers each disc of a multi-disc album and restarts the numbers on it', () => {
		const rows = albumRows([track('a', 1, 1), track('b', 1, 2), track('c', 2, 1)]);
		expect(rows.map((row) => [row.group, row.number])).toEqual([['Disc 1', 1], ['Disc 1', 2], ['Disc 2', 1]]);
	});

	it('adds no header to a single disc and puts other editions under their own', () => {
		const rows = albumRows([track('a', 1, 1), track('b', null, null, true)]);
		expect(rows.map((row) => [row.group, row.number])).toEqual([[undefined, 1], ['From other editions', undefined]]);
	});
});
