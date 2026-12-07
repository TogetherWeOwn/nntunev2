import type { getAppPlayer } from '../player/appPlayerContext.js';
import { insertTracks, type Track } from '../player/queue.js';
import { artPath, type CatalogueTrack } from './client.js';

/** Queues the available tracks like a Library "play" does and starts the one at `startIndex`. */
export async function playTracks(player: ReturnType<typeof getAppPlayer>, tracks: readonly CatalogueTrack[], startIndex: number): Promise<void> {
	const start = tracks[startIndex];
	if (!start?.available) return;
	const playable = tracks.filter((track) => track.available);
	const { queue, media } = player;
	queue.adoptCatalogueTracks(playable.map((track) => track.mbid));
	const current = queue.snapshot;
	const chosen = new Set(playable.map((track) => track.mbid));
	const boundary = current.tracks.slice(current.currentIndex + 1).find((track) => !chosen.has(track.id));
	const base = insertTracks(current, playable.map(queuedTrack), boundary?.id ?? null);
	const evidence = queue.sourceForQueuedPlay(start.mbid);
	if (evidence) await media.playSelected(base, base.tracks.findIndex((track) => track.id === start.mbid), evidence);
}

function queuedTrack(track: CatalogueTrack): Track {
	const art = artPath(track.art_url);
	return {
		id: track.mbid, title: track.title, artist: track.artist ?? '', streamUrl: '',
		...(track.release ? { album: track.release } : {}), ...(art ? { artworkUrl: art } : {}),
		...(track.duration_ms ? { durationMs: track.duration_ms } : {})
	};
}
