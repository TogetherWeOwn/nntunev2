import { claimPlay, ensurePlaybackListener, mayQueue, playQueue } from '../catalogue/play.js';
import { ownerOf, type Owned } from '../listener/ownership.js';
import type { getAppPlayer } from '../player/appPlayerContext.js';
import { buildShareQuery } from '../player/shareTimestamp.js';
import { appendTracks, currentTrack, dedupeTracks, type Track } from '../player/queue.js';
import { isQueueTrackBlocked } from '../settings/hidden.svelte.js';
import { pushToast } from '../shell/toasts.js';
import { artAt } from './art.js';
import type { PickedId } from '../catalogue/ids.js';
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

export async function playRowCollection(player: Player, rows: readonly OwnedTrackRow[], inCollection: boolean): Promise<void> {
	const owner = ownerOf(rows);
	if (!owner || !owner.ensureCurrent()) return;
	if (inCollection) return player.media.playCurrent();
	return playRows(player, rows);
}

export async function playRows(player: Player, rows: readonly OwnedTrackRow[], startId?: PickedId): Promise<void> {
	const owner = ownerOf(rows);
	if (!owner || !owner.ensureCurrent()) return;
	const playable = dedupeTracks(rows.filter((row) => row.playable).map(queuedRow));
	const start = playable.find((row) => row.id === startId) ?? playable.find((row) => !isQueueTrackBlocked(row, owner)) ?? playable[0];
	if (!start) return;
	const isLatest = claimPlay();
	if (!await ensurePlaybackListener(player, owner)) return;
	if (!isLatest()) return;
	await playQueue(player, playable.map((row) => owner.own(row)), start.id);
}

export async function addRowsToQueue(player: Player, rows: readonly OwnedTrackRow[]): Promise<void> {
	const owner = ownerOf(rows);
	if (!owner || !owner.ensureCurrent()) return;
	const playableRows = rows.filter((row) => row.playable);
	if (!playableRows.length) return;
	if (!await ensurePlaybackListener(player, owner) || !mayQueue(player, playableRows.map((row) => row.id), owner)) return;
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
