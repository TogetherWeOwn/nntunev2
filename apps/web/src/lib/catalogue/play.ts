import { captureAuthFence, type AccountSession } from '../auth-fence.js';
import { readSessionBinding } from '../library/session-verification.js';
import type { getAppPlayer } from '../player/appPlayerContext.js';
import { insertTracks, insertTracksNext, type Suggestion, type Track } from '../player/queue.js';
import { hidden } from '../settings/hidden.svelte.js';
import { type CatalogueTrack } from './client.js';

export const playId = (track: CatalogueTrack) => track.track_id ?? track.mbid;

/** False once `asker`, the listener whose songs these are, has gone. */
async function bindBrowserSession(player: ReturnType<typeof getAppPlayer>, asker?: AccountSession): Promise<boolean> {
	if (player.needsBrowserSession) {
		const owner = asker ?? await captureAuthFence();
		const binding = owner && await readSessionBinding(owner.signal, owner).catch(() => null);
		if (owner && binding) player.bindBrowserPlayback(owner, binding);
	}
	return !asker || asker.isCurrent();
}

export const isHiddenTrack = (track: CatalogueTrack) => hidden.isBlocked({ recordingMbid: track.mbid, artistMbid: track.artist_mbid });

export function firstPlayIndex(tracks: readonly CatalogueTrack[]): number {
	const open = tracks.findIndex((track) => track.available && !isHiddenTrack(track));
	return open >= 0 ? open : tracks.findIndex((track) => track.available);
}

let latestPlay = 0;

export function claimPlay(): () => boolean {
	const mine = ++latestPlay;
	return () => mine === latestPlay;
}

export async function playTracks(player: ReturnType<typeof getAppPlayer>, tracks: readonly CatalogueTrack[], startIndex: number, suggestions?: ReadonlyMap<string, Suggestion>, asker?: AccountSession): Promise<void> {
	const start = tracks[startIndex];
	if (!start?.available) return;
	const intent = ++latestPlay;
	if (!await bindBrowserSession(player, asker)) return;
	if (intent !== latestPlay) return;
	await playQueue(player, tracks.filter((track) => track.available).map((track) => suggested(track, suggestions?.get(track.mbid))), playId(start));
}

export async function playQueue(player: ReturnType<typeof getAppPlayer>, playable: readonly Track[], startId: string): Promise<void> {
	latestPlay++;
	const { queue, media } = player;
	queue.adoptCatalogueTracks(playable.map((track) => track.id));
	const current = queue.snapshot;
	const chosen = new Set(playable.map((track) => track.id));
	const boundary = current.tracks.slice(current.currentIndex + 1).find((track) => !chosen.has(track.id));
	const base = insertTracks(current, playable, boundary?.id ?? null);
	const evidence = queue.sourceForQueuedPlay(startId);
	if (evidence) await media.playSelected(base, base.tracks.findIndex((track) => track.id === startId), evidence);
}

export async function enqueueTracks(player: ReturnType<typeof getAppPlayer>, tracks: readonly CatalogueTrack[], suggestion?: Suggestion, asker?: AccountSession): Promise<void> {
	if (!await bindBrowserSession(player, asker)) return;
	const queued = new Set(player.queue.snapshot.tracks.map((track) => track.id));
	const added = tracks.filter((track) => track.available && !queued.has(playId(track)));
	if (!added.length) return suggestion ? undefined : void player.announceQueue('Already in the queue.', true);
	player.queue.adoptCatalogueTracks(added.map(playId));
	if (player.replaceQueue(insertTracks(player.queue.snapshot, added.map((track) => suggested(track, suggestion)))) && !suggestion) {
		player.announceQueue(added.length === 1 ? `Added ${added[0]!.title} to the queue.` : `Added ${added.length} songs to the queue.`, true);
	}
}

export async function enqueueNext(player: ReturnType<typeof getAppPlayer>, tracks: readonly CatalogueTrack[], asker?: AccountSession): Promise<void> {
	if (!await bindBrowserSession(player, asker)) return;
	const available = tracks.filter((track) => track.available);
	if (!available.length) return;
	player.queue.adoptCatalogueTracks(available.map(playId));
	const next = insertTracksNext(player.queue.snapshot, available.map(queuedTrack));
	if (next === player.queue.snapshot) return void player.announceQueue('Already next in the queue.', true);
	if (player.replaceQueue(next)) {
		player.announceQueue(available.length === 1 ? `${available[0]!.title} will play next.` : `${available.length} songs will play next.`, true);
	}
}

export function creditFields(track: CatalogueTrack) {
	const mbid = track.artists?.[0]?.mbid ?? track.artist_mbid;
	return {
		artist: track.artist_credit ?? track.artist,
		...(track.artists && track.artists.length > 1 && { credits: track.artists }),
		...(mbid && { artistMbid: mbid, artistHref: `/artist/${mbid}` })
	};
}

export function queuedTrack(track: CatalogueTrack): Track {
	const art = track.art_url;
	const row = creditFields(track);
	return {
		id: playId(track), recordingMbid: track.mbid, title: track.title, artist: row.artist ?? '', streamUrl: '',
		...(track.release ? { album: track.release } : {}), ...(art ? { artworkUrl: art } : {}),
		...(row.artistMbid ? { artistMbid: row.artistMbid } : {}),
		...(row.credits ? { artistName: row.credits[0]!.name } : {}),
		...(track.duration_ms ? { durationMs: track.duration_ms } : {})
	};
}

const suggested = (track: CatalogueTrack, suggestion?: Suggestion): Track => ({ ...queuedTrack(track), ...(suggestion ? { suggestion } : {}) });

export function span(ms: number) {
	const minutes = Math.max(1, Math.round(ms / 60000));
	return minutes < 60 ? `${minutes} min` : `${Math.floor(minutes / 60)} hr${minutes % 60 ? ` ${minutes % 60} min` : ''}`;
}

export function shuffled<T>(rows: readonly T[]) {
	const order = [...rows];
	for (let i = order.length - 1; i > 0; i--) {
		const j = Math.floor(Math.random() * (i + 1));
		[order[i], order[j]] = [order[j]!, order[i]!];
	}
	return order;
}
