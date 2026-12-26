import { tick } from 'svelte';
import type { AccountSession } from '../auth-fence.js';
import type { getAppPlayer } from '../player/appPlayerContext.js';
import { selectTrack } from '../player/queue.js';
import { parseTimestampParam } from '../player/shareTimestamp.js';
import type { CatalogueTrack } from './client.js';
import { enqueueTracks, playId } from './play.js';

/** Selects the song of a link shared at a time, paused there. Once for each history entry, so Back does not take over what plays since. */
export async function openAtSharedTime(player: ReturnType<typeof getAppPlayer>, track: CatalogueTrack, session: AccountSession, signal: AbortSignal): Promise<void> {
	const { search } = window.location;
	const seconds = parseTimestampParam(new URLSearchParams(search).get('t'));
	const { queue, media } = player;
	if (!track.available || seconds === null || player.claimShareEntry?.(queue.snapshot.tracks.length > 0) === false) return;
	const isCurrent = () => !signal.aborted && window.location.search === search;
	await enqueueTracks(player, [track], undefined, session);
	const trackId = playId(track), at = queue.snapshot.tracks.findIndex(({ id }) => id === trackId);
	if (at < 0 || !isCurrent()) return;
	const intent = media.beginShareInput();
	if (!player.replaceQueue(selectTrack(queue.snapshot, at))) return;
	const seek = media.captureShareSeek(intent, { trackId, seconds }, isCurrent);
	if (seek) void tick().then(seek);
}
