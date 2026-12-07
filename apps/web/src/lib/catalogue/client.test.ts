import { describe, expect, it, vi } from 'vitest';
import { artPath, artistImagePath, parseAlbum, parseArtist, parseSearch, readAlbum, searchCatalogue } from './client.js';

const A = '11111111-1111-4111-8111-111111111111';
const B = '22222222-2222-4222-8222-222222222222';
const C = '33333333-3333-4333-8333-333333333333';

describe('catalogue parsing', () => {
	it('keeps valid search rows, lowercases ids and drops malformed ones', () => {
		const results = parseSearch({
			query: 'aurora',
			artists: [{ mbid: A.toUpperCase(), name: 'Aurora', type: 'Group', country: 'NO' }, { mbid: 'nope', name: 'Bad' }, null, { mbid: B, name: ' ' }],
			albums: [{ mbid: B, title: 'Glass', year: 2025, art_url: `/v1/release-groups/${B}/art` }, { mbid: C, title: 'Hostile', art_url: 'https://evil.example/x.jpg' }],
			tracks: [
				{ mbid: C, title: 'Drift', release_mbid: A, duration_ms: 1000, available: true, art_url: `/v1/releases/${A}/art` },
				{ mbid: B, title: 'No flag' },
				{ mbid: A, title: 'Gone', duration_ms: -5, available: false }
			]
		});
		expect(results.artists).toEqual([{ mbid: A, name: 'Aurora', type: 'Group', country: 'NO' }]);
		expect(results.albums.map((row) => [row.mbid, row.art_url])).toEqual([[B, `/v1/release-groups/${B}/art`], [C, null]]);
		expect(results.tracks.map((row) => [row.mbid, row.available, row.art_url, row.duration_ms])).toEqual([
			[C, true, `/v1/releases/${A}/art`, 1000], [A, false, null, null]
		]);
	});

	it('treats a non-object body as empty and requires the artist and album head rows', () => {
		expect(parseSearch('x')).toEqual({ query: '', artists: [], albums: [], tracks: [] });
		expect(() => parseArtist({ artist: { mbid: 'x', name: 'A' } })).toThrow('Invalid artist');
		expect(() => parseAlbum({ tracks: [] })).toThrow('Invalid album');
		const album = parseAlbum({ album: { mbid: A, title: 'T', release_mbid: B }, tracks: [{ mbid: C, title: 'One', medium_no: 1, track_no: 2, available: false }] });
		expect(album.album.release_mbid).toBe(B);
		expect(album.tracks[0]).toMatchObject({ medium_no: 1, track_no: 2, available: false, release: 'T' });
	});

	it('builds art paths on the trusted same-origin routes', () => {
		expect(artPath(`/v1/release-groups/${A}/art`, 250)).toBe(`/v1/release-groups/${A}/art?size=250`);
		expect(artPath(null)).toBeNull();
		expect(artistImagePath(A)).toBe(`/v1/artists/${A}/image?size=500`);
		expect(artistImagePath('bad')).toBeNull();
	});
});

describe('catalogue client', () => {
	it('sends the trimmed query, the type and the abort signal through the ApiClient', async () => {
		const get = vi.fn().mockResolvedValue({ query: 'a b', artists: [], albums: [], tracks: [] });
		const signal = new AbortController().signal;
		await searchCatalogue({ get }, ' a b ', 'album', signal);
		expect(get).toHaveBeenCalledWith('/v1/search?q=a+b&type=album', undefined, signal);
	});

	it('refuses a malformed MBID before any request', async () => {
		const get = vi.fn();
		await expect(readAlbum({ get }, '../x', new AbortController().signal)).rejects.toThrow(TypeError);
		expect(get).not.toHaveBeenCalled();
	});
});
