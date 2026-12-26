import { claimPlay, ensurePlaybackListener, mayQueue, playQueue } from '../catalogue/play.js';
import { deriveOwned, ownerOf, type Owned } from '../listener/ownership.js';
import type { getAppPlayer } from '../player/appPlayerContext.js';
import { buildShareQuery } from '../player/shareTimestamp.js';
import { addTrack, currentTrack, type Track } from '../player/queue.js';
import { hiddenFor } from '../settings/hidden.svelte.js';
import { pushToast } from '../shell/toasts.js';
import { artAt } from './art.js';
import type { TrackRow } from '../ui/track-table.js';

type Player = ReturnType<typeof getAppPlayer>;
export type OwnedTrackRow = Owned<TrackRow>;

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

const unique = <T extends TrackRow>(rows: readonly T[]) => [...new Map(rows.filter((row) => row.playable).map((row) => [row.id, row])).values()];

export async function playRowCollection(player: Player, rows: readonly OwnedTrackRow[], inCollection: boolean): Promise<void> {
	const owner = ownerOf(rows);
	if (!owner || !owner.ensureCurrent()) return;
	if (inCollection) return player.media.playCurrent();
	return playRows(player, rows);
}

export async function playRows(player: Player, rows: readonly OwnedTrackRow[], startId?: string): Promise<void> {
	const owner = ownerOf(rows);
	if (!owner || !owner.ensureCurrent()) return;
	const playable = unique(rows);
	const list = hiddenFor(owner);
	const start = playable.find((row) => row.id === startId) ?? playable.find((row) => !list.isBlocked(row)) ?? playable[0];
	if (!start) return;
	const isLatest = claimPlay();
	if (!await ensurePlaybackListener(player, owner)) return;
	if (!isLatest()) return;
	await playQueue(player, playable.map((row) => deriveOwned(row, queuedRow(row))), start.id);
}

export async function addRowsToQueue(player: Player, rows: readonly OwnedTrackRow[]): Promise<void> {
	const owner = ownerOf(rows);
	if (!owner || !owner.ensureCurrent()) return;
	const playable = unique(rows);
	if (!playable.length) return;
	if (!await ensurePlaybackListener(player, owner) || !mayQueue(player, playable.map((row) => row.id), owner)) return;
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
