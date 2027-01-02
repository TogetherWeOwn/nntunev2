import type { CatalogueTrack, SavedSong } from '../catalogue/client.js';
import { creditFields } from '../catalogue/play.js';
import { libraryRecording } from '../catalogue/track-rows.js';
import { rowSelection, unavailable } from './playlist-rows.js';
import { preserveOwner, type Owned } from '../listener/ownership.js';
import { libraryArt } from './art.js';
import { libraryItemKey, type LibraryItem } from './cache.js';
import { trackLikeTarget } from './likes.js';
import { displayArtist, displayTitle } from './order.js';
import type { TrackRow } from '../ui/track-table.js';

const MBID = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i;
const href = (route: string, mbid: unknown) => (typeof mbid === 'string' && MBID.test(mbid) ? `/${route}/${mbid.toLowerCase()}` : undefined);

export function rowFromCatalogue(target: string, track: Owned<CatalogueTrack>, saved?: SavedSong): Owned<TrackRow>;
export function rowFromCatalogue(target: string, track: CatalogueTrack, saved?: SavedSong): TrackRow;
export function rowFromCatalogue(target: string, track: CatalogueTrack, saved?: SavedSong): TrackRow {
	const { mbid, ...selection } = rowSelection(track, saved);
	const albumHref = track.release ? href('album', track.release_mbid) : undefined;
	const row: TrackRow = {
		key: target, ...selection, title: track.title, ...creditFields(track),
		album: track.release, ...(albumHref && { albumHref }),
		artUrl: track.art_url, durationMs: track.duration_ms, likeTargetId: target, playable: track.available,
		recordingMbid: mbid,
		unlinkable: true
	};
	return preserveOwner(track, row);
}

/** A saved copy that is gone: what its recording is called, and nothing from an edition the member did not save. */
export function goneTrack(target: string, recording?: CatalogueTrack | null): CatalogueTrack {
	if (!recording) return unavailable(target);
	const { title, artist, artist_mbid, artists, artist_credit, duration_ms } = recording;
	return { ...unavailable(target), title, artist, artist_mbid, duration_ms, ...(artists && { artists }), ...(artist_credit && { artist_credit }) };
}

export function rowsFromLibrary(items: readonly Owned<LibraryItem>[]): Owned<TrackRow>[];
export function rowsFromLibrary(items: readonly LibraryItem[]): TrackRow[];
export function rowsFromLibrary(items: readonly LibraryItem[]): TrackRow[] {
	return items.map((item) => {
		const release = typeof item.release === 'string' && item.release.trim() ? item.release : null;
		const duration = typeof item.duration_ms === 'number' && item.duration_ms > 0 ? item.duration_ms : null;
		const target = trackLikeTarget(item.id, item.like_target_id);
		const artistHref = href('artist', item.artist_mbid);
		const albumHref = release ? href('album', item.release_mbid) : undefined;
		const row: TrackRow = {
			key: libraryItemKey(item),
			id: item.id,
			recordingMbid: libraryRecording(item),
			...(typeof item.release_mbid === 'string' && MBID.test(item.release_mbid) && {
				releaseMbid: item.release_mbid,
				...(typeof item.medium_no === 'number' && typeof item.track_no === 'number' && {
					place: { medium_no: item.medium_no, track_no: item.track_no }
				})
			}),
			...(typeof item.artist_mbid === 'string' && { artistMbid: item.artist_mbid }),
			title: displayTitle(item),
			artist: displayArtist(item),
			...(artistHref && { artistHref }),
			album: release,
			...(albumHref && { albumHref }),
			artUrl: libraryArt(item, 250),
			durationMs: duration,
			...(target && { likeTargetId: target }),
			playable: true
		};
		return preserveOwner(item, row);
	});
}
