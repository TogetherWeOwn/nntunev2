import { isMbid, type CatalogueTrack } from '../catalogue/client.js';
import type { RecordingId } from '../catalogue/ids.js';
import { creditFields, playId } from '../catalogue/play.js';
import type { TrackRow } from '../ui/track-table.js';

export const unavailable = (mbid: RecordingId): CatalogueTrack => ({
	mbid, title: 'Unavailable track', artist: null, artist_mbid: null, release_mbid: null, release: null, year: null,
	duration_ms: null, medium_no: null, track_no: null, art_url: null, available: false
});

export const recordingIds = (songs: readonly ({ mbid?: RecordingId; recordingMbid?: RecordingId } | undefined)[]): RecordingId[] => [
	...new Set(songs.flatMap((song) => { const id = song?.mbid ?? song?.recordingMbid; return id && isMbid(id) ? [id] : []; }))
];

export function trackRow(track: CatalogueTrack): TrackRow {
	return {
		key: track.mbid, id: playId(track), mbid: track.mbid, title: track.title, ...creditFields(track), album: track.release,
		...(track.release_mbid && { albumHref: `/album/${track.release_mbid}` }), artUrl: track.art_url,
		durationMs: track.duration_ms, playable: track.available
	};
}

export function moved<T>(list: readonly T[], from: number, to: number): T[] {
	if (from < 0 || from >= list.length || to < 0 || to >= list.length) return [...list];
	const next = [...list];
	next.splice(to, 0, ...next.splice(from, 1));
	return next;
}
