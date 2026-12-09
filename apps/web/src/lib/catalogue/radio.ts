import type { Suggestion } from '../player/queue.js';
import { memberPlaylists } from '../library/member-playlists.svelte.js';
import { pushToast } from '../shell/toasts.js';
import type { AppPlayer } from '../player/appPlayerContext.js';
import { isMbid, obj, parseTracks, type CatalogueTrack } from './client.js';
import { enqueueTracks, playTracks, shuffled } from './play.js';

export type RadioSeed = { kind: 'track' | 'artist' | 'album'; mbid: string };

/** The most seeds `GET /v1/radio` takes. */
const MAX_SEEDS = 10;
const RADIO_LENGTH = 50;
/** The most songs `GET /v1/radio` answers with. */
const MAX_LIMIT = 100;
/** Smart Shuffle puts one suggestion after every this many songs of the playlist. */
const SMART_SHUFFLE_EVERY = 3;

/** Up to ten of the recordings, picked at random so a long playlist is not represented by its first songs. */
export const trackSeeds = (mbids: readonly string[]): RadioSeed[] =>
	shuffled([...new Set(mbids)].filter(isMbid)).slice(0, MAX_SEEDS).map((mbid) => ({ kind: 'track', mbid }));

/** Playable songs that sound like the seeds. Throws when the API refuses. */
export async function readRadio(seeds: readonly RadioSeed[], limit = RADIO_LENGTH, signal?: AbortSignal): Promise<CatalogueTrack[]> {
	const seed = seeds.slice(0, MAX_SEEDS).map(({ kind, mbid }) => `${kind}:${mbid}`).join(',');
	const api = await memberPlaylists.client();
	const body = obj(await api.get(`/v1/radio?${new URLSearchParams({ seed, limit: String(limit) })}`, undefined, signal));
	return parseTracks(body?.items).filter((track) => track.available);
}

/** Replaces what plays with a radio for the seeds, starting with its first song. */
export async function startRadio(player: AppPlayer, seeds: readonly RadioSeed[], name: string): Promise<void> {
	if (!seeds.length) return void pushToast('There is nothing to start a radio from.');
	player.announceQueue(`Starting ${name} radio.`, true);
	try {
		const songs = await readRadio(seeds);
		if (!songs.length) return void pushToast(`We have no songs like ${name} to play yet.`);
		await playTracks(player, songs, 0);
	} catch {
		pushToast(`We couldn’t start ${name} radio. Try again.`);
	}
}

/** The songs in a random order with a radio song after every few of them. */
export function weave(songs: readonly CatalogueTrack[], suggestions: readonly CatalogueTrack[]): CatalogueTrack[] {
	const known = new Set(songs.map((song) => song.mbid));
	const fresh = suggestions.filter((song) => !known.has(song.mbid));
	return shuffled(songs).flatMap((song, index) => (index % SMART_SHUFFLE_EVERY === SMART_SHUFFLE_EVERY - 1 && fresh.length ? [song, fresh.shift()!] : [song]));
}

/** Shuffles `songs` and plays them with radio suggestions woven in, each marked in the queue. */
export async function smartShuffle(player: AppPlayer, songs: readonly CatalogueTrack[]): Promise<void> {
	const playable = songs.filter((song) => song.available);
	if (!playable.length) return;
	let suggestions: CatalogueTrack[] = [];
	try {
		suggestions = await readRadio(trackSeeds(playable.map((song) => song.mbid)), Math.min(MAX_LIMIT, Math.ceil(playable.length / SMART_SHUFFLE_EVERY) + 2));
	} catch {
		pushToast('We couldn’t add suggestions, so this is a plain shuffle.');
	}
	const mixed = weave(playable, suggestions);
	const added = new Set(playable.map((song) => song.mbid));
	const marks = new Map<string, Suggestion>(mixed.filter((song) => !added.has(song.mbid)).map((song) => [song.mbid, 'smart-shuffle']));
	await playTracks(player, mixed, 0, marks);
}

/** Autoplay: queues radio songs after the last one, marked as autoplay. A failure leaves the queue as it is. */
export async function continueWithRadio(player: AppPlayer, recordings: readonly string[], lastId: string): Promise<void> {
	try {
		const songs = await readRadio(recordings.map((mbid) => ({ kind: 'track', mbid })));
		// The member may have started something else while this loaded.
		if (player.queue.snapshot.tracks.at(-1)?.id === lastId) await enqueueTracks(player, songs, 'autoplay');
	} catch {
		// The music just ends, as it did before Autoplay.
	}
}

const ENHANCE_ADDS = 10;

/** Enhance: puts radio songs into the playlist, one after every second song, and offers Undo. */
export async function enhancePlaylist(id: string): Promise<void> {
	const before = memberPlaylists.tracksOf(id) ?? [];
	if (!before.length) return void pushToast('Add a few songs first, then Enhance can suggest more.');
	try {
		const have = new Set(before);
		const found = await readRadio(trackSeeds(before), ENHANCE_ADDS * 3);
		const songs = [...new Map(found.map((song) => [song.mbid, song])).values()].filter((song) => !have.has(song.mbid)).slice(0, ENHANCE_ADDS);
		if (!songs.length) return void pushToast('We have no new songs to suggest for this playlist yet.');
		const added = songs.map((song) => song.mbid);
		if (!(await memberPlaylists.add(id, added))) return;
		const fresh = [...added];
		const order = before.flatMap((mbid, index) => (index % 2 === 1 && fresh.length ? [mbid, fresh.shift()!] : [mbid]));
		await memberPlaylists.reorderTracks(id, [...order, ...fresh]);
		pushToast(`Enhanced with ${added.length} ${added.length === 1 ? 'song' : 'songs'}.`, {
			action: { label: 'Undo', run: () => void Promise.all(added.map((mbid) => memberPlaylists.removeTrack(id, mbid))) }
		});
	} catch {
		pushToast('We couldn’t enhance this playlist. Try again.');
	}
}
