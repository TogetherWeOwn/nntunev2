import type { PlayId, RecordingId } from './ids.js';
import { artAt, libraryArt } from '../library/art.js';
import type { LibraryItem } from '../library/cache.js';
import { displayArtist, displayTitle } from '../library/order.js';
import type { RecentPlay } from '../library/recent-plays.js';
import { ownerOfItem, preserveOwner, type ListenerOwner, type Owned } from '../listener/ownership.js';
import { openShare } from '../share/openShare.js';
import type { ShareTarget } from '../share/target.js';
import type { TrackRow } from '../ui/track-table.js';
import type { AlbumDetail, CatalogueTrack } from './client.js';
import type { AccountSession } from '../auth-fence.js';
import { creditFields, playId } from './play.js';

export function catalogueRow(track: Owned<CatalogueTrack>, index: number, options?: { album?: boolean }): Owned<TrackRow>;
export function catalogueRow(track: CatalogueTrack, index: number, options?: { album?: boolean }): TrackRow;
export function catalogueRow(track: CatalogueTrack, index: number, { album = true } = {}): TrackRow {
	const row: TrackRow = {
		key: `${track.mbid}:${index}`,
		id: playId(track),
		title: track.title,
		...creditFields(track),
		recordingMbid: track.mbid,
		...(track.release_mbid && { releaseMbid: track.release_mbid }),
		...(track.medium_no != null && track.track_no != null && { place: { medium_no: track.medium_no, track_no: track.track_no } }),
		album: album ? track.release : null,
		...(album && track.release_mbid && { albumHref: `/album/${track.release_mbid}` }),
		artUrl: artAt(track.art_url, 250),
		durationMs: track.duration_ms,
		...(track.plays !== undefined && { plays: track.plays }),
		playable: track.available,
		...(track.snippet && { snippet: track.snippet })
	};
	return preserveOwner(track, row);
}

export function albumTrackRequest({ album, versions }: AlbumDetail, track: CatalogueTrack) {
	const later = versions.length > 1 && versions[0]?.release_mbid !== album.release_mbid;
	return (track.other_version || later) && album.release_mbid
		? { kind: 'release' as const, mbid: album.release_mbid, title: `${track.title} on this version` }
		: { kind: 'recording' as const, mbid: track.mbid, title: track.title };
}

export function albumRows(tracks: readonly Owned<CatalogueTrack>[], release?: string | null): Owned<TrackRow>[];
export function albumRows(tracks: readonly CatalogueTrack[], release?: string | null): TrackRow[];
export function albumRows(tracks: readonly CatalogueTrack[], release?: string | null): TrackRow[] {
	const multiDisc = new Set(tracks.map((track) => track.medium_no)).size > 1;
	return tracks.map((track, index) => ({
		...catalogueRow(track, index, { album: false }),
		...(!track.release_mbid && release && { releaseMbid: release }),
		...(multiDisc && { group: `Disc ${track.medium_no ?? 1}` }),
		...(track.track_no && { number: track.track_no })
	}));
}

export const trackShareTarget = (track: CatalogueTrack): ShareTarget => ({
	kind: 'track', id: track.mbid, title: track.title,
	...(track.artist && { subtitle: track.artist }), ...(track.art_url && { artUrl: track.art_url })
});

export function shareTrack(track: CatalogueTrack | undefined, asker?: AccountSession): void {
	if (track) openShare(trackShareTarget(track), { asker: asker ?? ownerOfItem(track)?.session });
}

const text = (value: unknown) => (typeof value === 'string' && value.trim() ? value : null);
const duration = (item: LibraryItem) => (typeof item.duration_ms === 'number' && item.duration_ms > 0 ? item.duration_ms : null);

/** A library song plays by its id, which is its recording only when the API found the song by recording. */
type LibrarySong = LibraryItem & { id: PlayId };

export function libraryRecording({ id, occurrence_key, recording_mbids: ids }: LibrarySong): RecordingId | undefined {
	if (!Array.isArray(ids)) return occurrence_key === `private:${id}` ? undefined : (id as string);
	const recording: unknown = ids.length === 1 ? ids[0] : ids.find((other) => other === id);
	return typeof recording === 'string' ? recording : undefined;
}

export function libraryItemRow(item: Owned<LibrarySong>, play?: RecentPlay): Owned<TrackRow>;
export function libraryItemRow(item: LibrarySong, play?: RecentPlay): TrackRow;
export function libraryItemRow(item: LibrarySong, play?: RecentPlay): TrackRow {
	const row: TrackRow = {
		key: play?.key ?? item.id,
		id: item.id,
		recordingMbid: libraryRecording(item),
		...(typeof item.artist_mbid === 'string' && { artistMbid: item.artist_mbid }),
		title: displayTitle(item),
		artist: displayArtist(item),
		album: text(item.release),
		artUrl: libraryArt(item, 250),
		durationMs: duration(item),
		...(play && { addedAt: play.playedAt.getTime() / 1000 }),
		playable: true
	};
	return preserveOwner(item, row);
}

export function unknownPlayRow(play: RecentPlay, owner: ListenerOwner): Owned<TrackRow>;
export function unknownPlayRow(play: RecentPlay): TrackRow;
export function unknownPlayRow(play: RecentPlay, owner?: ListenerOwner): TrackRow {
	const row: TrackRow = {
		key: play.key, id: play.trackId, title: 'Unknown track', artist: null, album: null, artUrl: null, durationMs: null,
		addedAt: play.playedAt.getTime() / 1000, playable: false
	};
	return owner ? owner.own(row) : row;
}

export function libraryItemTrack(item: Owned<LibrarySong>): Owned<CatalogueTrack>;
export function libraryItemTrack(item: LibrarySong): CatalogueTrack;
export function libraryItemTrack(item: LibrarySong): CatalogueTrack {
	const song: CatalogueTrack = {
		mbid: libraryRecording(item) ?? (item.id as string), track_id: item.id, title: displayTitle(item), artist: displayArtist(item), artist_mbid: text(item.artist_mbid),
		release_mbid: null, release: text(item.release), year: null,
		duration_ms: duration(item),
		medium_no: null, track_no: null, art_url: libraryArt(item, 500), available: true
	};
	return preserveOwner(item, song);
}
