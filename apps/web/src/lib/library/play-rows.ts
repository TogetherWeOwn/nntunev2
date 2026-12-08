import { playQueue } from '../catalogue/play.js';
import type { getAppPlayer } from '../player/appPlayerContext.js';
import { buildShareQuery } from '../player/shareTimestamp.js';
import { addTrack, type Track } from '../player/queue.js';
import { pushToast } from '../shell/toasts.js';
import { artAt } from './art.js';
import type { TrackRow } from '../ui/track-table.js';

type Player = ReturnType<typeof getAppPlayer>;

export function queuedRow(row: TrackRow): Track {
	const art = artAt(row.artUrl, 500);
	return {
		id: row.id, title: row.title, artist: row.artist ?? '', streamUrl: '',
		...(row.album && { album: row.album }), ...(art && { artworkUrl: art }),
		...(row.durationMs && { durationMs: row.durationMs })
	};
}

const unique = (rows: readonly TrackRow[]) => [...new Map(rows.filter((row) => row.playable).map((row) => [row.id, row])).values()];

/** Plays `rows` from the one with `startId`; the rest queue up behind it. */
export async function playRows(player: Player, rows: readonly TrackRow[], startId?: string): Promise<void> {
	const playable = unique(rows);
	const start = playable.find((row) => row.id === startId) ?? playable[0];
	if (start) await playQueue(player, playable.map(queuedRow), start.id);
}

/** Appends the songs that are not queued yet, leaving what is playing alone. */
export function addRowsToQueue(player: Player, rows: readonly TrackRow[]): void {
	const playable = unique(rows);
	player.queue.adoptCatalogueTracks(playable.map((row) => row.id));
	const before = player.queue.snapshot.tracks.length;
	const next = playable.reduce((queue, row) => addTrack(queue, queuedRow(row)), player.queue.snapshot);
	if (next.tracks.length === before || !player.replaceQueue(next)) return void pushToast('Already in your queue.');
	const added = next.tracks.length - before;
	pushToast(added === 1 ? 'Added to queue.' : `Added ${added} songs to queue.`);
}

/** Copies a link that opens this song in New on NNTune. */
export async function copyRowLink(row: TrackRow, seconds = 0): Promise<void> {
	const url = `${window.location.origin}/library/tracks?${buildShareQuery(row.id, seconds)}`;
	try {
		await navigator.clipboard.writeText(url);
		pushToast('Link copied.');
	} catch {
		pushToast('Could not copy the link.');
	}
}
