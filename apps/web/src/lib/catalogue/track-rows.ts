import { artAt } from '../library/art.js';
import type { TrackRow } from '../ui/track-table.js';
import type { CatalogueTrack } from './client.js';
import { playId } from './play.js';

/**
 * A catalogue track as a row of the shared table. `album: false` drops the Album column, for a list
 * that already sits under its album.
 */
export function catalogueRow(track: CatalogueTrack, index: number, { album = true } = {}): TrackRow {
	return {
		key: `${track.mbid}:${index}`,
		id: playId(track),
		title: track.title,
		artist: track.artist,
		...(track.artist_mbid && { artistHref: `/artist/${track.artist_mbid}` }),
		album: album ? track.release : null,
		...(album && track.release_mbid && { albumHref: `/album/${track.release_mbid}` }),
		artUrl: artAt(track.art_url, 250),
		durationMs: track.duration_ms,
		playable: track.available
	};
}

/** An album's rows: a header per disc when there are several, track numbers that restart on each disc, and songs from other editions under their own header. */
export function albumRows(tracks: readonly CatalogueTrack[]): TrackRow[] {
	const multiDisc = new Set(tracks.filter((track) => !track.other_edition).map((track) => track.medium_no)).size > 1;
	return tracks.map((track, index) => {
		const group = track.other_edition ? 'From other editions' : multiDisc ? `Disc ${track.medium_no ?? 1}` : undefined;
		return {
			...catalogueRow(track, index, { album: false }),
			...(group && { group }),
			...(!track.other_edition && track.track_no && { number: track.track_no })
		};
	});
}

export const trackPath = (mbid: string) => `/track/${mbid}`;

/** The row's own link, copied from the menu; the page it lands on is `/track/[mbid]`. */
export function copyTrackLink(track: CatalogueTrack | undefined): void {
	if (track) void navigator.clipboard?.writeText(`${location.origin}${trackPath(track.mbid)}`);
}
