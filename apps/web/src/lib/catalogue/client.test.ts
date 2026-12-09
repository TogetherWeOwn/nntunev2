import { ApiError } from '../api/errors.js';
import { describe, expect, it, vi } from 'vitest';
import { artistImagePath, parseAlbum, parseArtist, parseArtistExtras, parseArtistPick, parseArtistSection, parseSearch, readAlbum, readArtist, readArtistExtras, readArtistPick, readArtistSection, lyricsSearchable, readTrack, readTracks, searchCatalogue, searchLyrics } from './client.js';
import { parseNewReleases, readNewReleases } from './new-releases.js';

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
				{ mbid: C, title: 'Drift', release_mbid: A, duration_ms: 1000, available: true, track_id: B.toUpperCase(), art_url: `/v1/releases/${A}/art`,
					artists: [{ mbid: A.toUpperCase(), name: 'Aurora', join_phrase: ' & ' }, { mbid: 'nope', name: 'Bad' }, { mbid: B, name: 'Glass', join_phrase: '' }], artist_credit: 'Aurora & Glass' },
				{ mbid: B, title: 'No flag' },
				{ mbid: A, title: 'Gone', duration_ms: -5, available: false }
			]
		});
		expect(results.artists).toEqual([{ mbid: A, name: 'Aurora', type: 'Group', country: 'NO' }]);
		expect(results.albums.map((row) => [row.mbid, row.art_url])).toEqual([[B, `/v1/art/release-group/${B}/500`], [C, null]]);
		expect(results.tracks.map((row) => row.track_id)).toEqual([B, undefined]);
		expect(results.tracks.map((row) => [row.artists, row.artist_credit])).toEqual([
			[[{ mbid: A, name: 'Aurora', join_phrase: ' & ' }, { mbid: B, name: 'Glass', join_phrase: '' }], 'Aurora & Glass'], [undefined, undefined]
		]);
		expect(results.tracks.map((row) => [row.mbid, row.available, row.art_url, row.duration_ms])).toEqual([
			[C, true, `/v1/art/release/${A}/500`, 1000], [A, false, null, null]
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

	it('builds art paths on the public same-origin route', () => {
		expect(artistImagePath(A.toUpperCase(), 250)).toBe(`/v1/art/artist/${A}/250`);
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

	it('asks for playable rows only, and drops any unplayable row the API still sends', async () => {
		const signal = new AbortController().signal;
		const rows = [{ mbid: A, title: 'Here', available: true }, { mbid: B, title: 'Gone', available: false }];
		const get = vi.fn(async (path: string) => path.startsWith('/v1/search') ? { tracks: rows }
			: path.startsWith('/v1/artists') ? { artist: { mbid: A, name: 'A' }, top_tracks: rows }
			: { album: { mbid: A, title: 'T' }, tracks: rows });
		expect((await searchCatalogue({ get } as never, 'x', 'track', signal, 25, true)).tracks).toHaveLength(1);
		expect((await readArtist({ get } as never, A, signal, true)).top_tracks).toHaveLength(1);
		expect((await readAlbum({ get } as never, A, signal, true)).tracks).toHaveLength(1);
		expect(get.mock.calls.map(([path]) => path)).toEqual([
			'/v1/search?q=x&type=track&limit=25&playable=1', `/v1/artists/${A}?playable=1`, `/v1/release-groups/${A}?playable=1`
		]);
		expect((await readAlbum({ get } as never, A, signal)).tracks).toHaveLength(2);
		expect(get).toHaveBeenLastCalledWith(`/v1/release-groups/${A}`, undefined, signal);
	});

	it('searches lyrics with the tags left out and keeps only rows that carry a line', async () => {
		const signal = new AbortController().signal;
		const get = vi.fn().mockResolvedValue({ items: [
			{ mbid: A, title: 'Here', available: true, snippet: 'a line' }, { mbid: B, title: 'No line', available: true }, { mbid: C, title: 'Gone', available: false, snippet: 'x' }
		] });
		const rows = await searchLyrics({ get }, 'artist:"Pink Floyd" hello is there anybody year:1979 tag:new', signal, 3, true);
		expect(get).toHaveBeenCalledWith('/v1/search/lyrics?q=hello+is+there+anybody&limit=3&playable=1', undefined, signal);
		expect(rows.map((row) => [row.mbid, row.snippet])).toEqual([[A, 'a line']]);
		expect(lyricsSearchable('artist:radiohead creep')).toBe(false);
		expect(lyricsSearchable('Hello, is it  me')).toBe(true);
		expect(lyricsSearchable('foo:bar baz')).toBe(true);
	});

	it('refuses a malformed MBID before any request', async () => {
		const get = vi.fn();
		await expect(readAlbum({ get }, '../x', new AbortController().signal)).rejects.toThrow(TypeError);
		expect(get).not.toHaveBeenCalled();
	});
});

describe('reading tracks by id', () => {
	const found = (mbid: string) => ({ mbid, title: `T ${mbid[0]}`, release_mbid: A, release: 'R', track_id: B, art_url: `/v1/releases/${A}/art` });
	it('reads a member row as available and treats a 404 or a bad id as unresolved', async () => {
		const get = vi.fn(async (path: string) => {
			if (path.endsWith(C)) throw new ApiError(404, 'not_found', 'x', null, false);
			return found(path.slice(-36));
		});
		expect(await readTrack({ get } as never, A, new AbortController().signal)).toMatchObject({ mbid: A, available: true, track_id: B, art_url: `/v1/art/release/${A}/500` });
		expect(await readTrack({ get } as never, C, new AbortController().signal)).toBeNull();
		expect(await readTrack({ get } as never, 'nope', new AbortController().signal)).toBeNull();
		expect(get).toHaveBeenCalledTimes(2);
	});

	it('caps concurrency, skips cached ids and fetches each id once', async () => {
		const ids = Array.from({ length: 9 }, (_, n) => `${n}0000000-0000-4000-8000-000000000000`);
		let live = 0, peak = 0;
		const get = vi.fn(async (path: string) => {
			peak = Math.max(peak, ++live);
			await new Promise((resolve) => setTimeout(resolve));
			live--;
			return found(path.slice(-36));
		});
		const cache = new Map();
		await readTracks({ get } as never, [...ids, ...ids], new AbortController().signal, cache);
		await readTracks({ get } as never, ids, new AbortController().signal, cache);
		expect(get).toHaveBeenCalledTimes(9);
		expect(peak).toBe(4);
		expect(cache.size).toBe(9);
	});
});

describe('new releases', () => {
	it('keeps rows with a boolean availability, validates the date and carries the cursor', () => {
		const page = parseNewReleases({
			items: [
				{ mbid: A, title: 'Glass', type: 'Album', year: 2026, release_date: '2026-12-05', artist: 'Aurora', artist_mbid: B, release_mbid: C, art_url: null, available: true },
				{ mbid: B, title: 'Soon', release_date: 'December', available: false },
				{ mbid: C, title: 'No flag' }
			],
			next_cursor: 'abc'
		});
		expect(page.items.map((row) => [row.mbid, row.release_date, row.available])).toEqual([[A, '2026-12-05', true], [B, null, false]]);
		expect(page.next_cursor).toBe('abc');
		expect(parseNewReleases(null)).toEqual({ items: [], next_cursor: null });
	});

	it('asks for a type, followed artists and a cursor, and drops bad ids', async () => {
		const get = vi.fn().mockResolvedValue({ items: [], next_cursor: null });
		const signal = new AbortController().signal;
		await readNewReleases({ get }, {}, signal);
		await readNewReleases({ get }, { type: 'ep', artists: [A.toUpperCase(), 'nope', B], cursor: 'c1', limit: 12 }, signal);
		expect(get.mock.calls[0]![0]).toBe('/v1/new-releases');
		expect(get.mock.calls[1]![0]).toBe(`/v1/new-releases?type=ep&artists=${A}%2C${B}&cursor=c1&limit=12`);
	});
});

describe('artist extras', () => {
	it('keeps only web links and the About fields it is sent, and tolerates a missing part', () => {
		const about = parseArtistExtras({
			about: {
				type: 'Group', country: 'NO', area: ' ', life_span: { begin: '1998', ended: false }, aliases: ['Alias', 3, ''],
				links: [{ label: 'Wikipedia', url: 'https://en.wikipedia.org/wiki/A' }, { label: 'Bad', url: 'javascript:alert(1)' }, { label: 'Odd', url: 'ftp://a.example/' }, { url: 'https://nolabel.example/' }]
			}
		});
		expect(about).toEqual({
			type: 'Group', country: 'NO', area: null, life_span: { begin: '1998', end: null, ended: false }, aliases: ['Alias'],
			links: [{ label: 'Wikipedia', url: 'https://en.wikipedia.org/wiki/A' }]
		});
		expect(parseArtistExtras(null)).toEqual({ type: null, country: null, links: [], life_span: null, area: null, aliases: [] });
	});

	it('reads the pick as a track or null', () => {
		const pick = parseArtistPick({ pick: { mbid: A, title: 'Drift', release_mbid: B, release: 'Glass', available: true, track_id: C, art_url: `/v1/releases/${B}/art` } });
		expect(pick).toMatchObject({ mbid: A, track_id: C, available: true, art_url: `/v1/art/release/${B}/500` });
		for (const body of [{ pick: null }, { pick: { title: 'No id' } }, null]) expect(parseArtistPick(body)).toBeNull();
	});

	it('reads each route by path segment and requires a known section with its artist', async () => {
		const get = vi.fn().mockResolvedValueOnce({}).mockResolvedValueOnce({}).mockResolvedValueOnce({ artist: { mbid: A, name: 'Aurora' }, section: 'appears-on', items: [{ mbid: B, title: 'Glass' }] });
		const signal = new AbortController().signal;
		await readArtistExtras({ get }, A, signal);
		await readArtistPick({ get }, A, signal);
		const found = await readArtistSection({ get }, A, 'appears-on', signal);
		expect(get.mock.calls.map(([path]) => path)).toEqual([`/v1/artists/${A}/extras`, `/v1/artists/${A}/pick`, `/v1/artists/${A}/sections/appears-on`]);
		expect(found.items.map((row) => row.mbid)).toEqual([B]);
		expect(() => parseArtistSection({ artist: { mbid: A, name: 'Aurora' }, section: 'popular', items: [] })).toThrow('Invalid artist section');
		expect(() => parseArtistSection({ section: 'appears-on', items: [] })).toThrow('Invalid artist section');
	});
});
