import type { TrackRow } from '../ui/track-table.js';
import { libraryArt } from '../library/art.js';
import type { LibraryItem } from '../library/cache.js';
import { displayArtist, displayTitle } from '../library/order.js';
import type { RecentPlay } from '../library/recent-plays.js';
import type { CatalogueTrack } from './client.js';
import { playId } from './play.js';

export const catalogueTrackRow = (track: CatalogueTrack): TrackRow => ({
	key: track.mbid,
	id: playId(track),
	title: track.title,
	artist: track.artist,
	...(track.artist_mbid && { artistHref: `/artist/${track.artist_mbid}` }),
	album: track.release,
	artUrl: track.art_url,
	durationMs: track.duration_ms,
	playable: track.available
});

const text = (value: unknown) => (typeof value === 'string' && value.trim() ? value : null);
const duration = (item: LibraryItem) => (typeof item.duration_ms === 'number' && item.duration_ms > 0 ? item.duration_ms : null);

/** A play adds its own key and, as the date column, when it happened. */
export const libraryItemRow = (item: LibraryItem, play?: RecentPlay): TrackRow => ({
	key: play?.key ?? item.id,
	id: item.id,
	title: displayTitle(item),
	artist: displayArtist(item),
	album: text(item.release),
	artUrl: libraryArt(item, 250),
	durationMs: duration(item),
	...(play && { addedAt: play.playedAt.getTime() / 1000 }),
	playable: true
});

export const unknownPlayRow = (play: RecentPlay): TrackRow => ({
	key: play.key, id: play.trackId, title: 'Unknown track', artist: null, album: null, artUrl: null, durationMs: null,
	addedAt: play.playedAt.getTime() / 1000, playable: false
});

/** What `playTracks` queues for a library item: the member owns it, so it always plays. */
export const libraryItemTrack = (item: LibraryItem): CatalogueTrack => ({
	mbid: item.id, track_id: item.id, title: displayTitle(item), artist: displayArtist(item), artist_mbid: null,
	release_mbid: null, release: text(item.release), year: null,
	duration_ms: duration(item),
	medium_no: null, track_no: null, art_url: libraryArt(item, 500), available: true
});
