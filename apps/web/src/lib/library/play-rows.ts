import { playQueue } from '../catalogue/play.js';
import type { getAppPlayer } from '../player/appPlayerContext.js';
import { buildShareQuery } from '../player/shareTimestamp.js';
import { appendTracks, currentTrack, dedupeTracks, markTrackIdentity, mergeTrackIdentity, recordingOf, type Track } from '../player/queue.js';
import { hidden, isQueueTrackBlocked } from '../settings/hidden.svelte.js';
import { pushToast } from '../shell/toasts.js';
import { artAt } from './art.js';
import type { TrackRow } from '../ui/track-table.js';

type Player = ReturnType<typeof getAppPlayer>;

export function queuedRow(row: TrackRow): Track {
	const art = artAt(row.artUrl, 500);
	return {
		id: row.id, ...(row.recordingMbid && { recordingMbid: row.recordingMbid }), ...(row.artistMbid && { artistMbid: row.artistMbid }), title: row.title, artist: row.artist ?? '', streamUrl: '',
		...(row.album && { album: row.album }), ...(art && { artworkUrl: art }),
		...(row.durationMs && { durationMs: row.durationMs })
	};
}

export function playableRow(player: Player, row: TrackRow): Track {
	return { ...queuedRow(row), streamUrl: player.queue.sourceForQueuedPlay(row.id)?.streamUrl ?? '' };
}

const unique = (rows: readonly TrackRow[]) => dedupeTracks(rows.filter((row) => row.playable).map(queuedRow));

export async function playRows(player: Player, rows: readonly TrackRow[], startId?: string): Promise<void> {
	const playable = unique(rows);
	const start = playable.find((track) => track.id === startId) ?? playable.find((track) => !isQueueTrackBlocked(track)) ?? playable[0];
	if (start) await playQueue(player, playable, start.id);
}

export function addRowsToQueue(player: Player, rows: readonly TrackRow[]): void {
	const playableRows = rows.filter((row) => row.playable);
	player.queue.adoptCatalogueTracks(playableRows.map((row) => row.id));
	const playable = dedupeTracks(playableRows.map((row) => playableRow(player, row)));
	const before = player.queue.snapshot;
	const next = appendTracks(before, playable);
	const added = next.tracks.length - before.tracks.length;
	const committed = next === before || (added === 0 && typeof player.enrichQueue === 'function' ? player.enrichQueue(next) : player.replaceQueue(next));
	if (!committed || added === 0) return void pushToast('Already in your queue.');
	pushToast(added === 1 ? 'Added to queue.' : `Added ${added} songs to queue.`);
}

export async function copyRowLink(player: Player, row: TrackRow): Promise<void> {
	const seconds = currentTrack(player.queue.snapshot)?.id === row.id ? player.media.sharePosition() ?? 0 : 0;
	try {
		const url = `${window.location.origin}/library/tracks?${buildShareQuery(row.id, seconds)}`;
		await navigator.clipboard.writeText(url);
		pushToast('Link copied.');
	} catch {
		pushToast('Could not copy the link.');
	}
}

/** Tells the queue what `rows` know of the songs it holds, so a song queued from the Library is skipped once it is hidden elsewhere. */
export function identifyQueued(player: Player, rows: readonly TrackRow[]): void {
	const known = new Map(rows.flatMap((row) => [[row.recordingMbid ?? row.id, row], [row.id, row]] as [string, TrackRow][]));
	const queue = player.queue.snapshot;
	const tracks = queue.tracks.map((track) => {
		const row = known.get(track.id) ?? known.get(recordingOf(track));
		if (!row) return track;
		const { artistMbid } = row, artistName = row.credits?.[0]?.name ?? row.artist ?? undefined;
		const filled = mergeTrackIdentity(track, { ...queuedRow(row), artistName });
		// The Library can name the release's artist instead of the song's own.
		return row.ownArtist && hidden.isArtistHidden(row) && !isQueueTrackBlocked(filled)
			? markTrackIdentity({ ...filled, artistMbid, artistName }) : filled;
	});
	if (tracks.some((track, index) => track !== queue.tracks[index])) player.enrichQueue({ ...queue, tracks });
}
