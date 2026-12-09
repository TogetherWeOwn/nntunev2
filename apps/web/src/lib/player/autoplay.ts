import type { RepeatMode, QueueState, Track } from './queue.js';

/** How many of the last songs a radio is seeded from. */
const SEEDS = 5;

/**
 * The recordings to start a radio from, or null while the queue is not on its last song
 * or the member is not listening. `key` names the last song: it is asked for once.
 */
export function autoplaySeeds(queue: QueueState, status: string, repeat: RepeatMode, skip: (track: Track) => boolean) {
	const last = queue.tracks.at(-1);
	if (!last || repeat !== 'off' || queue.currentIndex !== queue.tracks.length - 1) return null;
	if (status !== 'playing' && status !== 'starting') return null;
	const mbids = queue.tracks.flatMap((track) => (track.recordingMbid && !skip(track) ? [track.recordingMbid] : [])).slice(-SEEDS);
	return mbids.length ? { key: last.id, mbids } : null;
}
