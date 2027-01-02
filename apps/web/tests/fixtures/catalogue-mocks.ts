import { fileURLToPath } from 'node:url';
import type { Page } from '@playwright/test';
import { installAccountLibrary } from './account-library-mock.js';

const mbid = (kind: number, n: number) => `${kind}0000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const art = (name: string) => fileURLToPath(new URL(`./approved-design/${name}.webp`, import.meta.url));

const artistRows = [
	['Aurora Signals', 'Group', 'NO', 'north'], ['Paper Satellites', 'Group', 'GB', 'velvet'],
	['Fjord Ensemble', 'Group', 'NO', 'night'], ['Mira Vale', 'Person', 'US', 'fern']
] as const;
export const artists = artistRows.map(([name, type, country, image], n) => ({ mbid: mbid(1, n + 1), name, type, country, image }));

const albumRows = [
	['north', 'Northern Drift', 0, 'Album', 2026], ['glass', 'Glass Harbor', 0, 'EP', 2025], ['velvet', 'Velvet Static', 1, 'Album', 2026],
	['bloom', 'Static Bloom', 1, 'Single', 2024], ['night', 'Night Train to Bergen', 2, 'Album', 2025], ['low', 'Low Tide', 2, 'Album', 2026],
	['fern', 'Fern Hours', 3, 'Album', 2025], ['blue', 'Blue Meridian', 3, 'EP', 2024]
] as const;
export const albums = albumRows.map(([image, title, owner, type, year], n) => ({
	mbid: mbid(2, n + 1), title, type, year, artist_mbid: artists[owner].mbid, artist: artists[owner].name,
	release_mbid: mbid(3, n + 1), art_url: `/v1/release-groups/${mbid(2, n + 1)}/art`, image
}));

/** Every third track is not in the catalogue, so lists show Play and Request side by side. */
export const tracks = albums.flatMap((album, a) => [0, 1].map((slot) => {
	const n = a * 2 + slot;
	return {
		mbid: mbid(4, n + 1), title: ['Northern Drift', 'Glass Harbor', 'Velvet Static', 'Night Train', 'Static Bloom', 'Low Tide', 'Fern Hours', 'Blue Meridian'][a] + (slot ? ' (Reprise)' : ''),
		artist_mbid: album.artist_mbid, artist: album.artist, release_mbid: album.release_mbid, release: album.title, year: album.year,
		duration_ms: (180 + n * 17) * 1000, medium_no: 1, track_no: slot + 1, art_url: `/v1/releases/${album.release_mbid}/art`, available: n % 3 !== 2
	};
}));

/** Counts only some songs carry, as the API leaves a count out below its privacy floor; the first artist also has monthly listeners. */
const plays: Record<string, number> = { [mbid(4, 1)]: 48210, [mbid(4, 2)]: 9876, [mbid(4, 4)]: 1234567 };
const withPlays = <T extends { mbid: string }>(row: T) => (plays[row.mbid] !== undefined ? { ...row, plays: plays[row.mbid] } : row);
export const monthlyListeners = { [artists[0].mbid]: 1284903 } as Record<string, number>;

/** A Daylist for a member with history: every row is playable, with the track id playback opens. */
export const daylist = {
	slot: '2026-12-09-morning', part: 'morning', title: 'Wednesday morning', subtitle: 'Aurora Signals, Paper Satellites and more',
	tracks: tracks.filter((row) => row.available).map(({ medium_no: _m, track_no: _t, ...row }) => ({ ...row, track_id: row.mbid })), reason: null
};
export const emptyDaylist = { slot: '2026-12-09-morning', part: 'morning', title: 'Wednesday morning', subtitle: '', tracks: [], reason: 'no_history' };

/** Public playlists, as /v1/search/playlists lists them: no owner, no folder. */
export const publicPlaylists = [['Late night drive', 12], ['Rainy day drive', 1]].map(([name, track_count], n) => ({
	id: `${'p'.repeat(21)}${n}`, name, description: '', is_public: true, track_count, cover_url: null, updated_at: 1_700_000_000 - n
}));

/** An artist with no image and nothing playable: every track needs a Request. */
export const bareArtist = { mbid: mbid(1, 90), name: 'Quiet Harbor', type: 'Person', country: null };
const bareAlbums = [['Album', 'Slow Water', 2023], ['Single', 'Pier Lights', 2024]].map(([type, title, year], n) => ({
	mbid: mbid(2, 90 + n), title, type, year, art_url: `/v1/release-groups/${mbid(2, 90 + n)}/art`
}));
const bareTracks = ['Slow Water', 'Pier Lights', 'Salt', 'Fog Signal', 'Low Bell', 'Last Ferry', 'Harbor Hum'].map((title, n) => ({
	mbid: mbid(4, 90 + n), title, artist_mbid: bareArtist.mbid, artist: bareArtist.name, release_mbid: null, release: null, year: 2023,
	duration_ms: (150 + n * 11) * 1000, art_url: null, available: false
}));

const strip = <T extends { image?: string }>({ image: _image, ...row }: T) => row;
export const catalogueSessionBinding = `${'a'.repeat(42)}A`;

/** Mocks the catalogue routes, their art and the track-request calls behind the Request button. */
export async function installCatalogueMocks(page: Page): Promise<void> {
	// Signed-in pages read and write the account library; a spec that seeds saved items installs its own over this.
	await installAccountLibrary(page);
	const json = (route: import('@playwright/test').Route, body: unknown, status = 200) => route.fulfill({ status, json: body });
	await page.route((url) => /^\/v1\/(search|art\/|artists\/|release-groups\/|tracks\/|me\/settings|me\/daylist|me\/likes\/session|me\/track-requests|track-requests)/.test(url.pathname), async (route) => {
		const request = route.request();
		const { pathname, searchParams } = new URL(request.url());
		const parts = pathname.split('/');
		if (pathname === '/v1/search/playlists') {
			const words = (searchParams.get('q') ?? '').toLowerCase().split(/\s+/);
			const found = publicPlaylists.filter((row) => words.every((word) => row.name.toLowerCase().includes(word)));
			return json(route, { items: found.slice(0, Number(searchParams.get('limit') ?? 10)) });
		}
		if (pathname === '/v1/search/lyrics') {
			const limit = Number(searchParams.get('limit') ?? 5);
			return json(route, { items: tracks.slice(0, 4).map((row) => ({ ...strip(row), snippet: `${row.title.toLowerCase()} on the quiet water` })).slice(0, limit) });
		}
		if (pathname === '/v1/search') {
			const q = (searchParams.get('q') ?? '').toLowerCase();
			const type = searchParams.get('type');
			const hit = (text: string) => text.toLowerCase().includes(q);
			return json(route, {
				query: searchParams.get('q'),
				artists: type && type !== 'artist' ? [] : artists.filter((row) => hit(row.name)).map(strip),
				albums: type && type !== 'album' ? [] : albums.filter((row) => hit(row.title) || hit(row.artist)).map(strip),
				tracks: type && type !== 'track' ? [] : tracks.filter((row) => hit(row.title) || hit(row.artist)).map(strip)
			});
		}
		if (pathname === '/v1/me/settings') return json(route, { show_unavailable: true });
		if (pathname === '/v1/me/daylist') return json(route, daylist);
		if (parts[2] === 'art') {
			const [kind, id] = [parts[3], parts[4]];
			if (kind === 'artist' && id === bareArtist.mbid) return json(route, { error: 'not found' }, 404);
			const image = kind === 'artist' ? artists.find((row) => row.mbid === id)?.image
				: albums.find((row) => (kind === 'release' ? row.release_mbid : row.mbid) === id)?.image;
			return route.fulfill({ path: art(image ?? 'north'), contentType: 'image/webp' });
		}
		if (parts[2] === 'artists' && ['extras', 'pick', 'sections'].includes(parts[4] ?? '')) {
			const artist = [...artists, bareArtist].find((row) => row.mbid === parts[3]);
			if (!artist) return json(route, { error: 'not found' }, 404);
			const first = artist === artists[0];
			if (parts[4] === 'pick') return json(route, { pick: first ? strip(tracks.find((row) => row.artist_mbid === artist.mbid && row.available) ?? tracks[0]) : null });
			if (parts[4] === 'sections') {
				const items = parts[5] === 'appears-on' ? albums.filter((row) => row.artist_mbid !== artist.mbid).slice(0, 3).map(strip) : artists.slice(1, 4).map(strip);
				return json(route, { artist: strip(artist), section: parts[5], items: first ? items : [] });
			}
			return json(route, { about: { type: artist.type, country: artist.country, links: artist.country ? [{ label: 'Wikidata', url: 'https://www.wikidata.org/wiki/Q1' }] : [] } });
		}
		if (parts[3] === bareArtist.mbid) return json(route, { artist: bareArtist, albums: bareAlbums, top_tracks: bareTracks });
		if (parts[2] === 'artists') {
			const artist = artists.find((row) => row.mbid === parts[3]);
			if (!artist) return json(route, { error: 'not found' }, 404);
			const owned = albums.filter((row) => row.artist_mbid === artist.mbid);
			return json(route, {
				artist: { ...strip(artist), ...(monthlyListeners[artist.mbid] !== undefined && { monthly_listeners: monthlyListeners[artist.mbid] }) },
				albums: owned.map(({ artist: _a, artist_mbid: _m, release_mbid: _r, image: _i, ...row }) => row),
				top_tracks: tracks.filter((row) => row.artist_mbid === artist.mbid).sort((a, b) => Number(b.available) - Number(a.available)).map(({ medium_no: _m, track_no: _t, ...row }) => withPlays(row))
			});
		}
		if (parts[2] === 'release-groups') {
			const album = albums.find((row) => row.mbid === parts[3] || row.release_mbid === parts[3]);
			if (!album) return json(route, { error: 'not found' }, 404);
			return json(route, {
				album: strip(album),
				tracks: tracks.filter((row) => row.release_mbid === album.release_mbid).map(({ art_url: _a, release: _r, year: _y, ...row }) => withPlays(row))
			});
		}
		if (parts[2] === 'tracks') {
			const { available, ...member } = tracks.find((row) => row.mbid === parts[3]) ?? { available: false };
			return available ? json(route, member) : json(route, { error: 'not found' }, 404);
		}
		if (pathname === '/v1/me/likes/session') return json(route, { session_binding: catalogueSessionBinding });
		if (pathname === '/v1/me/track-requests') {
			return json(route, { eligible: true, quota: { limit: 5, used: 1, remaining: 4, resets_at: 1893456000 }, requests: [], session_binding: catalogueSessionBinding });
		}
		const body = request.postDataJSON() as { kind: string; mbid: string; release_mbid?: string; place?: { medium_no: number; track_no: number } };
		return json(route, { id: 'req1', outcome: 'created', kind: body.kind, mbid: body.mbid, release_mbid: body.release_mbid ?? null, place: body.place ?? null, title: 'Requested item', artist_name: null }, 201);
	});
}
