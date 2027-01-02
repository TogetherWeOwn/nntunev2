import type { NewSong, Place, PlaylistDetail } from '../api/playlist-client.js';
import { isMbid, type CatalogueTrack, type SavedSong } from '../catalogue/client.js';
import type { PlayId, RecordingId } from '../catalogue/ids.js';
import { creditFields, playId } from '../catalogue/play.js';
import { preserveOwner, type ListenerOwner, type Owned } from '../listener/ownership.js';
import type { TrackRow } from '../ui/track-table.js';

export function unavailable(mbid: RecordingId, owner: ListenerOwner, title?: string): Owned<CatalogueTrack>;
export function unavailable(mbid: RecordingId): CatalogueTrack;
export function unavailable(mbid: RecordingId, owner?: ListenerOwner, title = 'Unavailable track'): CatalogueTrack {
	const track: CatalogueTrack = {
		mbid, title, artist: null, artist_mbid: null, release_mbid: null, release: null, year: null,
		duration_ms: null, medium_no: null, track_no: null, art_url: null, available: false
	};
	return owner ? owner.own(track) : track;
}

type Shown = { mbid?: RecordingId; recordingMbid?: RecordingId; id?: PlayId; track_id?: PlayId; releaseMbid?: string; release_mbid?: string | null; place?: Place; medium_no?: number | null; track_no?: number | null };
/** Each song once, as the page has it: the copy it plays and the edition it shows, so a save keeps that edition. */
export function savedSongs(songs: readonly (Shown | undefined)[]): NewSong[] {
	const saved = new Map<string, NewSong>();
	for (const song of songs) {
		const mbid = (song?.mbid ?? song?.recordingMbid)?.toLowerCase();
		if (!song || !mbid || !isMbid(mbid) || saved.has(mbid)) continue;
		const copy = (song.track_id ?? song.id)?.toLowerCase(), release = (song.release_mbid ?? song.releaseMbid)?.toLowerCase();
		const place = song.place ?? (song.medium_no != null && song.track_no != null ? { medium_no: song.medium_no, track_no: song.track_no } : undefined);
		saved.set(mbid, {
			track_mbid: mbid, ...(copy && isMbid(copy) && copy !== mbid && { track_id: copy }),
			...(release && isMbid(release) && { release_mbid: release, ...(place && { place }) })
		});
	}
	return [...saved.values()];
}

export const recordingIds = (songs: readonly ({ mbid?: RecordingId; recordingMbid?: RecordingId } | undefined)[]): RecordingId[] => [
	...new Set(songs.flatMap((song) => { const id = song?.mbid ?? song?.recordingMbid; return id && isMbid(id) ? [id] : []; }))
];

/** On an unavailable song the catalogue position can be just the first listing of a repeated recording. */
export function rowSelection(track: CatalogueTrack, saved?: SavedSong) {
	const missing = track.available ? undefined : saved;
	const mbid = missing?.mbid ?? track.mbid;
	const release = missing ? missing.release_mbid : track.release_mbid;
	const place = missing ? missing.place : track.medium_no != null && track.track_no != null
		? { medium_no: track.medium_no, track_no: track.track_no } : undefined;
	return {
		mbid, id: missing ? (mbid as string) : playId(track),
		...(release && { releaseMbid: release, ...(place && { place }) })
	};
}

/** Where to ask for a missing song saved at a place: where its release lists it now, since MusicBrainz can renumber it after the save. */
export function requestedPlace(saved: SavedSong, track: CatalogueTrack): Place | undefined {
	const { medium_no, track_no } = track;
	return saved.place && medium_no != null && track_no != null ? { medium_no, track_no } : undefined;
}

export function trackRow(track: Owned<CatalogueTrack>, saved?: SavedSong): Owned<TrackRow>;
export function trackRow(track: CatalogueTrack, saved?: SavedSong): TrackRow;
export function trackRow(track: CatalogueTrack, saved?: SavedSong): TrackRow {
	const selection = rowSelection(track, saved);
	const row: TrackRow = {
		key: selection.mbid, ...selection, title: track.title, ...creditFields(track), album: track.release,
		...(track.release_mbid && { albumHref: `/album/${track.release_mbid}` }), artUrl: track.art_url,
		durationMs: track.duration_ms, playable: track.available
	};
	return preserveOwner(track, row);
}

export function moved<T>(list: readonly T[], from: number, to: number): T[] {
	if (from < 0 || from >= list.length || to < 0 || to >= list.length) return [...list];
	const next = [...list];
	next.splice(to, 0, ...next.splice(from, 1));
	return next;
}

/** An edition belongs to a continuous membership, even when the song moves. */
export function retainedSongs(playlist: PlaylistDetail, known: readonly string[]): PlaylistDetail {
	const present = new Set(known);
	if (playlist.track_mbids.every((id) => present.has(id))) return playlist;
	return {
		...playlist,
		track_mbids: playlist.track_mbids.filter((id) => present.has(id)),
		entries: playlist.entries?.filter(({ track_mbid }) => present.has(track_mbid))
	};
}
