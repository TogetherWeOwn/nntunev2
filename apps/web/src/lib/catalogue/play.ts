import { holdOwner } from '../api/client.js';
import { captureAuthFence, currentListener, type AccountSession, type Listener } from '../auth-fence.js';
import { latest } from '../latest.js';
import { readSessionBinding } from '../library/session-verification.js';
import type { getAppPlayer } from '../player/appPlayerContext.js';
import { insertTracks, insertTracksNext, type Suggestion, type Track } from '../player/queue.js';
import { hidden } from '../settings/hidden.svelte.js';
import { pushToast } from '../shell/toasts.js';
import { type CatalogueTrack } from './client.js';
import type { PlayId } from './ids.js';

/** The API leaves `track_id` out when it plays a song by its recording. */
export const playId = (track: CatalogueTrack): PlayId => track.track_id ?? (track.mbid as string);

type Player = ReturnType<typeof getAppPlayer>;

/** The listener at this moment. Read it at the press, before anything waits. */
export const pressedBy = currentListener;

/** A listener who has gone is told nothing. */
function refuse(asker?: AccountSession, quiet = false): false {
	if (asker?.isCurrent() && !quiet) pushToast('We couldn’t do that. Try again.');
	return false;
}

/** False once the listener who pressed has gone. A press made while someone signed in is nobody's, so whoever is there now is told to press again. */
export async function stays(presser: Pick<Listener, 'isCurrent' | 'interrupted'>, quiet = false): Promise<boolean> {
	const interrupted = await presser.interrupted;
	if (presser.isCurrent()) return true;
	if (interrupted && !quiet) {
		// A page that finds out about a switch takes back what it has said, so it finds out first.
		await captureAuthFence();
		pushToast('We couldn’t do that. Try again.');
	}
	return false;
}

/** False if the listener who pressed has gone by the time the session is ready or, for an `asker`, if the browser cannot tell. */
async function bindBrowserSession(player: Player, asker?: AccountSession, quiet?: boolean): Promise<boolean> {
	const presser = asker ?? pressedBy(), needed = player.needsBrowserSession;
	// During a sign-in there is no session yet, and afterwards it is someone else's.
	if (!asker && !await stays(presser, quiet)) return false;
	const owner = asker ?? (needed ? await captureAuthFence() : undefined);
	const binding = needed && owner && await readSessionBinding(owner.signal, owner).catch(() => null);
	// Looked at last, because the answer can be about someone who signed in since the press.
	const held = owner && await holdOwner(owner, () => { if (binding && presser.isCurrent()) player.bindBrowserPlayback(owner, binding); }, 0);
	return asker && !held ? refuse(asker, quiet) : presser.isCurrent();
}

/** `asker` is the session that loaded the songs, when the page knows it. */
const mayQueue = (player: Player, ids: readonly PlayId[], asker?: AccountSession, quiet?: boolean) => !player.needsAdmission || player.admitSongs(asker, ids) || refuse(asker, quiet);

export const isHiddenTrack = (track: CatalogueTrack) => hidden.isBlocked({ recordingMbid: track.mbid, artistMbid: track.artist_mbid });

/** The first song that plays and is not hidden. When all of them are hidden, the first that plays. */
const firstOpen = (tracks: readonly CatalogueTrack[]) =>
	tracks.find((track) => track.available && !isHiddenTrack(track)) ?? tracks.find((track) => track.available);

/** Every play takes a turn, so one that waited can tell when the member has chosen something else since. */
export const claimPlay = latest();

/** A hidden list that is slow or down holds up Play for this long at most. */
const HIDDEN_WAIT_MS = 2_000;

/** For Play and Shuffle: queue `tracks` and start on the first one the member has not hidden. */
export async function playAll(player: ReturnType<typeof getAppPlayer>, tracks: readonly CatalogueTrack[], suggestions?: ReadonlyMap<string, Suggestion>, asker?: AccountSession): Promise<void> {
	if (!tracks.some((track) => track.available)) return;
	const presser = asker ?? pressedBy(), isLatest = claimPlay();
	let timer: ReturnType<typeof setTimeout> | undefined;
	await Promise.race([hidden.load(), new Promise((resolve) => { timer = setTimeout(resolve, HIDDEN_WAIT_MS); })]);
	clearTimeout(timer);
	if (!isLatest() || !await stays(presser)) return;
	await playTracks(player, tracks, firstOpen(tracks), suggestions, asker);
}

/** Queue `tracks` and start `chosen`, the song a member picked, even a hidden one. A song that `tracks` can't play starts nothing. Play and Shuffle use `playAll`. */
export async function playTracks(player: ReturnType<typeof getAppPlayer>, tracks: readonly CatalogueTrack[], chosen: CatalogueTrack | undefined, suggestions?: ReadonlyMap<string, Suggestion>, asker?: AccountSession): Promise<void> {
	const playable = tracks.filter((track) => track.available);
	if (!chosen?.available || !playable.some((track) => playId(track) === playId(chosen))) return;
	const isLatest = claimPlay();
	if (!await bindBrowserSession(player, asker)) return;
	if (!isLatest()) return;
	await playQueue(player, playable.map((track) => suggested(track, suggestions?.get(track.mbid))), playId(chosen), asker);
}

export async function playQueue(player: ReturnType<typeof getAppPlayer>, playable: readonly Track[], startId: PlayId, asker?: AccountSession): Promise<void> {
	if (!mayQueue(player, playable.map((track) => track.id), asker)) return;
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

export async function enqueueTracks(player: ReturnType<typeof getAppPlayer>, tracks: readonly CatalogueTrack[], suggestion?: Suggestion, asker?: AccountSession): Promise<void> {
	if (!await bindBrowserSession(player, asker, !!suggestion) || !mayQueue(player, tracks.map(playId), asker, !!suggestion)) return;
	const queued = new Set(player.queue.snapshot.tracks.map((track) => track.id));
	const added = tracks.filter((track) => track.available && !queued.has(playId(track)));
	if (!added.length) return suggestion ? undefined : void player.announceQueue('Already in the queue.', true);
	player.queue.adoptCatalogueTracks(added.map(playId));
	if (player.replaceQueue(insertTracks(player.queue.snapshot, added.map((track) => suggested(track, suggestion)))) && !suggestion) {
		player.announceQueue(added.length === 1 ? `Added ${added[0]!.title} to the queue.` : `Added ${added.length} songs to the queue.`, true);
	}
}

export async function enqueueNext(player: ReturnType<typeof getAppPlayer>, tracks: readonly CatalogueTrack[], asker?: AccountSession): Promise<void> {
	if (!await bindBrowserSession(player, asker) || !mayQueue(player, tracks.map(playId), asker)) return;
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
