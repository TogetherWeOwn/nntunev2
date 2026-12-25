import { captureAuthFence, currentListener, type AccountSession, type Listener } from '../auth-fence.js';
import { readSessionBinding } from '../library/session-verification.js';
import type { getAppPlayer } from '../player/appPlayerContext.js';
import { attempt, claimPlay, type Claim } from '../latest.js';
import { insertTracks, insertTracksNext, type Suggestion, type Track } from '../player/queue.js';
import { hidden } from '../settings/hidden.svelte.js';
import { pushToast } from '../shell/toasts.js';
import { type CatalogueTrack } from './client.js';
import type { PickedId, PlayId } from './ids.js';

/** The API leaves `track_id` out when it plays a song by its recording. */
export const playId = (track: CatalogueTrack): PlayId => track.track_id ?? (track.mbid as string);

type Player = ReturnType<typeof getAppPlayer>;

/** The listener at this moment. Read it at the press, before anything waits. */
export const pressedBy = currentListener;

/** False if the listener who pressed has gone by the time the session is ready. */
async function bindBrowserSession(player: Player, asker?: AccountSession): Promise<boolean> {
	const presser = asker ?? pressedBy();
	if (player.needsBrowserSession) {
		const owner = asker ?? await captureAuthFence();
		const binding = owner && await readSessionBinding(owner.signal, owner).catch(() => null);
		if (owner && binding && presser.isCurrent()) player.bindBrowserPlayback(owner, binding);
	}
	return presser.isCurrent();
}

/** `asker` is the session that loaded the songs, when the page knows it. */
const mayQueue = (player: Player, ids: readonly PlayId[], asker?: AccountSession) => !player.needsAdmission || player.admitSongs(asker, ids);

export const isHiddenTrack = (track: CatalogueTrack) => hidden.isBlocked({ recordingMbid: track.mbid, artistMbid: track.artist_mbid });

/** A hidden list that is slow or down holds up Play for this long at most. */
const HIDDEN_WAIT_MS = 2_000;
/** And so does a newer control, sent to another device, that has no answer yet. */
const CONTROL_WAIT_MS = 2_000;

/** For an automatic start that waited: whether to go on. A control pressed since on another device decides it, so this waits for that control's answer. */
async function mayStart(claim: Claim, presser: Listener): Promise<boolean> {
	const answered = await claim.settled(CONTROL_WAIT_MS);
	if (!claim() || !presser.isCurrent()) return false;
	if (!answered) pushToast('Your other device didn’t answer, so nothing started here. Try again.');
	return answered;
}

/**
 * For Play, Shuffle and radio: `start` the first of `songs` that is not hidden, or the first when all of them are. A list that did not load starts nothing.
 * `claim` is the turn of the press, when something else waited on it before this. A button for one song uses `playSong`.
 */
export const startFirstOpen = <T>(...press: Parameters<typeof firstOpen<T>>): Promise<void> => attempt(firstOpen(...press));

async function firstOpen<T>(songs: readonly T[], isHidden: (song: T) => boolean, start: (song: T, claim: Claim) => Promise<void>, asker?: AccountSession, claim?: Claim): Promise<void> {
	const [first] = songs;
	if (first === undefined) return;
	const presser = asker ?? pressedBy(), isLatest = claim ?? claimPlay();
	const known = await hidden.known(HIDDEN_WAIT_MS);
	if (!await mayStart(isLatest, presser)) return;
	if (!known) return void pushToast(hidden.signedOut ? 'You’re signed out. Sign in to play.' : 'We couldn’t check your hidden songs, so nothing started. Try again.');
	await start(songs.find((song) => !isHidden(song)) ?? first, isLatest);
}

/** For Play and Shuffle: queue `tracks` and start on the first one the member has not hidden. */
export const playAll = (player: ReturnType<typeof getAppPlayer>, tracks: readonly CatalogueTrack[], suggestions?: ReadonlyMap<string, Suggestion>, asker?: AccountSession, claim?: Claim): Promise<void> =>
	startFirstOpen(tracks.filter((track) => track.available), isHiddenTrack, (chosen, turn) => startOn(player, tracks, chosen, suggestions, asker, turn), asker, claim);

/** Queue `tracks` and start `chosen`, the song a member picked, even a hidden one. A song that `tracks` can't play starts nothing. Play and Shuffle use `playAll`. */
export const playTracks = (player: ReturnType<typeof getAppPlayer>, tracks: readonly CatalogueTrack[], chosen: CatalogueTrack | undefined, _picked: PickedId, asker?: AccountSession): Promise<void> =>
	attempt(startOn(player, tracks, chosen, undefined, asker));

/** For a button that names one song: starts it at once, even a hidden one. */
export const playSong = (player: ReturnType<typeof getAppPlayer>, track: CatalogueTrack, asker?: AccountSession): Promise<void> =>
	attempt(startOn(player, [track], track, undefined, asker));

/** `claim` is an automatic start's own turn. A pick takes a new one and waits for no other device. */
async function startOn(player: ReturnType<typeof getAppPlayer>, tracks: readonly CatalogueTrack[], chosen: CatalogueTrack | undefined, suggestions?: ReadonlyMap<string, Suggestion>, asker?: AccountSession, claim?: Claim): Promise<void> {
	const playable = tracks.filter((track) => track.available);
	if (!chosen?.available || !playable.some((track) => playId(track) === playId(chosen))) return;
	const isLatest = claim ?? claimPlay(), presser = asker ?? pressedBy();
	if (!await bindBrowserSession(player, asker)) return;
	if (claim && !await mayStart(claim, presser)) return;
	if (!isLatest()) return;
	await playQueue(player, playable.map((track) => suggested(track, suggestions?.get(track.mbid))), playId(chosen), asker, isLatest);
}

/** `claim` is the turn of the press, when it has taken one. */
export async function playQueue(player: ReturnType<typeof getAppPlayer>, playable: readonly Track[], startId: PlayId, asker?: AccountSession, claim?: Claim): Promise<void> {
	if (!mayQueue(player, playable.map((track) => track.id), asker)) return;
	if (!claim) claimPlay();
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
	if (!await bindBrowserSession(player, asker) || !mayQueue(player, tracks.map(playId), asker)) return;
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
