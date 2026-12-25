import { playQueue, startFirstOpen } from '../catalogue/play.js';
import type { getAppPlayer } from '../player/appPlayerContext.js';
import { attempt, type Claim } from '../latest.js';
import { buildShareQuery } from '../player/shareTimestamp.js';
import { addTrack, currentTrack, type Track } from '../player/queue.js';
import { hidden } from '../settings/hidden.svelte.js';
import { pushToast } from '../shell/toasts.js';
import { artAt } from './art.js';
import type { PickedId } from '../catalogue/ids.js';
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

const unique = (rows: readonly TrackRow[]) => [...new Map(rows.filter((row) => row.playable).map((row) => [row.id, row])).values()];

export async function playRows(player: Player, rows: readonly TrackRow[], startId?: PickedId): Promise<void> {
	const playable = unique(rows);
	const start = (row: TrackRow, claim?: Claim) => playQueue(player, playable.map(queuedRow), row.id, undefined, claim);
	const picked = playable.find((row) => row.id === startId);
	await (picked ? attempt(start(picked)) : startFirstOpen(playable, hidden.isBlocked, start));
}

export function addRowsToQueue(player: Player, rows: readonly TrackRow[]): void {
	const playable = unique(rows);
	player.queue.adoptCatalogueTracks(playable.map((row) => row.id));
	const before = player.queue.snapshot.tracks.length;
	const next = playable.reduce((queue, row) => addTrack(queue, playableRow(player, row)), player.queue.snapshot);
	if (next.tracks.length === before || !player.replaceQueue(next)) return void pushToast('Already in your queue.');
	const added = next.tracks.length - before;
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
