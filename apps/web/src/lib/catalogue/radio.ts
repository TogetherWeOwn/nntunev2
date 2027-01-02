import type { AccountSession, Listener } from '../auth-fence.js';
import type { Suggestion } from '../player/queue.js';
import { memberPlaylists } from '../library/member-playlists.svelte.js';
import { preferences } from '../settings/preferences.svelte.js';
import { pushToast } from '../shell/toasts.js';
import { asOwner } from '../api/client.js';
import type { AppPlayer } from '../player/appPlayerContext.js';
import { isMbid, obj, parseTracks, type CatalogueTrack } from './client.js';
import type { RecordingId } from './ids.js';
import { claimPlay } from '../latest.js';
import { enqueueTracks, goesOn, playAll, pressedBy, shuffled } from './play.js';

export type RadioSeed = { kind: 'track' | 'artist' | 'album'; mbid: string };

const MAX_SEEDS = 10;
const RADIO_LENGTH = 50;
const MAX_LIMIT = 100;
const SMART_SHUFFLE_EVERY = 3;

export const trackSeeds = (mbids: readonly RecordingId[]): RadioSeed[] =>
	shuffled([...new Set(mbids)].filter(isMbid)).slice(0, MAX_SEEDS).map((mbid) => ({ kind: 'track', mbid }));

export async function readRadio(seeds: readonly RadioSeed[], limit = RADIO_LENGTH, signal?: AbortSignal, asker?: AccountSession): Promise<CatalogueTrack[]> {
	const seed = seeds.slice(0, MAX_SEEDS).map(({ kind, mbid }) => `${kind}:${mbid}`).join(',');
	const path = `/v1/radio?${new URLSearchParams({ seed, limit: String(limit) })}`;
	const body = obj(await (asker ? asOwner(asker, (api) => api.get(path, undefined, signal)) : (await memberPlaylists.client()).get(path, undefined, signal)));
	return parseTracks(body?.items).filter((track) => track.available && preferences.allows(track));
}

/** `asker` loaded the page's songs. `presser` pressed the button and `current` is that press's turn, both from before this file had loaded. */
export async function startRadio(player: AppPlayer, seeds: readonly RadioSeed[], name: string, asker?: AccountSession, presser: Listener = asker ?? pressedBy(), current = claimPlay()): Promise<void> {
	if (!current() || !presser.isCurrent()) return void await goesOn(current, presser);
	if (!seeds.length) return void pushToast('There is nothing to start a radio from.');
	player.announceQueue(`Starting ${name} radio.`, true);
	let songs: CatalogueTrack[];
	try {
		songs = await readRadio(seeds, undefined, undefined, asker);
	} catch {
		if (await goesOn(current, presser) && current()) pushToast(`We couldn’t start ${name} radio. Try again.`);
		return;
	}
	if (!await goesOn(current, presser) || !current()) return;
	if (!songs.length) return void pushToast(`We have no songs like ${name} to play yet.`);
	await playAll(player, songs, undefined, asker, current);
}

export function weave(songs: readonly CatalogueTrack[], suggestions: readonly CatalogueTrack[]): CatalogueTrack[] {
	const known = new Set(songs.map((song) => song.mbid));
	const fresh = suggestions.filter((song) => !known.has(song.mbid));
	return shuffled(songs).flatMap((song, index) => (index % SMART_SHUFFLE_EVERY === SMART_SHUFFLE_EVERY - 1 && fresh.length ? [song, fresh.shift()!] : [song]));
}

export async function smartShuffle(player: AppPlayer, songs: readonly CatalogueTrack[], asker?: AccountSession, presser: Listener = asker ?? pressedBy(), current = claimPlay()): Promise<void> {
	if (!current() || !presser.isCurrent()) return void await goesOn(current, presser);
	const playable = songs.filter((song) => song.available);
	if (!playable.length) return;
	let suggestions: CatalogueTrack[] = [];
	try {
		suggestions = await readRadio(trackSeeds(playable.map((song) => song.mbid)), Math.min(MAX_LIMIT, Math.ceil(playable.length / SMART_SHUFFLE_EVERY) + 2));
	} catch {
		if (await goesOn(current, presser) && current()) pushToast('We couldn’t add suggestions, so this is a plain shuffle.');
	}
	if (!await goesOn(current, presser) || !current()) return;
	const mixed = weave(playable, suggestions);
	const added = new Set(playable.map((song) => song.mbid));
	const marks = new Map<string, Suggestion>(mixed.filter((song) => !added.has(song.mbid)).map((song) => [song.mbid, 'smart-shuffle']));
	await playAll(player, mixed, marks, asker, current);
}

export async function continueWithRadio(player: AppPlayer, recordings: readonly string[], lastId: string, asker?: AccountSession): Promise<void> {
	if (asker?.isCurrent() === false) return;
	try {
		const songs = await readRadio(recordings.map((mbid) => ({ kind: 'track', mbid })));
		if (player.queue.snapshot.tracks.at(-1)?.id === lastId) await enqueueTracks(player, songs, 'autoplay', asker);
	} catch {}
}

const ENHANCE_ADDS = 10;

export async function enhancePlaylist(id: string, session: AccountSession | undefined): Promise<void> {
	if (!session?.isCurrent()) return;
	const before = memberPlaylists.tracksOf(id) ?? [];
	if (!before.length) return void pushToast('Add a few songs first, then Enhance can suggest more.');
	try {
		const result = await memberPlaylists.enhanceTracks(id, async () => {
			const have = new Set(before);
			const found = await readRadio(trackSeeds(before), ENHANCE_ADDS * 3);
			return [...new Set(found.map((song) => song.mbid))].filter((mbid) => !have.has(mbid)).slice(0, ENHANCE_ADDS);
		});
		if (!result || !session.isCurrent()) return;
		const { added, undo } = result;
		if (!added.length) return void pushToast('We have no new songs to suggest for this playlist yet.');
		const from = [...before, ...added];
		// If another device changed the playlist while Enhance was waiting, keep its order.
		if (memberPlaylists.tracksOf(id)?.join() === from.join()) {
			const fresh = [...added];
			const order = before.flatMap((mbid, index) => (index % 2 === 1 && fresh.length ? [mbid, fresh.shift()!] : [mbid]));
			await memberPlaylists.reorderTracks(id, [...order, ...fresh], from);
		}
		if (!session.isCurrent()) return;
		pushToast(`Enhanced with ${added.length} ${added.length === 1 ? 'song' : 'songs'}.`, {
			action: { label: 'Undo', run: () => void (session.isCurrent() && undo()) }
		});
	} catch {
		if (session.isCurrent()) pushToast('We couldn’t enhance this playlist. Try again.');
	}
}
