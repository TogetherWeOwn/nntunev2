import type { CatalogueTrack } from '../catalogue/client.js';
import { playId } from '../catalogue/play.js';
import type { TrackRow } from '../ui/track-table.js';

/** A playlist keeps recording ids; one that the catalogue cannot resolve shows as an unavailable row. */
export const unavailable = (mbid: string): CatalogueTrack => ({
	mbid, title: 'Unavailable track', artist: null, artist_mbid: null, release_mbid: null, release: null, year: null,
	duration_ms: null, medium_no: null, track_no: null, art_url: null, available: false
});

export function trackRow(track: CatalogueTrack): TrackRow {
	return {
		key: track.mbid, id: playId(track), mbid: track.mbid, title: track.title, artist: track.artist,
		...(track.artist_mbid && { artistHref: `/artist/${track.artist_mbid}` }), album: track.release,
		...(track.release_mbid && { albumHref: `/album/${track.release_mbid}` }), artUrl: track.art_url,
		durationMs: track.duration_ms, playable: track.available
	};
}

/** The new order after moving one entry; the list is left alone when the move goes nowhere. */
export function moved<T>(list: readonly T[], from: number, to: number): T[] {
	if (from < 0 || from >= list.length || to < 0 || to >= list.length) return [...list];
	const next = [...list];
	next.splice(to, 0, ...next.splice(from, 1));
	return next;
}
