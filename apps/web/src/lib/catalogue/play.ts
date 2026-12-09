import { captureAuthFence } from '../auth-fence.js';
import { readSessionBinding } from '../library/session-verification.js';
import type { getAppPlayer } from '../player/appPlayerContext.js';
import { insertTracks, insertTracksNext, type Suggestion, type Track } from '../player/queue.js';
import { hidden } from '../settings/hidden.svelte.js';
import { type CatalogueTrack } from './client.js';

/** The id the player queues and plays: the Library's track id when the API gave one. */
export const playId = (track: CatalogueTrack) => track.track_id ?? track.mbid;

/** Only the Library page binds the account for browser play; a catalogue page opened first must do it itself. */
async function bindBrowserSession(player: ReturnType<typeof getAppPlayer>): Promise<void> {
	if (!player.needsBrowserSession) return;
	const owner = await captureAuthFence();
	const binding = owner && await readSessionBinding(owner.signal, owner).catch(() => null);
	if (owner && binding) player.bindBrowserPlayback(owner, binding);
}

/** True for a song the member hid or whose artist they blocked. */
export const isHiddenTrack = (track: CatalogueTrack) => hidden.isBlocked({ recordingMbid: track.mbid, artistMbid: track.artist_mbid });

/** Where Play on a collection starts: its first playable song that is not hidden, else its first playable song. */
export function firstPlayIndex(tracks: readonly CatalogueTrack[]): number {
	const open = tracks.findIndex((track) => track.available && !isHiddenTrack(track));
	return open >= 0 ? open : tracks.findIndex((track) => track.available);
}

let latestPlay = 0;

/** Queues the available tracks like a Library "play" does and starts the one at `startIndex`. */
export async function playTracks(player: ReturnType<typeof getAppPlayer>, tracks: readonly CatalogueTrack[], startIndex: number, suggestions?: ReadonlyMap<string, Suggestion>): Promise<void> {
	const start = tracks[startIndex];
	if (!start?.available) return;
	const intent = ++latestPlay;
	await bindBrowserSession(player);
	// A later click may have started while this one waited for the session.
	if (intent !== latestPlay) return;
	await playQueue(player, tracks.filter((track) => track.available).map((track) => suggested(track, suggestions?.get(track.mbid))), playId(start));
}

/** Queues these tracks after the current one and plays `startId`. */
export async function playQueue(player: ReturnType<typeof getAppPlayer>, playable: readonly Track[], startId: string): Promise<void> {
	// Supersedes a catalogue play still waiting for its session.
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

/** Adds the available tracks that are not queued yet to the end of the queue, without changing what plays. */
export async function enqueueTracks(player: ReturnType<typeof getAppPlayer>, tracks: readonly CatalogueTrack[], suggestion?: Suggestion): Promise<void> {
	await bindBrowserSession(player);
	const queued = new Set(player.queue.snapshot.tracks.map((track) => track.id));
	const added = tracks.filter((track) => track.available && !queued.has(playId(track)));
	if (!added.length) return suggestion ? undefined : void player.announceQueue('Already in the queue.', true);
	player.queue.adoptCatalogueTracks(added.map(playId));
	if (player.replaceQueue(insertTracks(player.queue.snapshot, added.map((track) => suggested(track, suggestion)))) && !suggestion) {
		player.announceQueue(added.length === 1 ? `Added ${added[0]!.title} to the queue.` : `Added ${added.length} songs to the queue.`, true);
	}
}

/** Puts the available tracks right after the one playing, so they play next. */
export async function enqueueNext(player: ReturnType<typeof getAppPlayer>, tracks: readonly CatalogueTrack[]): Promise<void> {
	await bindBrowserSession(player);
	const available = tracks.filter((track) => track.available);
	if (!available.length) return;
	player.queue.adoptCatalogueTracks(available.map(playId));
	const next = insertTracksNext(player.queue.snapshot, available.map(queuedTrack));
	if (next === player.queue.snapshot) return void player.announceQueue('Already next in the queue.', true);
	if (player.replaceQueue(next)) {
		player.announceQueue(available.length === 1 ? `${available[0]!.title} will play next.` : `${available.length} songs will play next.`, true);
	}
}

/** The artist fields of a table row: the whole credit to read, and the first credited artist to link and block. */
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
