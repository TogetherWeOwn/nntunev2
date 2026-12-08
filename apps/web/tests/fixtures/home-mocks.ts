import type { Page } from '@playwright/test';
import { LIBRARY_AUTH_CONTEXT_KEY, LIBRARY_SAVED_KEY } from '../../src/lib/library/cache.js';
import { albums, artists, installCatalogueMocks, tracks } from './catalogue-mocks.js';

const owned = tracks.filter((track) => track.available);
const library = owned.map((track) => ({
	id: track.mbid, title: track.title, artist: track.artist, release: track.release, release_mbid: track.release_mbid, year: track.year,
	duration_ms: track.duration_ms, art_url: `https://art.nntune.com/v1/art/release/${track.release_mbid}/500`
}));
const saved = [
	{ kind: 'album', id: albums[2]!.mbid, title: albums[2]!.title, subtitle: albums[2]!.artist, artPath: `/v1/release-groups/${albums[2]!.mbid}/art?size=250`, savedAt: 3 },
	{ kind: 'artist', id: artists[1]!.mbid, title: artists[1]!.name, subtitle: 'Artist', artPath: `/v1/artists/${artists[1]!.mbid}/image?size=250`, savedAt: 2 },
	{ kind: 'playlist', id: 'late', title: 'Late night drive', subtitle: 'Playlist', artPath: null, savedAt: 1, trackIds: [] }
];

/** A member with a library, some listening, saved items and the optional release_group_mbid on all but the last album. */
export async function installHomeMocks(page: Page, options: { saved?: boolean; plays?: boolean } = {}): Promise<void> {
	await installCatalogueMocks(page);
	await page.addInitScript(({ context, key, value }) => {
		sessionStorage.setItem(context, 'acct');
		if (value) localStorage.setItem(`${key}.acct`, JSON.stringify(value));
	}, { context: LIBRARY_AUTH_CONTEXT_KEY, key: LIBRARY_SAVED_KEY, value: options.saved === false ? null : saved });
	await page.route('**/api/library', (route) => route.fulfill({ json: library }));
	await page.route('**/v1/me/history', (route) => route.fulfill({ json: { items: options.plays === false ? [] : [4, 1, 3, 0, 2].map((n, i) => ({
		play_id: `play${i}`, track_id: owned[n]!.mbid, played_at: 1_700_000_000 - i
	})) } }));
	await page.route('**/v1/releases', (route) => route.fulfill({ json: albums.map((album, n) => ({
		mbid: album.release_mbid, title: album.title, artist: album.artist, release_type: 'Album', art_url: `/v1/releases/${album.release_mbid}/art`,
		...(n < albums.length - 1 ? { release_group_mbid: album.mbid } : {})
	})) }));
	await page.route('**/v1/artists', (route) => route.fulfill({ json: artists.map((artist) => ({
		mbid: artist.mbid, name: artist.name, image_url: `/v1/artists/${artist.mbid}/image`
	})) }));
	await page.route('**/v1/plays/export', (route) => route.fulfill({ json: { events: [], next_cursor: null, retention: 'account_lifetime' } }));
}
