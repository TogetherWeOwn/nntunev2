import type { RepeatMode, QueueState, Track } from './queue.js';

const SEEDS = 5;

export function autoplaySeeds(queue: QueueState, status: string, repeat: RepeatMode, skip: (track: Track) => boolean) {
	const last = queue.tracks.at(-1);
	if (!last || repeat !== 'off' || queue.currentIndex !== queue.tracks.length - 1) return null;
	if (status !== 'playing' && status !== 'starting') return null;
	const mbids = queue.tracks.flatMap((track) => (track.recordingMbid && !skip(track) ? [track.recordingMbid] : [])).slice(-SEEDS);
	return mbids.length ? { key: last.id, mbids } : null;
}
