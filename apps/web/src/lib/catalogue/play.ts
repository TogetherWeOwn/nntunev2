import { holdOwner } from '../api/client.js';
import { captureAuthFence, currentListener, type AccountSession, type Listener } from '../auth-fence.js';
import { readSessionBinding } from '../library/session-verification.js';
import type { getAppPlayer } from '../player/appPlayerContext.js';
import { claimPlay, type Claim } from '../latest.js';
import { appendTracks, currentTrack, insertTracks, markTrackIdentity, planTracksNext, type QueueState, type Suggestion, type Track } from '../player/queue.js';
import { hidden } from '../settings/hidden.svelte.js';
import { pushToast } from '../shell/toasts.js';
import { type CatalogueTrack } from './client.js';
import type { PickedId, PlayId } from './ids.js';

/** The API leaves `track_id` out when it plays a song by its recording. */
export const playId = (track: CatalogueTrack): PlayId => track.track_id ?? (track.mbid as string);

type Player = ReturnType<typeof getAppPlayer>;

/** The listener at this moment. Read it at the press, before anything waits. */
export const pressedBy = currentListener;

/** A listener who has gone is told nothing. */
export function refuse(asker?: AccountSession, quiet = false): false {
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
export async function bindBrowserSession(player: Player, asker?: AccountSession, quiet?: boolean): Promise<boolean> {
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

/** A hidden list that is slow or down holds up Play for this long at most. */
const HIDDEN_WAIT_MS = 2_000;
/** And so does a newer control, sent to another device, that has no answer yet. */
const CONTROL_WAIT_MS = 2_000;

/** `stays`, which says nothing any more once something newer was chosen. Ask `current` again after it. */
export const goesOn = async (current: () => boolean, presser: Listener): Promise<boolean> => current() && await stays(presser);

/** For an automatic start that waited: whether to go on. A control pressed since on another device decides it, so this waits for that control's answer. */
async function mayStart(claim: Claim, presser: Listener): Promise<boolean> {
	const answered = await claim.settled(CONTROL_WAIT_MS);
	if (!await goesOn(claim, presser) || !claim()) return false;
	if (!answered) pushToast('Your other device didn’t answer, so nothing started here. Try again.');
	return answered;
}

/**
 * For Play, Shuffle and radio: `start` the first of `songs` that is not hidden, or the first when all of them are. A list that did not load starts nothing.
 * `claim` is the turn of the press, when something else waited on it before this. A button for one song uses `playSong`.
 */
export async function startFirstOpen<T>(songs: readonly T[], isHidden: (song: T) => boolean, start: (song: T, claim: Claim) => Promise<void>, asker?: AccountSession, claim?: Claim): Promise<void> {
	const [first] = songs;
	if (first === undefined) return;
	const presser = asker ?? pressedBy(), isLatest = claim ?? claimPlay();
	const known = await hidden.known(HIDDEN_WAIT_MS);
	if (!await mayStart(isLatest, presser)) return;
	if (!known) return void pushToast(hidden.signedOut ? 'You’re signed out. Sign in to play.' : 'We couldn’t check your hidden songs, so nothing started. Try again.');
	await start(songs.find((song) => !isHidden(song)) ?? first, isLatest);
}

export async function resumeTrack(player: Player, asker?: AccountSession): Promise<void> {
	if (asker && !asker.isCurrent()) return;
	const isLatest = claimPlay();
	if (player.needsBrowserSession) {
		const { queue, media } = player;
		const entry = queue.entry(), choices = queue.choices, intent = media.playIntent;
		if (!await bindBrowserSession(player, asker)) return;
		// Adding songs can change the queue revision while leaving this entry selected.
		if (!isLatest() || !entry || entry !== queue.entry() || choices !== queue.choices || intent !== media.playIntent) return;
		if (player.needsBrowserSession) {
			pushToast('We couldn’t verify your playback session. Try Play again.');
			return;
		}
	}
	return player.media.playCurrent();
}

/** For Play and Shuffle: queue `tracks` and start on the first one the member has not hidden. */
export const playAll = (player: ReturnType<typeof getAppPlayer>, tracks: readonly CatalogueTrack[], suggestions?: ReadonlyMap<string, Suggestion>, asker?: AccountSession, claim?: Claim): Promise<void> =>
	startFirstOpen(tracks.filter((track) => track.available), isHiddenTrack, (chosen, turn) => startOn(player, tracks, chosen, suggestions, asker, turn), asker, claim);

/** Queue `tracks` and start `chosen`, the song a member picked, even a hidden one. A song that `tracks` can't play starts nothing. Play and Shuffle use `playAll`. */
export const playTracks = (player: ReturnType<typeof getAppPlayer>, tracks: readonly CatalogueTrack[], chosen: CatalogueTrack | undefined, _picked: PickedId, asker?: AccountSession): Promise<void> =>
	startOn(player, tracks, chosen, undefined, asker);

/** For a button that names one song: starts it at once, even a hidden one. */
export const playSong = (player: ReturnType<typeof getAppPlayer>, track: CatalogueTrack, asker?: AccountSession): Promise<void> =>
	startOn(player, [track], track, undefined, asker);

/** `claim` is an automatic start's own turn. A pick takes a new one and waits for no other device. */
async function startOn(player: ReturnType<typeof getAppPlayer>, tracks: readonly CatalogueTrack[], chosen: CatalogueTrack | undefined, suggestions?: ReadonlyMap<string, Suggestion>, asker?: AccountSession, claim?: Claim): Promise<void> {
	const playable = tracks.filter((track) => track.available);
	if (!chosen?.available) return;
	// The row itself says which copy of a repeated song was picked.
	const same = playable.indexOf(chosen), start = same >= 0 ? same : playable.findIndex((track) => playId(track) === playId(chosen));
	if (start < 0) return;
	const isLatest = claim ?? claimPlay(), presser = asker ?? pressedBy();
	if (!await bindBrowserSession(player, asker)) return;
	if (claim && !await mayStart(claim, presser)) return;
	if (!isLatest()) return;
	await playQueue(player, playable.map((track) => suggested(track, suggestions?.get(track.mbid))), start, asker, isLatest);
}

/** Pair each source-list occurrence with the corresponding queue row at the press. */
function matchCopies(rows: readonly Track[], inList: readonly Track[]) {
	const places = new Map<PlayId, number[]>();
	for (let i = inList.length - 1; i >= 0; i--) {
		const id = inList[i]!.id, copies = places.get(id) ?? [];
		copies.push(i);
		places.set(id, copies);
	}
	return rows.map(({ id }) => places.get(id)?.pop());
}

/** Plays `playable` from position `start`; a song listed twice keeps both places. `claim` is the turn of the press, when it has taken one. */
export async function playQueue(player: ReturnType<typeof getAppPlayer>, playable: readonly Track[], start: number, asker?: AccountSession, claim?: Claim): Promise<void> {
	if (!mayQueue(player, playable.map((track) => track.id), asker)) return;
	if (!claim) claimPlay();
	const startId = playable[start]?.id;
	if (!startId) return;
	const { queue, media } = player;
	queue.adoptCatalogueTracks(playable.map((track) => track.id));
	const chosen = new Set(playable.map((track) => track.id));
	const from = queue.snapshot;
	const original = matchCopies(playable, from.tracks).map((at) =>
		at === undefined ? undefined : queue.entry({ ...from, currentIndex: at }));
	const into = (now: QueueState): QueueState | undefined => {
		// What the member has taken out of the queue since the press stays out.
		const left = new Set(now.tracks.map((_, currentIndex) => queue.entry({ ...now, currentIndex })));
		const stays = (_track: Track, index: number) => !original[index] || left.has(original[index]);
		if (!stays(playable[start]!, start)) return;
		const boundary = now.tracks.slice(now.currentIndex + 1).find((track) => !chosen.has(track.id));
		const retained = playable.filter(stays);
		const next = insertTracks(now, retained, boundary?.id ?? null);
		// A surviving or re-added copy can precede the inserted list without belonging to it.
		const first = next.tracks.findIndex((track) => track.id === retained[0]!.id);
		return { ...next, currentIndex: first + playable.slice(0, start).filter(stays).length };
	};
	const base = into(from), evidence = queue.sourceForQueuedPlay(startId);
	// A list that is in the queue already keeps the order that it has there by the time it starts.
	if (base && evidence) await media.playSelected(base, base.currentIndex, evidence, undefined, base.tracks === from.tracks ? undefined : into);
}

const commitEnriched = (player: Player, next: QueueState) =>
	typeof player.enrichQueue === 'function' ? player.enrichQueue(next) : player.replaceQueue(next);

export async function enqueueTracks(player: ReturnType<typeof getAppPlayer>, tracks: readonly CatalogueTrack[], suggestion?: Suggestion, asker?: AccountSession): Promise<void> {
	if (!await bindBrowserSession(player, asker, !!suggestion) || !mayQueue(player, tracks.map(playId), asker, !!suggestion)) return;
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

export async function enqueueNext(player: ReturnType<typeof getAppPlayer>, tracks: readonly CatalogueTrack[], asker?: AccountSession): Promise<void> {
	if (!await bindBrowserSession(player, asker) || !mayQueue(player, tracks.map(playId), asker)) return;
	const available = tracks.filter((track) => track.available);
	if (!available.length) return;
	player.queue.adoptCatalogueTracks(available.map(playId));
	const before = player.queue.snapshot, playing = currentTrack(before)?.id;
	const { queue: next, positions } = planTracksNext(before, available.map(queuedTrack));
	const reordered = next.tracks.length !== before.tracks.length || next.tracks.some((track, index) => track.id !== before.tracks[index]?.id);
	// The song that plays stays where it is, but every copy of it can learn its artist from this row.
	if (reordered) {
		if (!player.replaceQueue(next, (at) => positions[at])) return;
	} else if (next !== before && !commitEnriched(player, next)) return;
	const moved = available.filter((track) => playId(track) !== playing);
	if (!reordered || !moved.length) return void player.announceQueue('Already next in the queue.', true);
	player.announceQueue(moved.length === 1 ? `${moved[0]!.title} will play next.` : `${moved.length} songs will play next.`, true);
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
