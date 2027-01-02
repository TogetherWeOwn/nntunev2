import { ownerOf, ownerOfItem, type ListenerOwner, type Owned } from '../listener/ownership.js';
export type OwnedTrack = Owned<CatalogueTrack>;
import { holdOwner } from '../api/client.js';
import { signingIn, type AccountSession } from '../auth-fence.js';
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

/** A listener who has gone is told nothing. */
export function refuse(asker?: AccountSession, quiet = false): false {
	if (asker?.isCurrent() && !quiet) pushToast('We couldn’t do that. Try again.');
	return false;
}

export async function bindBrowserSession(player: Player, owner: AccountSession, quiet = false): Promise<boolean> {
	if (!owner.isCurrent()) return false;
	const binding = player.needsBrowserSession && await readSessionBinding(owner.signal, owner).catch(() => null);
	const held = await holdOwner(owner, () => {
		if (binding && owner.isCurrent()) player.bindBrowserPlayback(owner, binding);
	}, 0);
	return held ? owner.isCurrent() : refuse(owner, quiet);
}

export const mayQueue = (player: Player, ids: readonly PlayId[], owner: AccountSession, quiet = false) =>
	!player.needsAdmission || player.admitSongs(owner, ids) || refuse(owner, quiet);

export const isHiddenTrack = (track: CatalogueTrack) => hidden.isBlocked({ recordingMbid: track.mbid, artistMbid: track.artist_mbid });

/** A hidden list that is slow or down holds up Play for this long at most. */
const HIDDEN_WAIT_MS = 2_000;
/** And so does a newer control, sent to another device, that has no answer yet. */
const CONTROL_WAIT_MS = 2_000;

/** For an automatic start that waited: whether to go on. A control pressed since on another device decides it, so this waits for that control's answer. */
async function mayStart(claim: Claim, presser: AccountSession): Promise<boolean> {
	const answered = await claim.settled(CONTROL_WAIT_MS);
	if (!presser.isCurrent() || !claim()) return false;
	if (!answered) pushToast('Your other device didn’t answer, so nothing started here. Try again.');
	return answered;
}

/**
 * For Play, Shuffle and radio: `start` the first of `songs` that is not hidden, or the first when all of them are. A list that did not load starts nothing.
 * `claim` is the turn of the press, when something else waited on it before this. A button for one song uses `playSong`.
 */
export async function startFirstOpen<T>(songs: readonly T[], isHidden: (song: T) => boolean, start: (song: T, claim: Claim) => Promise<void>, asker: AccountSession, claim?: Claim): Promise<void> {
	const [first] = songs;
	if (first === undefined) return;
	const isLatest = claim ?? claimPlay();
	// A press during an account change belongs to nobody, even if the hidden list was ready.
	const [interrupted, known] = await Promise.all([signingIn(), hidden.known(HIDDEN_WAIT_MS)]);
	if (interrupted) {
		if (isLatest()) refuse(asker);
		return;
	}
	if (!await mayStart(isLatest, asker)) return;
	if (!known) return void pushToast(hidden.signedOut ? 'You’re signed out. Sign in to play.' : 'We couldn’t check your hidden songs, so nothing started. Try again.');
	await start(songs.find((song) => !isHidden(song)) ?? first, isLatest);
}

export async function resumeTrack(player: Player, asker?: AccountSession): Promise<void> {
	if (asker && !asker.isCurrent()) return;
	const isLatest = claimPlay();
	if (player.needsBrowserSession) {
		const { queue, media } = player;
		const entry = queue.entry(), choices = queue.choices, intent = media.playIntent;
		if (!asker || !await bindBrowserSession(player, asker)) return;
		// Adding songs can change the queue revision while leaving this entry selected.
		if (!isLatest() || !entry || entry !== queue.entry() || choices !== queue.choices || intent !== media.playIntent) return;
		if (player.needsBrowserSession) {
			pushToast('We couldn’t verify your playback session. Try Play again.');
			return;
		}
	}
	return player.media.playCurrent();
}

export async function playCollection(player: Player, tracks: readonly OwnedTrack[], inCollection: boolean): Promise<void> {
	const owner = ownerOf(tracks);
	if (!owner?.ensureCurrent()) return;
	return inCollection ? resumeTrack(player, owner.session) : playAll(player, tracks);
}

export async function playAll(player: Player, tracks: readonly OwnedTrack[], suggestions?: ReadonlyMap<string, Suggestion>, claim?: Claim): Promise<void> {
	const owner = ownerOf(tracks);
	if (!owner?.ensureCurrent()) return;
	await startFirstOpen(tracks.filter((track) => track.available), isHiddenTrack,
		(chosen, turn) => startOn(player, tracks, chosen, suggestions, turn), owner.session, claim);
}

export const playTracks = (player: Player, tracks: readonly OwnedTrack[], chosen: OwnedTrack | undefined, _picked: PickedId): Promise<void> =>
	startOn(player, tracks, chosen);

export const playSong = (player: Player, track: OwnedTrack): Promise<void> =>
	startOn(player, [track], track);

async function startOn(player: Player, tracks: readonly OwnedTrack[], chosen: OwnedTrack | undefined, suggestions?: ReadonlyMap<string, Suggestion>, claim?: Claim): Promise<void> {
	const owner = ownerOf(tracks);
	if (!owner?.ensureCurrent() || ownerOfItem(chosen) !== owner) return;
	const playable = tracks.filter((track) => track.available);
	if (!chosen?.available) return;
	// The row itself says which copy of a repeated song was picked.
	const same = playable.indexOf(chosen), start = same >= 0 ? same : playable.findIndex((track) => playId(track) === playId(chosen));
	if (start < 0) return;
	const isLatest = claim ?? claimPlay(), presser = owner.session;
	if (!await bindBrowserSession(player, presser)) return;
	if (claim && !await mayStart(claim, presser)) return;
	if (!isLatest()) return;
	await playQueue(player, playable.map((track) => suggested(track, suggestions?.get(track.mbid))), start, owner, isLatest);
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
export async function playQueue(player: ReturnType<typeof getAppPlayer>, playable: readonly Track[], start: number, owner: ListenerOwner, claim?: Claim): Promise<void> {
	if (!owner.ensureCurrent() || !mayQueue(player, playable.map((track) => track.id), owner.session)) return;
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

export async function enqueueTracks(player: Player, tracks: readonly OwnedTrack[], suggestion?: Suggestion): Promise<void> {
	const owner = ownerOf(tracks);
	if (!owner?.ensureCurrent()) return;
	const asker = owner.session;
	if (!await bindBrowserSession(player, asker, !!suggestion) || !owner.isCurrent() || !mayQueue(player, tracks.map(playId), asker, !!suggestion)) return;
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
	if (!owner?.ensureCurrent()) return;
	const asker = owner.session;
	if (!await bindBrowserSession(player, asker) || !owner.isCurrent() || !mayQueue(player, tracks.map(playId), asker)) return;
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
