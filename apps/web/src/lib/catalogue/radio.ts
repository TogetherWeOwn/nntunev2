import type { AccountSession, Listener } from '../auth-fence.js';
import type { Suggestion } from '../player/queue.js';
import { memberPlaylists } from '../library/member-playlists.svelte.js';
import { savedSongs } from '../library/playlist-rows.js';
import { preferences } from '../settings/preferences.svelte.js';
import { pushToast } from '../shell/toasts.js';
import { asOwner } from '../api/client.js';
import type { AppPlayer } from '../player/appPlayerContext.js';
import { isMbid, obj, parseTracks, type CatalogueTrack } from './client.js';
import type { RecordingId } from './ids.js';
import { claimPlay, enqueueTracks, playAll, pressedBy, shuffled, stays } from './play.js';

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

/** `asker` loaded the page's songs. `presser` pressed the button, before this file had loaded. */
export async function startRadio(player: AppPlayer, seeds: readonly RadioSeed[], name: string, asker?: AccountSession, presser: Listener = asker ?? pressedBy()): Promise<void> {
	const gone = () => !presser.isCurrent();
	if (gone()) return void await stays(presser);
	if (!seeds.length) return void pushToast('There is nothing to start a radio from.');
	player.announceQueue(`Starting ${name} radio.`, true);
	const current = claimPlay();
	try {
		const songs = await readRadio(seeds, undefined, undefined, asker);
		if (!await stays(presser) || !current()) return;
		if (!songs.length) return void pushToast(`We have no songs like ${name} to play yet.`);
		await playAll(player, songs, undefined, asker);
	} catch {
		if (await stays(presser)) pushToast(`We couldn’t start ${name} radio. Try again.`);
	}
}

export function weave(songs: readonly CatalogueTrack[], suggestions: readonly CatalogueTrack[]): CatalogueTrack[] {
	const known = new Set(songs.map((song) => song.mbid));
	const fresh = suggestions.filter((song) => !known.has(song.mbid));
	return shuffled(songs).flatMap((song, index) => (index % SMART_SHUFFLE_EVERY === SMART_SHUFFLE_EVERY - 1 && fresh.length ? [song, fresh.shift()!] : [song]));
}

export async function smartShuffle(player: AppPlayer, songs: readonly CatalogueTrack[], presser: Listener = pressedBy()): Promise<void> {
	const gone = () => !presser.isCurrent();
	if (gone()) return void await stays(presser);
	const playable = songs.filter((song) => song.available);
	if (!playable.length) return;
	const current = claimPlay();
	let suggestions: CatalogueTrack[] = [];
	try {
		suggestions = await readRadio(trackSeeds(playable.map((song) => song.mbid)), Math.min(MAX_LIMIT, Math.ceil(playable.length / SMART_SHUFFLE_EVERY) + 2));
	} catch {
		if (!gone()) pushToast('We couldn’t add suggestions, so this is a plain shuffle.');
	}
	if (!await stays(presser) || !current()) return;
	const mixed = weave(playable, suggestions);
	const added = new Set(playable.map((song) => song.mbid));
	const marks = new Map<string, Suggestion>(mixed.filter((song) => !added.has(song.mbid)).map((song) => [song.mbid, 'smart-shuffle']));
	await playAll(player, mixed, marks);
}

export async function continueWithRadio(player: AppPlayer, recordings: readonly string[], lastId: string, asker?: AccountSession): Promise<void> {
	if (asker?.isCurrent() === false) return;
	try {
		const songs = await readRadio(recordings.map((mbid) => ({ kind: 'track', mbid })));
		if (player.queue.snapshot.tracks.at(-1)?.id === lastId) await enqueueTracks(player, songs, 'autoplay', asker);
	} catch {}
}

const ENHANCE_ADDS = 10;
/** The Enhance under way for each playlist. Until it ends, another press would add a second batch. */
const enhancing = new Map<string, AccountSession>();

export async function enhancePlaylist(id: string, session: AccountSession | undefined): Promise<void> {
	if (!session?.isCurrent()) return;
	const before = memberPlaylists.tracksOf(id) ?? [];
	if (!before.length) return void pushToast('Add a few songs first, then Enhance can suggest more.');
	if (enhancing.get(id)?.isCurrent()) return void pushToast('Still enhancing this playlist.');
	enhancing.set(id, session);
	try {
		const found = await readRadio(trackSeeds(before), ENHANCE_ADDS * 3);
		// The listener can have changed the playlist by now. A song they added is not one for Undo to take back.
		const have = memberPlaylists.tracksOf(id);
		if (!have) throw new Error('The playlist has to be read again');
		const songs = [...new Map(found.map((song) => [song.mbid, song])).values()].filter((song) => !have.includes(song.mbid)).slice(0, ENHANCE_ADDS);
		if (!songs.length) return void pushToast('We have no new songs to suggest for this playlist yet.');
		const added = songs.map((song) => song.mbid);
		const result = await memberPlaylists.add(id, savedSongs(songs));
		if (!result || !session.isCurrent()) return;
		const count = `${added.length} ${added.length === 1 ? 'song' : 'songs'}`;
		// Songs found after a lost answer can come from another device, so their order and an Undo are not for this page to decide.
		if (result === 'found') return void pushToast(`This playlist has the ${count} we suggested.`);
		// An order names every entry. A repeat or a row with no match has its own id, and is not among the recordings.
		const entries = (memberPlaylists.entriesOf(id) ?? (await memberPlaylists.read(id).catch(() => null))?.playlist.entries ?? []).map((entry) => entry.id);
		if (!session.isCurrent()) return;
		const fresh = entries.filter((entry) => added.includes(entry));
		const order = entries.filter((entry) => !added.includes(entry))
			.flatMap((entry, index) => (index % 2 === 1 && fresh.length ? [entry, fresh.shift()!] : [entry]));
		const mixed = entries.length > 0 && await memberPlaylists.reorderTracks(id, [...order, ...fresh]);
		if (!session.isCurrent()) return;
		pushToast(`${mixed ? 'Enhanced with' : 'Added'} ${count}.`, {
			action: { label: 'Undo', run: () => void (session.isCurrent() && Promise.all(added.map((mbid) => memberPlaylists.removeTrack(id, mbid)))) }
		});
	} catch {
		if (session.isCurrent()) pushToast('We couldn’t enhance this playlist. Try again.');
	} finally {
		if (enhancing.get(id) === session) enhancing.delete(id);
	}
}
