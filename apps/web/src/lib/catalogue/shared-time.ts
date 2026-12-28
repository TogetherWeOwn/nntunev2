import { tick } from 'svelte';
import type { AccountSession } from '../auth-fence.js';
import { browserStorage, libraryScopeBinding, loadSnapshot, scopeLibraryStorage } from '../library/cache.js';
import { readSessionBinding } from '../library/session-verification.js';
import type { AppPlayer } from '../player/appPlayerContext.js';
import { addTrack, currentTrack, selectTrack } from '../player/queue.js';
import { parseTimestampParam } from '../player/shareTimestamp.js';
import type { CatalogueTrack } from './client.js';
import { claimPlay, queuedTrack } from './play.js';
import { libraryItemTrack } from './track-rows.js';

function restoreQueue(player: AppPlayer, session: AccountSession) {
	if (!player.device) return;
	const storage = scopeLibraryStorage(browserStorage('session'), session);
	if (!storage || libraryScopeBinding(storage) !== player.device.binding) return;
	const snapshot = loadSnapshot(storage);
	if (!snapshot) return;
	return player.queue.restoreLibraryQueue(storage, () => snapshot.items.map((item) => queuedTrack(libraryItemTrack(item))));
}

/** Selects the song of a link shared at a time, paused there. Once for each history entry, so Back does not take over what plays since. */
export function openAtSharedTime(player: AppPlayer, track: CatalogueTrack, session: AccountSession, signal: AbortSignal) {
	const { pathname, search } = window.location;
	const seconds = parseTimestampParam(new URLSearchParams(search).get('t'));
	const { queue, media } = player;
	if (!track.available || seconds === null) return;
	const isCurrent = () => !signal.aborted && session.isCurrent() && window.location.pathname === pathname && window.location.search === search;
	const song = queuedTrack(track);
	song.fromTimedLink = true;
	const target = { trackId: song.id, seconds };
	let pending = true;

	async function select(play: boolean) {
		const isLatest = claimPlay();
		if (player.needsBrowserSession) {
			const binding = await readSessionBinding(signal, session).catch(() => null);
			if (!binding || !isLatest() || !isCurrent()) return;
			player.bindBrowserPlayback(session, binding);
		}
		if (!isCurrent() || player.needsBrowserSession) return;
		const restored = restoreQueue(player, session);
		// An unlisted song leaves the old Library selection in storage. Only a
		// restored queue containing this song can tell us the listener moved on.
		const movedOn = restored && currentTrack(restored)?.id !== song.id && restored.tracks.some(({ id }) => id === song.id);
		const open = player.claimShareEntry?.(!!movedOn) !== false;
		pending = false;
		if (!open && !restored) return;
		const base = restored ?? queue.snapshot;
		const next = open ? addTrack(base, song) : base;
		const ids = next.tracks.map(({ id }) => id);
		if (!player.admitSongs(session, ids)) return;
		queue.adoptCatalogueTracks(ids);
		if (!open) return void player.replaceQueue(next);
		const intent = media.beginShareInput();
		if (!player.replaceQueue(selectTrack(next, ids.indexOf(song.id)))) return;
		const seek = media.captureShareSeek(intent, target, isCurrent);
		if (seek) void tick().then(seek);
		if (play) await media.playCurrent();
	}

	// A press can overtake a slow session check or retry a failed one.
	void select(false);
	return () => pending ? select(true) : undefined;
}
