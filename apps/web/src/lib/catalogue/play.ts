import { latest } from '../latest.js';
import { readSessionBinding } from '../library/session-verification.js';
import { deriveOwned, ownerOf, ownerOfItem, type ListenerOwner, type Owned } from '../listener/ownership.js';
import type { getAppPlayer } from '../player/appPlayerContext.js';
import { appendTracks, insertTracks, insertTracksNext, markTrackIdentity, type QueueState, type Suggestion, type Track } from '../player/queue.js';
import { hidden, hiddenFor } from '../settings/hidden.svelte.js';
import { type CatalogueTrack } from './client.js';
import type { PickedId, PlayId } from './ids.js';

export type OwnedTrack = Owned<CatalogueTrack>;

/** The API leaves `track_id` out when it plays a song by its recording. */
export const playId = (track: CatalogueTrack): PlayId => track.track_id ?? (track.mbid as string);

type Player = ReturnType<typeof getAppPlayer>;

export async function ensurePlaybackListener(player: Player, owner: ListenerOwner): Promise<boolean> {
	if (!owner.isCurrent()) return false;
	if (player.needsBrowserSession) {
		const binding = await readSessionBinding(owner.signal, owner.session).catch(() => null);
		if (binding && owner.isCurrent()) player.bindBrowserPlayback(owner.session, binding);
	}
	return owner.isCurrent();
}

export const mayQueue = (player: Player, ids: readonly PlayId[], owner: ListenerOwner) =>
	!player.needsAdmission || player.admitSongs(owner.session, ids);

export const isHiddenTrack = (track: CatalogueTrack) => {
	const owner = ownerOfItem(track);
	const list = owner ? hiddenFor(owner) : hidden;
	return list.isBlocked({ recordingMbid: track.mbid, artistMbid: track.artist_mbid });
};

/** The first song that plays and is not hidden. When all of them are hidden, the first that plays. */
const firstOpen = (owner: ListenerOwner, tracks: readonly OwnedTrack[]) => {
	const list = hiddenFor(owner);
	return tracks.find((track) => track.available && !list.isBlocked({ recordingMbid: track.mbid, artistMbid: track.artist_mbid }))
		?? tracks.find((track) => track.available);
};

/** Every play takes a turn, so one that waited can tell when the member has chosen something else since. */
export const claimPlay = latest();

/** A hidden list that is slow or down holds up Play for this long at most. */
const HIDDEN_WAIT_MS = 2_000;

export async function playCollection(player: Player, tracks: readonly OwnedTrack[], inCollection: boolean): Promise<void> {
	const owner = ownerOf(tracks);
	if (!owner || !owner.ensureCurrent()) return;
	if (inCollection) return player.media.playCurrent();
	return playAll(player, tracks);
}

/** For Play and Shuffle: queue `tracks` and start on the first one the member has not hidden. */
export async function playAll(player: Player, tracks: readonly OwnedTrack[], suggestions?: ReadonlyMap<string, Suggestion>): Promise<void> {
	const owner = ownerOf(tracks);
	if (!owner || !owner.ensureCurrent()) return;
	if (!tracks.some((track) => track.available)) return;
	const isLatest = claimPlay();
	let timer: ReturnType<typeof setTimeout> | undefined;
	await Promise.race([hiddenFor(owner).load(), new Promise((resolve) => { timer = setTimeout(resolve, HIDDEN_WAIT_MS); })]);
	clearTimeout(timer);
	if (!isLatest() || !owner.isCurrent()) return;
	await startOn(player, tracks, firstOpen(owner, tracks), suggestions);
}

/** Queue `tracks` and start `chosen`, the song a member picked, even a hidden one. A song that `tracks` can't play starts nothing. Play and Shuffle use `playAll`. */
export const playTracks = (player: Player, tracks: readonly OwnedTrack[], chosen: OwnedTrack | undefined, _picked: PickedId): Promise<void> =>
	startOn(player, tracks, chosen);

export const playSong = (player: Player, track: OwnedTrack): Promise<void> =>
	startOn(player, [track], track);

async function startOn(player: Player, tracks: readonly OwnedTrack[], chosen: OwnedTrack | undefined, suggestions?: ReadonlyMap<string, Suggestion>): Promise<void> {
	const owner = ownerOf(tracks);
	if (!owner || !owner.ensureCurrent()) return;
	if (!chosen || ownerOfItem(chosen) !== owner) return;
	const playable = tracks.filter((track) => track.available);
	if (!chosen.available || !playable.some((track) => playId(track) === playId(chosen))) return;
	const isLatest = claimPlay();
	if (!await ensurePlaybackListener(player, owner)) return;
	if (!isLatest()) return;
	await playQueue(player, playable.map((track) => deriveOwned(track, suggested(track, suggestions?.get(track.mbid)))), playId(chosen));
}

export async function playQueue(player: Player, playable: readonly Owned<Track>[], startId: PlayId): Promise<void> {
	const owner = ownerOf(playable);
	if (!owner || !owner.ensureCurrent() || !mayQueue(player, playable.map((track) => track.id), owner)) return;
	claimPlay();
	const { queue, media } = player;
	queue.adoptCatalogueTracks(playable.map((track) => track.id));
	const current = queue.snapshot;
	const chosen = new Set(playable.map((track) => track.id));
	const boundary = current.tracks.slice(current.currentIndex + 1).find((track) => !chosen.has(track.id));
	const base = insertTracks(current, playable, boundary?.id ?? null);
	const evidence = queue.sourceForQueuedPlay(startId);
	if (evidence) await media.playSelected(base, base.tracks.findIndex((track) => track.id === startId), evidence);
}

const commitEnriched = (player: Player, next: QueueState) =>
	typeof player.enrichQueue === 'function' ? player.enrichQueue(next) : player.replaceQueue(next);

export async function enqueueTracks(player: Player, tracks: readonly OwnedTrack[], suggestion?: Suggestion): Promise<void> {
	const owner = ownerOf(tracks);
	if (!owner || !owner.ensureCurrent()) return;
	if (!await ensurePlaybackListener(player, owner) || !mayQueue(player, tracks.map(playId), owner)) return;
	const available = tracks.filter((track) => track.available);
	if (!available.length) return suggestion ? undefined : void player.announceQueue('Already in the queue.', true);
	const before = player.queue.snapshot;
	const next = appendTracks(before, available.map((track) => suggested(track, suggestion)));
	const added = next.tracks.length - before.tracks.length;
	if (added > 0) player.queue.adoptCatalogueTracks(next.tracks.slice(before.tracks.length).map((track) => track.id));
	if (next !== before && !(added === 0 ? commitEnriched(player, next) : player.replaceQueue(next))) return;
	if (suggestion) return;
	if (added === 0) return void player.announceQueue('Already in the queue.', true);
	const firstAdded = next.tracks[before.tracks.length]!;
	player.announceQueue(added === 1 ? `Added ${firstAdded.title} to the queue.` : `Added ${added} songs to the queue.`, true);
}

export async function enqueueNext(player: Player, tracks: readonly OwnedTrack[]): Promise<void> {
	const owner = ownerOf(tracks);
	if (!owner || !owner.ensureCurrent()) return;
	if (!await ensurePlaybackListener(player, owner) || !mayQueue(player, tracks.map(playId), owner)) return;
	const available = tracks.filter((track) => track.available);
	if (!available.length) return;
	player.queue.adoptCatalogueTracks(available.map(playId));
	const before = player.queue.snapshot;
	const next = insertTracksNext(before, available.map(queuedTrack));
	if (next === before) return void player.announceQueue('Already next in the queue.', true);
	const reordered = next.tracks.length !== before.tracks.length || next.tracks.some((track, index) => track.id !== before.tracks[index]?.id);
	if (reordered ? player.replaceQueue(next) : commitEnriched(player, next)) {
		player.announceQueue(
			!reordered ? 'Already next in the queue.'
				: available.length === 1 ? `${available[0]!.title} will play next.` : `${available.length} songs will play next.`,
			true
		);
	}
}

export function creditFields(track: CatalogueTrack) {
	const mbid = track.artists?.[0]?.mbid ?? track.artist_mbid;
	return {
		artist: track.artist_credit ?? track.artist,
		...(track.artists && track.artists.length > 1 && { credits: track.artists }),
		...(track.artists?.length && { ownArtist: true as const }),
		...(mbid && { artistMbid: mbid, artistHref: `/artist/${mbid}` })
	};
}

export function queuedTrack(track: CatalogueTrack): Track {
	const art = track.art_url;
	const row = creditFields(track);
	const queued: Track = {
		id: playId(track), recordingMbid: track.mbid, title: track.title, artist: row.artist ?? '', streamUrl: '',
		...(track.release ? { album: track.release } : {}), ...(art ? { artworkUrl: art } : {}),
		...(row.artistMbid ? { artistMbid: row.artistMbid } : {}),
		...(row.credits ? { artistName: row.credits[0]!.name } : {}),
		...(track.duration_ms ? { durationMs: track.duration_ms } : {})
	};
	return row.artistMbid ? markTrackIdentity(queued) : queued;
}

const suggested = (track: CatalogueTrack, suggestion?: Suggestion): Track => {
	const queued = queuedTrack(track);
	if (!suggestion) return queued;
	const copy: Track = { ...queued, suggestion };
	return queued.artistMbid ? markTrackIdentity(copy) : copy;
};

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
