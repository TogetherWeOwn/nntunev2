import type { LibraryItem } from './cache.js';
import { canonicalMetadata } from './canonical-compare.js';
import { displayArtist } from './order.js';

export interface MemberAlbum {
	id: string;
	title: string;
	artist: string | null;
	year: number | null;
	tracks: LibraryItem[];
}

export function memberAlbums(items: readonly LibraryItem[]): MemberAlbum[] {
	const albums = new Map<string, MemberAlbum>();
	for (const item of items) {
		const title = typeof item.release === 'string' ? item.release.trim() : '';
		if (!title) continue;
		// A compilation's tracks name their performers; its album keeps the release artist.
		const artist = typeof item.album_artist === 'string' && item.album_artist.trim() ? item.album_artist : displayArtist(item);
		const id = typeof item.release_mbid === 'string' && item.release_mbid.trim()
			? item.release_mbid.toLowerCase()
			: JSON.stringify([canonicalMetadata(title), canonicalMetadata(artist ?? '')]);
		const album = albums.get(id);
		if (album) album.tracks.push(item);
		else albums.set(id, { id, title, artist, year: typeof item.year === 'number' ? item.year : null, tracks: [item] });
	}
	return [...albums.values()];
}
