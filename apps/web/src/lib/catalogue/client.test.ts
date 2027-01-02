import { cardId } from './artist-view.svelte.js';
import { ApiError } from '../api/errors.js';
import { describe, expect, it, vi } from 'vitest';
import { createTestListener } from '../listener/testing.js';
import {
	artistImagePath, lyricsSearchable, parseAlbum, parseAlbumChart, parseArtist, parseArtistAbout, parseArtistExtras, parseArtistPick, parseArtistSection, parseCredits, parseGenreArtists, parseGenres, parseRelated, parseReleaseInfo, parseSearch, parseTrackChart,
	readAlbum, readAlbumChart, readArtist, readArtistAbout, readArtistExtras, readArtistPick, readArtistSection, readGenreArtists, readGenres, readRelatedArtists, readReleaseInfo, readTrack, readTrackChart, readTrackCredits, readTracks, readTrending, searchCatalogue, searchLyrics
} from './client.js';
import { parseNewReleases, readNewReleases } from './new-releases.js';
import { countryName, creditGroups, formatPartialDate, releaseFacts } from './TrackCredits.svelte';
import type { ReleaseInfo, TrackCredits } from './client.js';

const A = '11111111-1111-4111-8111-111111111111';
const B = '22222222-2222-4222-8222-222222222222';
const C = '33333333-3333-4333-8333-333333333333';
const scopeOf = (get: (path: string, query?: Record<string, string | number | undefined>, signal?: AbortSignal) => Promise<unknown>) =>
	createTestListener({ get }).owner;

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

	it('keeps the explicit mark only when it is true', () => {
		const row = (explicit?: unknown) => ({ mbid: A, title: 'T', available: true, ...(explicit !== undefined && { explicit }) });
		expect(parseSearch({ tracks: [row(true), row(false), row(), row('yes')] }).tracks.map((track) => track.explicit)).toEqual([true, undefined, undefined, undefined]);
	});

	it('reads an edition card by its own release and cover, and a plain album row by its group', () => {
		const detail = parseArtist({
			artist: { mbid: A, name: 'Aurora' },
			albums: [
				{ mbid: B, title: 'Glass (Deluxe)', year: 2020, release_mbid: C, art_url: `/v1/releases/${C}/art`, track_count: 16, reissue: true },
				{ mbid: B, title: 'Glass', year: 2019, release_mbid: A, original: true, art_url: `/v1/release-groups/${B}/art` },
				{ mbid: B, title: 'Glass', reissue: 'yes', track_count: -1, art_url: `/v1/release-groups/${B}/art` }
			]
		});
		expect(detail.albums.map((row) => [row.release_mbid, row.art_url, row.track_count, row.reissue, row.original])).toEqual([
			[C, `/v1/art/release/${C}/500`, 16, true, undefined], [A, `/v1/art/release-group/${B}/500`, undefined, undefined, true], [null, `/v1/art/release-group/${B}/500`, undefined, undefined, undefined]
		]);
	});

	it('opens split album cards by release and a lone original by group', () => {
		const artist = { mbid: A, name: 'Aurora' };
		const original = { mbid: B, release_mbid: A, title: 'Glass', original: true };
		const deluxe = { mbid: B, release_mbid: C, title: 'Glass (Deluxe)' };
		const links = (albums: unknown[]) => parseArtist({ artist, albums }).albums.map(cardId);
		expect(links([deluxe, original])).toEqual([C, A]);
		expect(links([original, deluxe])).toEqual([A, C]);
		expect(links([original])).toEqual([B]);
		expect(links([deluxe])).toEqual([C]);
	});

	it('keeps an old playable card that follows many newer ones', () => {
		const newer = Array.from({ length: 1500 }, () => ({ mbid: B, release_mbid: C, title: 'Newer', year: 2020 }));
		const { albums } = parseArtist({ artist: { mbid: A, name: 'Aurora' }, albums: [...newer, { mbid: A, title: 'Demo', year: 1990, original: true }] });
		expect(albums.at(-1)?.title).toBe('Demo');
	});

	it('treats a non-object body as empty and requires the artist and album head rows', () => {
		expect(parseSearch('x')).toEqual({ query: '', artists: [], albums: [], tracks: [] });
		expect(() => parseArtist({ artist: { mbid: 'x', name: 'A' } })).toThrow('Invalid artist');
		expect(() => parseAlbum({ tracks: [] })).toThrow('Invalid album');
		const album = parseAlbum({
			album: { mbid: A, title: 'T', release_mbid: B },
			tracks: [{ mbid: C, title: 'One', medium_no: 1, track_no: 2, available: false, other_version: true }],
			versions: [
				{ release_mbid: C.toUpperCase(), title: 'T (Remaster)', year: 2020, countries: ['JP', 'xx', 3], track_count: 16, playable_count: 0 },
				{ release_mbid: 'nope', title: 'Bad', track_count: 1, playable_count: 0 }
			]
		});
		expect(album.album.release_mbid).toBe(B);
		const shown = parseAlbum({ album: { mbid: A, title: 'T', release_mbid: B, art_url: `/v1/releases/${B}/art` }, tracks: [{ mbid: C, title: 'One', available: true }] });
		expect([shown.album.art_url, shown.tracks[0]?.art_url]).toEqual([`/v1/art/release/${B}/500`, `/v1/art/release/${B}/500`]);
		const cover = (art_url: string, release_mbid?: string) => parseSearch({ albums: [{ mbid: A, title: 'T', art_url, ...(release_mbid && { release_mbid }) }] }).albums[0]?.art_url;
		expect([cover(`/v1/releases/${C}/art`), cover(`/v1/releases/${C.toUpperCase()}/art`, B)]).toEqual([`/v1/art/release/${C}/500`, `/v1/art/release/${C}/500`]);
		expect([cover('/v1/releases/nope/art'), cover(`/v1/releases/${C}/art/x`), cover(`https://evil.example/v1/releases/${C}/art`)]).toEqual([null, null, null]);
		expect(album.tracks[0]).toMatchObject({ medium_no: 1, track_no: 2, available: false, release: 'T', other_version: true });
		expect(album.versions).toEqual([{ release_mbid: C, title: 'T (Remaster)', year: 2020, countries: ['JP'], track_count: 16, playable_count: 0 }]);
	});

	it('keeps play counts and monthly listeners only when the API sent a valid count', () => {
		const detail = parseArtist({
			artist: { mbid: A, name: 'Aurora', monthly_listeners: 1234 },
			top_tracks: [
				{ mbid: B, title: 'Counted', available: true, plays: 12345 },
				{ mbid: C, title: 'Bare', available: true },
				{ mbid: A, title: 'Odd', available: true, plays: '9' }
			]
		});
		expect(detail.artist.monthly_listeners).toBe(1234);
		expect(detail.top_tracks.map((row) => row.plays)).toEqual([12345, undefined, undefined]);
		expect('plays' in detail.top_tracks[1]!).toBe(false);
		expect('monthly_listeners' in parseArtist({ artist: { mbid: A, name: 'Aurora', monthly_listeners: -1 } }).artist).toBe(false);
		expect(parseAlbum({ album: { mbid: A, title: 'T' }, tracks: [{ mbid: B, title: 'One', available: true, plays: 3 }] }).tracks[0]?.plays).toBe(3);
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
		await searchCatalogue(scopeOf(get), ' a b ', 'album', signal);
		expect(get).toHaveBeenCalledWith('/v1/search?q=a+b&type=album', undefined, signal);
	});

	it('asks for playable rows only, and drops any unplayable row the API still sends', async () => {
		const signal = new AbortController().signal;
		const rows = [{ mbid: A, title: 'Here', available: true }, { mbid: B, title: 'Gone', available: false }];
		const get = vi.fn(async (path: string) => path.startsWith('/v1/search') ? { tracks: rows }
			: path.startsWith('/v1/artists') ? { artist: { mbid: A, name: 'A' }, top_tracks: rows }
			: { album: { mbid: A, title: 'T' }, tracks: rows });
		const owner = scopeOf(get);
		expect((await searchCatalogue(owner, 'x', 'track', signal, 25, true)).tracks).toHaveLength(1);
		expect((await readArtist(owner, A, signal, true)).top_tracks).toHaveLength(1);
		expect((await readAlbum(owner, A, signal, true)).tracks).toHaveLength(1);
		expect(get.mock.calls.map(([path]) => path)).toEqual([
			'/v1/search?q=x&type=track&limit=25&playable=1', `/v1/artists/${A}?playable=1`, `/v1/release-groups/${A}?playable=1`
		]);
		expect((await readAlbum(owner, A, signal)).tracks).toHaveLength(2);
		expect(get).toHaveBeenLastCalledWith(`/v1/release-groups/${A}`, undefined, signal);
	});

	it('keeps the opened edition when a playable-only read returns empty alternatives', async () => {
		const group = '44444444-4444-4444-8444-444444444444';
		const edition = (release_mbid: string, playable_count: number) => ({ release_mbid, title: 'T', track_count: 2, playable_count });
		const versions = [edition(A, 1), edition(B, 0), edition(C, 0)];
		const get = vi.fn().mockResolvedValue({ album: { mbid: group, title: 'T', release_mbid: B }, tracks: [], versions });
		const owner = scopeOf(get);
		const signal = new AbortController().signal;
		const hidden = await readAlbum(owner, B, signal, true);
		expect(hidden.versions.map((v) => v.release_mbid)).toEqual([A, B]);
		expect((await readAlbum(owner, B, signal)).versions.map((v) => v.release_mbid)).toEqual([A, B, C]);
		get.mockResolvedValue({ album: { mbid: group, title: 'T', release_mbid: A }, tracks: [], versions: [edition(A, 0), edition(B, 0)] });
		expect((await readAlbum(owner, group, signal, true)).versions.map((v) => v.release_mbid)).toEqual([A]);
	});

	it('opens a groupless release by the same ID and filters unavailable tracks', async () => {
		const signal = new AbortController().signal;
		const get = vi.fn()
			.mockRejectedValueOnce(new ApiError(404, 'not_found', 'not found'))
			.mockResolvedValueOnce({
				release: { mbid: A, title: 'Echoes', artist: 'South', release_type: 'Album', release_group_mbid: null },
				tracks: [{ mbid: B, title: 'Southbound', available: true, track_id: C }, { mbid: C, title: 'Missing', available: false }]
			});
		const detail = await readAlbum(scopeOf(get), A, signal, true);
		expect(get.mock.calls).toEqual([
			[`/v1/release-groups/${A}?playable=1`, undefined, signal],
			[`/v1/releases/${A}`, undefined, signal]
		]);
		expect(detail.album).toMatchObject({ mbid: A, release_mbid: A, title: 'Echoes', artist: 'South', type: 'Album' });
		expect(detail.tracks).toMatchObject([{ mbid: B, title: 'Southbound', release_mbid: A, track_id: C }]);
		expect(detail.versions).toEqual([]);
	});

	it.each([false, true])('reads later tracks in a single release-group response (playable-only: %s)', async (playableOnly) => {
		const signal = new AbortController().signal;
		const tracks = Array.from({ length: 1201 }, (_, index) => ({
			mbid: B, title: `Song ${index + 1}`, track_no: index + 1,
			available: [499, 500, 1200].includes(index)
		}));
		const get = vi.fn().mockResolvedValue({ album: { mbid: A, title: 'Long album' }, tracks });
		const detail = await readAlbum(scopeOf(get), A, signal, playableOnly);
		expect(detail.tracks.filter((track) => track.available).map((track) => track.track_no)).toEqual([500, 501, 1201]);
		expect(detail.tracks).toHaveLength(playableOnly ? 3 : tracks.length);
		expect(get.mock.calls).toEqual([[`/v1/release-groups/${A}${playableOnly ? '?playable=1' : ''}`, undefined, signal]]);
	});

	it('keeps the group lookup error when the service is unavailable', async () => {
		const error = new ApiError(503, 'service_unavailable', 'unavailable');
		const get = vi.fn().mockRejectedValue(error);
		await expect(readAlbum(scopeOf(get), A, new AbortController().signal)).rejects.toBe(error);
		expect(get).toHaveBeenCalledTimes(1);
	});

	it('searches lyrics with the tags left out and keeps only rows that carry a line', async () => {
		const signal = new AbortController().signal;
		const get = vi.fn().mockResolvedValue({ items: [
			{ mbid: A, title: 'Here', available: true, snippet: 'a line' }, { mbid: B, title: 'No line', available: true }, { mbid: C, title: 'Gone', available: false, snippet: 'x' }
		] });
		const rows = await searchLyrics(scopeOf(get), 'artist:"Pink Floyd" genre:rock label:"Harvest" hello is there anybody year:1979 tag:new', signal, 3, true);
		expect(get).toHaveBeenCalledWith('/v1/search/lyrics?q=hello+is+there+anybody&limit=3&playable=1', undefined, signal);
		expect(rows.map((row) => [row.mbid, row.snippet])).toEqual([[A, 'a line']]);
		expect(lyricsSearchable('artist:radiohead creep')).toBe(false);
		expect(lyricsSearchable('Hello, is it  me')).toBe(true);
		expect(lyricsSearchable('foo:bar baz')).toBe(true);
		// A vowel sign is part of its word, and an emoji is no word: the API refuses both of the first two.
		expect(lyricsSearchable('दिल है')).toBe(false);
		expect(lyricsSearchable('love ❤️ you')).toBe(false);
		expect(lyricsSearchable('दिल है हिंदुस्तानी')).toBe(true);
	});

	it('refuses a malformed MBID before any request', async () => {
		const get = vi.fn();
		await expect(readAlbum(scopeOf(get), '../x', new AbortController().signal)).rejects.toThrow(TypeError);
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
		const owner = scopeOf(get);
		expect(await readTrack(owner, A, new AbortController().signal)).toMatchObject({ mbid: A, available: true, track_id: B, art_url: `/v1/art/release/${A}/500` });
		expect(await readTrack(owner, C, new AbortController().signal)).toBeNull();
		expect(await readTrack(owner, 'nope', new AbortController().signal)).toBeNull();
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
		const owner = scopeOf(get);
		const cache = new Map();
		await readTracks(owner, [...ids, ...ids], new AbortController().signal, cache);
		await readTracks(owner, ids, new AbortController().signal, cache);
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
		const owner = scopeOf(get);
		const signal = new AbortController().signal;
		await readNewReleases(owner, {}, signal);
		await readNewReleases(owner, { type: 'ep', artists: [A.toUpperCase(), 'nope', B], cursor: 'c1', limit: 12 }, signal);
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
		const owner = scopeOf(get);
		const signal = new AbortController().signal;
		await readArtistExtras(owner, A, signal);
		await readArtistPick(owner, A, signal);
		const found = await readArtistSection(owner, A, 'appears-on', signal);
		expect(get.mock.calls.map(([path]) => path)).toEqual([`/v1/artists/${A}/extras`, `/v1/artists/${A}/pick`, `/v1/artists/${A}/sections/appears-on`]);
		expect(found.items.map((row) => row.mbid)).toEqual([B]);
		expect(() => parseArtistSection({ artist: { mbid: A, name: 'Aurora' }, section: 'popular', items: [] })).toThrow('Invalid artist section');
		expect(() => parseArtistSection({ section: 'appears-on', items: [] })).toThrow('Invalid artist section');
	});
});

describe('mirror facts', () => {
	const signal = new AbortController().signal;
	it('parses artist facts, keeps date precision and drops non-web links', () => {
		const about = parseArtistAbout({
			artist: { mbid: A.toUpperCase(), name: 'Queen', type: 'Group', country: 'GB' },
			area: { mbid: B, name: 'United Kingdom', iso_3166_1: 'GB' },
			begin_area: { mbid: 'nope', name: 'Bad' },
			life_span: { begin: '1970', end: '1991-11', ended: true },
			aliases: [{ name: 'クイーン', locale: 'ja', primary: false }, { name: ' ' }, { name: 'Queen', locale: null, primary: true }],
			genres: [{ mbid: C, name: 'rock' }, { mbid: 'x', name: 'bad' }],
			links: [{ kind: 'official_site', url: 'https://example.com/a' }, { kind: 'official_site', url: 'javascript:alert(1)' }, { kind: 'official_site', url: 'not a url' }]
		});
		expect(about.artist.mbid).toBe(A);
		expect(about.area).toEqual({ mbid: B, name: 'United Kingdom', iso_3166_1: 'GB' });
		expect(about.begin_area).toBeNull();
		expect(about.life_span).toEqual({ begin: '1970', end: '1991-11', ended: true });
		expect(about.aliases.map((row) => [row.name, row.locale, row.primary])).toEqual([['クイーン', 'ja', false], ['Queen', null, true]]);
		expect(about.genres).toEqual([{ mbid: C, name: 'rock' }]);
		expect(about.links).toEqual([{ kind: 'official_site', url: 'https://example.com/a' }]);
		expect(parseArtistAbout({ artist: { mbid: A, name: 'Empty' } })).toMatchObject({ area: null, aliases: [], links: [], life_span: { begin: null, end: null, ended: false } });
		expect(() => parseArtistAbout({})).toThrow('Invalid artist');
	});

	it('parses related artists, genres and genre pages and rejects unknown reasons', () => {
		const artist = { mbid: B, name: 'Smile' };
		expect(parseRelated({ items: [{ artist, reason: 'shares_member' }, { artist, reason: 'fan' }, { reason: 'member' }] }).map((row) => row.reason)).toEqual(['shares_member']);
		expect(parseRelated(null)).toEqual([]);
		expect(parseGenres({ items: [{ mbid: A, name: 'rock', artist_count: 3 }, { mbid: B, name: 'jazz' }] })).toEqual([{ mbid: A, name: 'rock', artist_count: 3 }]);
		const many = Array.from({ length: 2300 }, (_, n) => ({ mbid: A, name: `g${n}`, artist_count: 1 }));
		expect(parseGenres({ items: many })).toHaveLength(2300);
		expect(parseGenreArtists({ genre: { mbid: A, name: 'rock' }, items: [artist], next_cursor: 'abc' })).toMatchObject({ next_cursor: 'abc', items: [{ name: 'Smile' }] });
		expect(parseGenreArtists({ genre: { mbid: A, name: 'rock' }, items: [], next_cursor: null }).next_cursor).toBeNull();
		expect(() => parseGenreArtists({ items: [] })).toThrow('Invalid genre');
	});

	it('parses release facts and track credits', () => {
		const info = parseReleaseInfo({
			release_group: { mbid: A, primary_type: 'Album', secondary_types: ['Live', 7, ''], first_release_date: '1973-03', first_release_sort: '1973-03-01' },
			release: { mbid: B, date: 'soon', country: 'XW', labels: [{ mbid: C, name: 'EMI', catalogue_number: null }, { name: 'no id' }] },
			genres: [{ mbid: C, name: 'rock' }]
		});
		expect(info.release_group).toEqual({ mbid: A, primary_type: 'Album', secondary_types: ['Live'], first_release_date: '1973-03', first_release_sort: '1973-03-01' });
		expect(info.release).toEqual({ mbid: B, date: null, country: 'XW', labels: [{ mbid: C, name: 'EMI', catalogue_number: null }] });
		expect(parseReleaseInfo({ release_group: { mbid: A }, release: null }).release).toBeNull();
		expect(() => parseReleaseInfo({})).toThrow('Invalid release group');
		const credits = parseCredits({
			recording_mbid: A,
			roles: [{ role: 'producer', people: [{ artist: { mbid: B, name: 'RTB' }, detail: null }, { artist: { name: 'bad' } }] }, { role: 'mix', people: [] }],
			works: [{ mbid: C, name: 'Song', type: 'Song', writers: [{ role: 'composer', artist: { mbid: B, name: 'RTB' } }, { role: 'x' }] }]
		});
		expect(credits.roles).toEqual([{ role: 'producer', people: [{ artist: { mbid: B, name: 'RTB' }, detail: null }] }]);
		expect(credits.works).toEqual([{ mbid: C, name: 'Song', type: 'Song', writers: [{ role: 'composer', artist: { mbid: B, name: 'RTB' } }] }]);
		expect(() => parseCredits({})).toThrow('Invalid credits');
	});

	it('asks for the right paths and treats a 404 as nothing to show', async () => {
		const get = vi.fn().mockResolvedValue({ items: [], genre: { mbid: A, name: 'rock' } });
		const owner = scopeOf(get);
		await readRelatedArtists(owner, A.toUpperCase(), signal, 5);
		await readGenres(owner, signal);
		await readGenreArtists(owner, B, signal, { limit: 60, cursor: 'a-b_c' });
		await readGenreArtists(owner, B, signal);
		expect(get.mock.calls.map(([path]) => path)).toEqual([
			`/v1/artists/${A}/related?limit=5`, '/v1/genres', `/v1/genres/${B}/artists?limit=60&cursor=a-b_c`, `/v1/genres/${B}/artists`
		]);
		const missing = scopeOf(vi.fn().mockRejectedValue(new ApiError(404, 'not_found', 'x', null, false)));
		expect(await readArtistAbout(missing, A, signal)).toBeNull();
		expect(await readReleaseInfo(missing, A, signal)).toBeNull();
		expect(await readTrackCredits(missing, A, signal)).toBeNull();
		expect(await readRelatedArtists(missing, A, signal)).toBeNull();
		const down = scopeOf(vi.fn().mockRejectedValue(new ApiError(503, 'service_unavailable', 'x', null, true)));
		await expect(readArtistAbout(down, A, signal)).rejects.toBeInstanceOf(ApiError);
		await expect(readTrackCredits(owner, '../x', signal)).rejects.toThrow(TypeError);
		await expect(readArtistAbout(owner, 'nope', signal)).rejects.toThrow(TypeError);
	});
});

describe('charts', () => {
	const song = (mbid: string, available = true) => ({ mbid, title: `Song ${mbid[0]}`, release_mbid: A, available });

	it('orders rows by rank and drops unplayable, unranked and malformed ones', () => {
		const chart = parseTrackChart({
			period: 'week', generated_at: 1,
			items: [
				{ rank: 2, plays: 7, track: song(B) },
				{ rank: 1, plays: 9, track: song(C) },
				{ rank: 3, plays: 5, track: song(A, false) },
				{ rank: 0, plays: 5, track: song(A) },
				{ rank: 4, plays: -1, track: song(A) },
				{ rank: 5, plays: 5, track: { title: 'No id', available: true } }
			]
		});
		expect(chart.map((row) => [row.rank, row.plays, row.track.mbid])).toEqual([[1, 9, C], [2, 7, B]]);
	});

	it('treats a missing or empty body as an empty chart and caps it at 50 rows', () => {
		expect(parseTrackChart(null)).toEqual([]);
		expect(parseAlbumChart({ period: 'day', items: [] })).toEqual([]);
		const items = Array.from({ length: 60 }, (_, index) => ({ rank: index + 1, plays: 3, album: { mbid: A, title: 'Glass' } }));
		expect(parseAlbumChart({ items })).toHaveLength(50);
	});

	it('reads each chart from its own path', async () => {
		const get = vi.fn().mockResolvedValue({ items: [] });
		const owner = scopeOf(get);
		const signal = new AbortController().signal;
		await readTrackChart(owner, 'day', signal);
		await readAlbumChart(owner, 'week', signal);
		await readTrending(owner, signal);
		expect(get.mock.calls.map(([path]) => path)).toEqual(['/v1/charts/tracks/day', '/v1/charts/albums/week', '/v1/charts/trending']);
		expect(get).toHaveBeenCalledWith('/v1/charts/trending', undefined, signal);
	});
});

const creditMbid = (n: number) => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;

describe('formatPartialDate', () => {
	it('keeps the precision MusicBrainz has', () => {
		expect(formatPartialDate('1997')).toBe('1997');
		expect(formatPartialDate('1973-03')).toBe('March 1973');
		expect(formatPartialDate('1973-03-01')).toBe('March 1, 1973');
		expect(formatPartialDate(null)).toBeNull();
	});
});

describe('countryName', () => {
	it('names MusicBrainz special areas and ISO codes', () => {
		expect(countryName('XW')).toBe('Worldwide');
		expect(countryName('XE')).toBe('Europe');
		expect(countryName('GB')).toBe('United Kingdom');
		expect(countryName(null)).toBeNull();
	});
});

describe('creditGroups', () => {
	const credits: TrackCredits = {
		recording_mbid: creditMbid(1),
		roles: [
			{ role: 'producer', people: [{ artist: { mbid: creditMbid(2), name: 'Nigel' }, detail: null }] },
			{ role: 'instrument', people: [{ artist: { mbid: creditMbid(3), name: 'Jonny' }, detail: 'guitar' }] },
			{ role: 'mix', people: [{ artist: { mbid: creditMbid(2), name: 'Nigel' }, detail: null }] }
		],
		works: [{ mbid: creditMbid(9), name: 'Song', type: 'Song', writers: [
			{ role: 'composer', artist: { mbid: creditMbid(4), name: 'Thom' } }, { role: 'lyricist', artist: { mbid: creditMbid(4), name: 'Thom' } }
		] }]
	};

	it('groups people once with their roles, in reading order', () => {
		expect(creditGroups(credits)).toEqual([
			{ title: 'Performers', people: [{ mbid: creditMbid(3), name: 'Jonny', note: 'Guitar' }] },
			{ title: 'Written by', people: [{ mbid: creditMbid(4), name: 'Thom', note: 'Composer, Lyricist' }] },
			{ title: 'Produced by', people: [{ mbid: creditMbid(2), name: 'Nigel', note: null }] },
			{ title: 'Engineering', people: [{ mbid: creditMbid(2), name: 'Nigel', note: 'Mixing' }] }
		]);
	});

	it('is empty when nothing is credited', () => {
		expect(creditGroups(null)).toEqual([]);
	});
});

describe('releaseFacts', () => {
	const info: ReleaseInfo = {
		release_group: { mbid: creditMbid(1), primary_type: 'Album', secondary_types: [], first_release_date: '1997', first_release_sort: '1997-01-01' },
		release: { mbid: creditMbid(2), date: '1997-05-21', country: 'GB', labels: [{ mbid: creditMbid(3), name: 'Parlophone', catalogue_number: 'PRL2-552294' }] },
		genres: []
	};

	it('shows date, country, label with its catalogue number, and a phonographic line', () => {
		expect(releaseFacts(info)).toEqual({
			date: 'May 21, 1997', country: 'United Kingdom',
			labels: [{ name: 'Parlophone', catalogueNumber: 'PRL2-552294' }], phonographic: '℗ 1997 Parlophone'
		});
	});

	it('has no footer when the mirror knows nothing', () => {
		expect(releaseFacts(null)).toBeNull();
		expect(releaseFacts({ ...info, release: null, release_group: { ...info.release_group, first_release_date: null } })).toBeNull();
	});
});
