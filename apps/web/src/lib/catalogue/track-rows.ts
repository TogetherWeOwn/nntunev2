import { artAt, libraryArt } from '../library/art.js';
import type { LibraryItem } from '../library/cache.js';
import { displayArtist, displayTitle } from '../library/order.js';
import type { RecentPlay } from '../library/recent-plays.js';
import { openShare } from '../share/openShare.js';
import type { ShareTarget } from '../share/target.js';
import type { TrackRow } from '../ui/track-table.js';
import type { CatalogueTrack } from './client.js';
import { playId } from './play.js';

/** The artist a row links to and blocks: the first credited one, else the release artist. */
const leadArtist = (track: CatalogueTrack) => track.artists?.[0]?.mbid ?? track.artist_mbid;

/**
 * A catalogue track as a row of the shared table. `album: false` drops the Album column, for a list
 * that already sits under its album.
 */
export function catalogueRow(track: CatalogueTrack, index: number, { album = true } = {}): TrackRow {
	return {
		key: `${track.mbid}:${index}`,
		id: playId(track),
		title: track.title,
		artist: track.artist_credit ?? track.artist,
		...(track.artists && track.artists.length > 1 && { credits: track.artists }),
		recordingMbid: track.mbid,
		...(leadArtist(track) && { artistMbid: leadArtist(track)!, artistHref: `/artist/${leadArtist(track)}` }),
		album: album ? track.release : null,
		...(album && track.release_mbid && { albumHref: `/album/${track.release_mbid}` }),
		artUrl: artAt(track.art_url, 250),
		durationMs: track.duration_ms,
		...(track.plays !== undefined && { plays: track.plays }),
		playable: track.available,
		...(track.snippet && { snippet: track.snippet })
	};
}

/** An album's rows: a header per disc when there are several, and track numbers that restart on each disc. */
export function albumRows(tracks: readonly CatalogueTrack[]): TrackRow[] {
	const multiDisc = new Set(tracks.map((track) => track.medium_no)).size > 1;
	return tracks.map((track, index) => ({
		...catalogueRow(track, index, { album: false }),
		...(multiDisc && { group: `Disc ${track.medium_no ?? 1}` }),
		...(track.track_no && { number: track.track_no })
	}));
}


export const trackShareTarget = (track: CatalogueTrack): ShareTarget => ({
	kind: 'track', id: track.mbid, title: track.title,
	...(track.artist && { subtitle: track.artist }), ...(track.art_url && { artUrl: track.art_url })
});

export function shareTrack(track: CatalogueTrack | undefined): void {
	if (track) openShare(trackShareTarget(track));
}

const text = (value: unknown) => (typeof value === 'string' && value.trim() ? value : null);
const duration = (item: LibraryItem) => (typeof item.duration_ms === 'number' && item.duration_ms > 0 ? item.duration_ms : null);

/** A play adds its own key and, as the date column, when it happened. */
export const libraryItemRow = (item: LibraryItem, play?: RecentPlay): TrackRow => ({
	key: play?.key ?? item.id,
	id: item.id,
	recordingMbid: item.id,
	...(typeof item.artist_mbid === 'string' && { artistMbid: item.artist_mbid }),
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
