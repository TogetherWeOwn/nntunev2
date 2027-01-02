import type { Suggestion } from '../player/queue.js';
import { deriveOwned, ownerOf, type ListenerOwner, type Owned } from '../listener/ownership.js';
import { memberPlaylists as playlists } from '../library/member-playlists.svelte.js';
import { savedSongs } from '../library/playlist-rows.js';
import { preferences } from '../settings/preferences.svelte.js';
import { pushToast } from '../shell/toasts.js';
import { holdOwner } from '../api/client.js';
import { claimPlay } from '../latest.js';
import type { AppPlayer } from '../player/appPlayerContext.js';
import { isMbid, obj, parseTracks, type CatalogueTrack } from './client.js';
import type { RecordingId } from './ids.js';
import { enqueueTracks, playAll, shuffled, type OwnedTrack } from './play.js';

export type RadioSeed = { kind: 'track' | 'artist' | 'album'; mbid: string };
export type OwnedRadioSeed = Owned<RadioSeed>;

const MAX_SEEDS = 10;
const RADIO_LENGTH = 50;
const MAX_LIMIT = 100;
const SMART_SHUFFLE_EVERY = 3;

export const trackSeeds = (songs: readonly OwnedTrack[]): OwnedRadioSeed[] => {
	const seen = new Set<string>();
	const unique = songs.filter((song) => isMbid(song.mbid) && !seen.has(song.mbid) && !!seen.add(song.mbid));
	return shuffled(unique).slice(0, MAX_SEEDS).map((song) => deriveOwned(song, { kind: 'track' as const, mbid: song.mbid }));
};

const rawTrackSeeds = (mbids: readonly RecordingId[]): RadioSeed[] =>
	shuffled([...new Set(mbids)].filter(isMbid)).slice(0, MAX_SEEDS).map((mbid) => ({ kind: 'track', mbid }));

export async function readRadio(owner: ListenerOwner, seeds: readonly RadioSeed[], limit = RADIO_LENGTH, signal?: AbortSignal): Promise<OwnedTrack[]> {
	const seed = seeds.slice(0, MAX_SEEDS).map(({ kind, mbid }) => `${kind}:${mbid}`).join(',');
	const sent = await holdOwner(owner.session, () => owner.api.get(`/v1/radio?${new URLSearchParams({ seed, limit: String(limit) })}`, undefined, signal ?? owner.signal), 0);
	if (!sent) throw new Error('Account changed');
	const body = obj(await sent.reply);
	return owner.ownAll(parseTracks(body?.items).filter((track) => track.available && preferences.allows(track)));
}

export async function startRadio(player: AppPlayer, seeds: readonly OwnedRadioSeed[], name: string, current = claimPlay()): Promise<void> {
	const owner = ownerOf(seeds);
	if (!owner || !owner.ensureCurrent() || !current()) return;
	player.announceQueue(`Starting ${name} radio.`, true);
	let songs: OwnedTrack[];
	try {
		songs = await readRadio(owner, seeds);
	} catch {
		if (current() && owner.isCurrent()) pushToast(`We couldn’t start ${name} radio. Try again.`);
		return;
	}
	if (!current() || !owner.isCurrent()) return;
	if (!songs.length) return void pushToast(`We have no songs like ${name} to play yet.`);
	await playAll(player, songs, undefined, current);
}

export function weave<T extends CatalogueTrack>(songs: readonly T[], suggestions: readonly T[]): T[] {
	const known = new Set(songs.map((song) => song.mbid));
	const fresh = suggestions.filter((song) => !known.has(song.mbid));
	return shuffled(songs).flatMap((song, index) => (index % SMART_SHUFFLE_EVERY === SMART_SHUFFLE_EVERY - 1 && fresh.length ? [song, fresh.shift()!] : [song]));
}

export async function smartShuffle(player: AppPlayer, songs: readonly OwnedTrack[], current = claimPlay()): Promise<void> {
	const owner = ownerOf(songs);
	if (!owner || !owner.ensureCurrent() || !current()) return;
	const playable = songs.filter((song) => song.available);
	if (!playable.length) return;
	let suggestions: OwnedTrack[] = [];
	try {
		suggestions = await readRadio(owner, trackSeeds(playable), Math.min(MAX_LIMIT, Math.ceil(playable.length / SMART_SHUFFLE_EVERY) + 2));
	} catch {
		if (current() && owner.isCurrent()) pushToast('We couldn’t add suggestions, so this is a plain shuffle.');
	}
	if (!current() || !owner.isCurrent()) return;
	const mixed = weave(playable, suggestions);
	const added = new Set(playable.map((song) => song.mbid));
	const marks = new Map<string, Suggestion>(mixed.filter((song) => !added.has(song.mbid)).map((song) => [song.mbid, 'smart-shuffle']));
	await playAll(player, mixed, marks, current);
}

export async function continueWithRadio(player: AppPlayer, owner: ListenerOwner, recordings: readonly string[], lastId: string): Promise<void> {
	if (!owner.isCurrent()) return;
	try {
		const songs = await readRadio(owner, recordings.map((mbid) => ({ kind: 'track', mbid })));
		if (owner.isCurrent() && player.queue.snapshot.tracks.at(-1)?.id === lastId) await enqueueTracks(player, songs, 'autoplay');
	} catch {}
}

const ENHANCE_ADDS = 10;

export async function enhancePlaylist(owner: ListenerOwner, id: string): Promise<void> {
	if (!owner.ensureCurrent()) return;
	const before = playlists.tracksOf(id) ?? [];
	const positions = playlists.entriesOf(id)?.map(row => row.id) ?? before;
	if (!before.length) return void pushToast('Add a few songs first, then Enhance can suggest more.');
	try {
		const result = await playlists.enhanceTracks(id, async () => {
			const have = new Set(before);
			const found = await readRadio(owner, rawTrackSeeds(before), ENHANCE_ADDS * 3);
			return savedSongs(found.filter((song) => !have.has(song.mbid))).slice(0, ENHANCE_ADDS);
		}, owner.session);
		if (!result || !owner.isCurrent()) return;
		const { added, undo } = result;
		if (!added.length) return void pushToast('We have no new songs to suggest for this playlist yet.');
		const from = [...positions, ...added];
		let mixed = true;
		// If another device changed the playlist while Enhance was waiting, keep its order.
		if (playlists.entriesOf(id)?.map(row => row.id).join() === from.join()) {
			const fresh = [...added];
			const order = positions.flatMap((mbid, index) => (index % 2 === 1 && fresh.length ? [mbid, fresh.shift()!] : [mbid]));
			mixed = await playlists.reorderTracks(id, [...order, ...fresh], from);
		}
		if (!owner.isCurrent()) return;
		pushToast(`${mixed ? "Enhanced with" : "Added"} ${added.length} ${added.length === 1 ? 'song' : 'songs'}.`, {
			action: { label: 'Undo', run: () => { if (owner.ensureCurrent()) void undo(); } }
		});
	} catch {
		if (owner.isCurrent()) pushToast('We couldn’t enhance this playlist. Try again.');
	}
}
