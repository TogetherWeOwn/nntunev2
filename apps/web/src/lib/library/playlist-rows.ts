import type { NewSong, Place } from '../api/playlist-client.js';
import { isMbid, type CatalogueTrack } from '../catalogue/client.js';
import { creditFields, playId } from '../catalogue/play.js';
import type { TrackRow } from '../ui/track-table.js';

export const unavailable = (mbid: string): CatalogueTrack => ({
	mbid, title: 'Unavailable track', artist: null, artist_mbid: null, release_mbid: null, release: null, year: null,
	duration_ms: null, medium_no: null, track_no: null, art_url: null, available: false
});

type Shown = { mbid?: string; recordingMbid?: string; id?: string; track_id?: string; releaseMbid?: string; release_mbid?: string | null; place?: Place; medium_no?: number | null; track_no?: number | null };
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

export const recordingIds = (songs: readonly ({ mbid?: string; recordingMbid?: string } | undefined)[]): string[] => [
	...new Set(songs.flatMap((song) => { const id = song?.mbid ?? song?.recordingMbid; return id && isMbid(id) ? [id] : []; }))
];

export function trackRow(track: CatalogueTrack): TrackRow {
	return {
		key: track.mbid, id: playId(track), mbid: track.mbid, title: track.title, ...creditFields(track), album: track.release,
		...(track.medium_no != null && track.track_no != null && { place: { medium_no: track.medium_no, track_no: track.track_no } }),
		...(track.release_mbid && { releaseMbid: track.release_mbid, albumHref: `/album/${track.release_mbid}` }), artUrl: track.art_url,
		durationMs: track.duration_ms, playable: track.available
	};
}

export function moved<T>(list: readonly T[], from: number, to: number): T[] {
	if (from < 0 || from >= list.length || to < 0 || to >= list.length) return [...list];
	const next = [...list];
	next.splice(to, 0, ...next.splice(from, 1));
	return next;
}
