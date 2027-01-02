import { bindBrowserSession, mayQueue, playQueue, resumeTrack, startFirstOpen } from '../catalogue/play.js';
import type { getAppPlayer } from '../player/appPlayerContext.js';
import { claimPlay, type Claim } from '../latest.js';
import { buildShareQuery } from '../player/shareTimestamp.js';
import { appendTracks, currentTrack, dedupeTracks, type Track } from '../player/queue.js';
import { isQueueTrackBlocked } from '../settings/hidden.svelte.js';
import { pushToast } from '../shell/toasts.js';
import { artAt } from './art.js';
import type { PickedId } from '../catalogue/ids.js';
import type { TrackRow } from '../ui/track-table.js';

import { ownerOf, type Owned } from '../listener/ownership.js';

export type OwnedTrackRow = Owned<TrackRow>;
type Player = ReturnType<typeof getAppPlayer>;

export function queuedRow(row: TrackRow): Track {
	const art = artAt(row.artUrl, 500);
	return {
		id: row.id, ...(row.recordingMbid && { recordingMbid: row.recordingMbid }), ...(row.artistMbid && { artistMbid: row.artistMbid }), title: row.title, artist: row.artist ?? '', streamUrl: '',
		...(row.credits && { artistName: row.credits[0]!.name }),
		...(row.album && { album: row.album }), ...(art && { artworkUrl: art }),
		...(row.durationMs && { durationMs: row.durationMs })
	};
}

export function playableRow(player: Player, row: TrackRow): Track {
	return { ...queuedRow(row), streamUrl: player.queue.sourceForQueuedPlay(row.id)?.streamUrl ?? '' };
}

const unique = (rows: readonly TrackRow[]) => dedupeTracks(rows.filter((row) => row.playable).map(queuedRow));

export async function playRowCollection(player: Player, rows: readonly OwnedTrackRow[], inCollection: boolean) {
	const owner = ownerOf(rows);
	if (!owner?.ensureCurrent()) return;
	return inCollection ? resumeTrack(player, owner.session) : playRows(player, rows);
}

export async function playRows(player: Player, rows: readonly OwnedTrackRow[], startId?: PickedId): Promise<void> {
	const owner = ownerOf(rows);
	if (!owner?.ensureCurrent()) return;
	const playable = unique(rows);
	const start = async (track: Track, claim: Claim = claimPlay()) => {
		if (player.needsBrowserSession && !await bindBrowserSession(player, owner.session)) return;
		if (!claim() || !owner.ensureCurrent()) return;
		await playQueue(player, playable, playable.indexOf(track), owner, claim);
	};
	const picked = playable.find((track) => track.id === startId);
	await (picked ? start(picked) : startFirstOpen(playable, isQueueTrackBlocked, start, owner.session));
}

export async function addRowsToQueue(player: Player, rows: readonly OwnedTrackRow[]): Promise<void> {
	const owner = ownerOf(rows);
	if (!owner?.ensureCurrent() || (player.needsBrowserSession && !await bindBrowserSession(player, owner.session)) || !owner.isCurrent() || !mayQueue(player, rows.map(row => row.id), owner.session)) return;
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
