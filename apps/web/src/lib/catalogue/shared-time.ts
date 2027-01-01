import { tick } from 'svelte';
import type { AccountSession } from '../auth-fence.js';
import { browserStorage, libraryScopeBinding, loadSnapshot, scopeLibraryStorage } from '../library/cache.js';
import { claimPlay } from '../latest.js';
import type { AppPlayer } from '../player/appPlayerContext.js';
import { addTrack, appendTracks, createQueue, currentTrack, selectTrack } from '../player/queue.js';
import { parseTimestampParam } from '../player/shareTimestamp.js';
import { ownerOfItem } from '../listener/ownership.js';
import type { OwnedTrack } from './play.js';
import { bindBrowserSession, playSong, queuedTrack, refuse, resumeTrack } from './play.js';
import { libraryItemTrack } from './track-rows.js';

const REOPEN_KEY = 'nntune.shared-time.selected.v1';
let forget = () => {};
/** False once something else was played after a timed link was met or its Play was pressed. */
let isLastPlay = () => true;

function note(id?: string) {
	try {
		const storage = browserStorage('session');
		if (id) storage?.setItem(REOPEN_KEY, id);
		else storage?.removeItem(REOPEN_KEY);
	} catch {}
}

/** Lets this tab open the link again while the link still waits, and then while its song is the selected one. */
function remember({ queue }: AppPlayer, id: string) {
	forget();
	const before = queue.snapshot;
	forget = queue.subscribe((state) => note(state === before || currentTrack(state)?.id === id ? id : undefined));
}

function mayReopen(id: string) {
	try { return browserStorage('session')?.getItem(REOPEN_KEY) === id; } catch { return false; }
}

/** The saved Library queue, for a player that was empty when the link opened. */
function restoreQueue({ device, queue }: AppPlayer, session: AccountSession) {
	if (!device) return;
	const storage = scopeLibraryStorage(browserStorage('session'), session);
	if (!storage || libraryScopeBinding(storage) !== device.binding) return;
	const snapshot = loadSnapshot(storage);
	if (!snapshot) return;
	return queue.restoreLibraryQueue(storage, () => snapshot.items.map((item) => queuedTrack(libraryItemTrack(item))), createQueue([]));
}

/**
 * Selects the song of a link shared at a time, paused there, once the session is known. Once for each history entry, and on a reload while
 * `mayReopen`. The result tries again for a press that plays or changes the queue. False: it was refused, or something newer plays.
 */
export function openAtSharedTime(player: AppPlayer, track: OwnedTrack, signal: AbortSignal) {
	const owner = ownerOfItem(track);
	if (!owner?.ensureCurrent()) return;
	const session = owner.session;
	const { pathname, search } = window.location;
	const seconds = parseTimestampParam(new URLSearchParams(search).get('t'));
	const { queue, media } = player;
	if (!track.available || seconds === null) return;
	const onPage = () => !signal.aborted && window.location.pathname === pathname && window.location.search === search;
	const song = queuedTrack(track), target = { trackId: song.id, seconds };
	const wasEmpty = !queue.snapshot.tracks.length;
	const stays = wasEmpty ? mayReopen(song.id) : currentTrack(queue.snapshot)?.id === song.id;
	// Decided now, because the listener can leave and play something else before the session is known.
	const opens = player.claimShareEntry?.(`generation:${session.generation}`) !== false || (wasEmpty && stays && isLastPlay());
	if (opens) claimPlay();
	let pending = true, isLatest = claimPlay.watch();
	if (opens) isLastPlay = isLatest;
	/** The turn of a press on Play that still waits. A newer play, radio or pause ends it. After a pause the link still opens, paused. */
	let waiting: (() => boolean) | undefined;
	if (opens) remember(player, song.id);
	else if (!stays) note();

	/** False if the link did not open: it is used up, or the listener left without a press on Play. */
	function select(): boolean {
		pending = false;
		const pressed = !!waiting?.(), opening = opens && (pressed || onPage());
		const restored = wasEmpty && restoreQueue(player, session);
		if (!opening && !restored) return false;
		// What another page added to an empty player meanwhile comes after the saved queue and does not replace it.
		const live = queue.snapshot, base = restored ? appendTracks(restored, live.tracks) : live;
		const next = opening ? addTrack(base, song) : base;
		const ids = next.tracks.map(({ id }) => id);
		if (!player.admitSongs(session, ids)) return false;
		queue.adoptCatalogueTracks(ids);
		if (!opening) {
			player.replaceQueue(next);
			return false;
		}
		const intent = media.beginShareInput();
		// The queue can hold the song twice: the current or an upcoming copy goes before one that has played.
		const upcoming = ids.indexOf(song.id, Math.max(0, next.currentIndex));
		if (!player.replaceQueue(selectTrack(next, upcoming < 0 ? ids.indexOf(song.id) : upcoming))) return false;
		const seek = media.captureShareSeek(intent, target, () => session.isCurrent() && (pressed || onPage()));
		if (seek) void tick().then(seek);
		return true;
	}

	async function open(press?: 'play' | 'radio' | 'queue'): Promise<boolean> {
		const takes = press === 'play' || press === 'radio', turn = takes ? claimPlay() : () => true;
		if (takes) isLatest = isLastPlay = claimPlay.watch();
		if (press === 'play') waiting = turn;
		try {
			if (!await bindBrowserSession(player, session, !press)) return false;
			if (!pending || !isLatest() || (!press && !waiting?.() && !onPage())) return turn();
			// Nothing goes into the queue before the saved one can be read, or it would replace that.
			if (player.needsBrowserSession) return refuse(session, !press);
			const opened = select();
			// The first check that ends opens the link, also for a press that still waits for its own.
			if (waiting?.()) await (opened ? resumeTrack(player, session) : playSong(player, track));
			return turn();
		} finally {
			if (waiting === turn) waiting = undefined;
		}
	}

	void open();
	return (press: 'play' | 'radio' | 'queue') => pending ? open(press) : undefined;
}
