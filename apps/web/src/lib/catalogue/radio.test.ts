import { describe, expect, it } from 'vitest';
import type { CatalogueTrack } from './client.js';
import { weave } from './radio.js';

const song = (mbid: string): CatalogueTrack => ({
	mbid, title: mbid, artist: null, artist_mbid: null, release_mbid: null, release: null, year: null, duration_ms: null,
	medium_no: null, track_no: null, art_url: null, available: true
});

describe('weave', () => {
	it('keeps every song once and puts a new suggestion after every third', () => {
		const own = ['a', 'b', 'c', 'd', 'e', 'f', 'g'].map(song);
		const mixed = weave(own, ['a', 'x', 'y'].map(song)).map((s) => s.mbid);
		expect(mixed).toHaveLength(9);
		expect(new Set(mixed).size).toBe(9);
		expect(mixed.filter((mbid) => 'xy'.includes(mbid))).toHaveLength(2);
		expect(['x', 'y'].map((mbid) => mixed.indexOf(mbid) % 4)).toEqual([3, 3]);
	});
});
