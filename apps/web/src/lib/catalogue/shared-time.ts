import { tick } from 'svelte';
import type { AccountSession } from '../auth-fence.js';
import { browserStorage, libraryScopeBinding, loadSnapshot, scopeLibraryStorage } from '../library/cache.js';
import type { AppPlayer } from '../player/appPlayerContext.js';
import { addTrack, appendTracks, createQueue, currentTrack, selectTrack } from '../player/queue.js';
import { parseTimestampParam } from '../player/shareTimestamp.js';
import type { CatalogueTrack } from './client.js';
import { bindBrowserSession, claimPlay, playSong, queuedTrack, refuse } from './play.js';
import { libraryItemTrack } from './track-rows.js';

function restoreQueue({ device, queue }: AppPlayer, session: AccountSession, live = queue.snapshot) {
	if (!device) return;
	const storage = scopeLibraryStorage(browserStorage('session'), session);
	if (!storage || libraryScopeBinding(storage) !== device.binding) return;
	const snapshot = loadSnapshot(storage);
	if (!snapshot) return;
	return queue.restoreLibraryQueue(storage, () => snapshot.items.map((item) => queuedTrack(libraryItemTrack(item))), live);
}

/**
 * Selects the song of a link shared at a time, paused there. Once for each history entry, so Back does not take over what plays since, and a reload
 * opens it again only if its song was still selected. The link waits until the session is known. The result tries again meanwhile, with `true` for a press on Play.
 */
export function openAtSharedTime(player: AppPlayer, track: CatalogueTrack, session: AccountSession, signal: AbortSignal) {
	const { pathname, search } = window.location;
	const seconds = parseTimestampParam(new URLSearchParams(search).get('t'));
	const { queue, media } = player;
	if (!track.available || seconds === null) return;
	const isCurrent = () => !signal.aborted && session.isCurrent() && window.location.pathname === pathname && window.location.search === search;
	const song = queuedTrack(track), target = { trackId: song.id, seconds };
	const wasEmpty = !queue.snapshot.tracks.length;
	let pending = true, presses = 0, isLatest = claimPlay();

	/** False if the link did not open, because it is used up. */
	function select(): boolean {
		pending = false;
		// What was added to an empty player while the link waited comes after the saved queue and does not replace it.
		const restored = restoreQueue(player, session, wasEmpty ? createQueue([]) : undefined);
		const live = queue.snapshot;
		const base = restored ? appendTracks(restored, live.tracks) : live;
		const movedOn = restored ? queue.savedSelection !== song.id : live.tracks.length > 0 && currentTrack(live)?.id !== song.id;
		const opens = player.claimShareEntry?.(movedOn) !== false;
		if (!opens && !restored) return false;
		const next = opens ? addTrack(base, song) : base;
		const ids = next.tracks.map(({ id }) => id);
		if (!player.admitSongs(session, ids)) return false;
		queue.adoptCatalogueTracks(ids);
		if (!opens) {
			player.replaceQueue(next);
			return false;
		}
		const intent = media.beginShareInput();
		if (!player.replaceQueue(selectTrack(next, ids.indexOf(song.id)))) return false;
		const seek = media.captureShareSeek(intent, target, isCurrent);
		if (seek) void tick().then(seek);
		return true;
	}

	async function open(pressed: boolean) {
		if (pressed) {
			presses++;
			isLatest = claimPlay();
		}
		try {
			if (!await bindBrowserSession(player, session, !pressed) || !pending || !isLatest() || !isCurrent()) return;
			if (player.needsBrowserSession) return void refuse(session, !pressed);
			const opened = select();
			// The first check that ends opens the link, also for a press that still waits for its own.
			if (presses) await (opened ? media.playCurrent() : playSong(player, track, session));
		} finally {
			if (pressed) presses--;
		}
	}

	void open(false);
	return (pressed: boolean) => pending ? open(pressed) : undefined;
}
