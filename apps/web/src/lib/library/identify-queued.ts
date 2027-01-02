import type { getAppPlayer } from '../player/appPlayerContext.js';
import { markTrackIdentity, mergeTrackIdentity, recordingOf } from '../player/queue.js';
import { hidden, isQueueTrackBlocked } from '../settings/hidden.svelte.js';
import type { TrackRow } from '../ui/track-table.js';

/** Tells the queue what `rows` know of the songs it holds, so a song queued from the Library is skipped once it is hidden elsewhere. */
export function identifyQueued(player: ReturnType<typeof getAppPlayer>, rows: readonly TrackRow[]): void {
	const known = new Map(rows.flatMap((row) => [[row.recordingMbid ?? row.id, row], [row.id, row]] as [string, TrackRow][]));
	const queue = player.queue.snapshot;
	const tracks = queue.tracks.map((track) => {
		const row = known.get(track.id) ?? known.get(recordingOf(track));
		if (!row) return track;
		const { id, recordingMbid, artistMbid } = row, artistName = row.credits?.[0]?.name ?? row.artist ?? undefined;
		const filled = mergeTrackIdentity(track, { ...track, id, recordingMbid, artistMbid, artistName });
		// The Library can name the release's artist instead of the song's own.
		return row.ownArtist && hidden.isArtistHidden(row) && !isQueueTrackBlocked(filled)
			? markTrackIdentity({ ...filled, artistMbid, artistName }) : filled;
	});
	if (tracks.some((track, index) => track !== queue.tracks[index])) player.enrichQueue({ ...queue, tracks });
}
