import { tick } from 'svelte';
import type { AccountSession } from '../auth-fence.js';
import { browserStorage, libraryScopeBinding, loadSnapshot, scopeLibraryStorage } from '../library/cache.js';
import { rowsFromLibrary } from '../library/library-rows.js';
import { queuedRow } from '../library/play-rows.js';
import { readSessionBinding } from '../library/session-verification.js';
import type { AppPlayer } from '../player/appPlayerContext.js';
import { addTrack, currentTrack, selectTrack, serializeQueue, type Track } from '../player/queue.js';
import { parseTimestampParam } from '../player/shareTimestamp.js';
import type { CatalogueTrack } from './client.js';
import { claimPlay, queuedTrack } from './play.js';

function restoreQueue(player: AppPlayer, session: AccountSession, song: Track) {
	if (!player.device) return;
	const storage = scopeLibraryStorage(browserStorage('session'), session);
	if (!storage || libraryScopeBinding(storage) !== player.device.binding) return;
	const snapshot = loadSnapshot(storage);
	if (!snapshot) return;
	const { queue } = player;
	const catalogue = () => rowsFromLibrary(snapshot.items).map(queuedRow);
	if (snapshot.items.some(({ id }) => id === song.id)) return queue.restoreLibraryQueue(storage, catalogue);

	// Library rejects the whole saved order if it contains an ID outside its listing.
	// Keep the shared song in the live queue and the previous selection in Library.
	let previous = currentTrack(queue.snapshot)?.id;
	const restored = queue.restoreLibraryQueue({
		...storage,
		setItem(key, value) {
			const live = queue.snapshot;
			const tracks = live.tracks.filter(({ id }) => id !== song.id);
			if (tracks.length === live.tracks.length) return storage.setItem(key, value);
			const selected = currentTrack(live)?.id;
			const currentIndex = tracks.findIndex(({ id }) => id === (selected === song.id ? previous : selected));
			storage.setItem(key, serializeQueue({ tracks, currentIndex }));
		}
	}, catalogue);
	if (restored) previous = currentTrack(restored)?.id;
	return restored;
}

/** Selects the song of a link shared at a time, paused there. Once for each history entry, so Back does not take over what plays since. */
export function openAtSharedTime(player: AppPlayer, track: CatalogueTrack, session: AccountSession, signal: AbortSignal) {
	const { pathname, search } = window.location;
	const seconds = parseTimestampParam(new URLSearchParams(search).get('t'));
	const { queue, media } = player;
	if (!track.available || seconds === null || player.claimShareEntry?.(queue.snapshot.tracks.length > 0) === false) return;
	const isCurrent = () => !signal.aborted && session.isCurrent() && window.location.pathname === pathname && window.location.search === search;
	const song = queuedTrack(track);
	const target = { trackId: song.id, seconds };
	const intent = media.beginShareInput();
	let pending = true;

	async function select(play: boolean) {
		const isLatest = claimPlay();
		if (player.needsBrowserSession) {
			const binding = await readSessionBinding(signal, session).catch(() => null);
			if (!binding || !isLatest() || !isCurrent()) return;
			player.bindBrowserPlayback(session, binding);
		}
		if (!isCurrent() || player.needsBrowserSession) return;
		const next = addTrack(restoreQueue(player, session, song) ?? queue.snapshot, song);
		const ids = next.tracks.map(({ id }) => id);
		if (!player.admitSongs(session, ids)) return;
		queue.adoptCatalogueTracks(ids);
		if (!player.replaceQueue(selectTrack(next, ids.indexOf(song.id)))) return;
		pending = false;
		const seek = media.captureShareSeek(intent, target, isCurrent);
		if (seek) void tick().then(seek);
		if (play) await media.playCurrent();
	}

	// A press can overtake a slow session check or retry a failed one.
	void select(false);
	return () => pending ? select(true) : undefined;
}
