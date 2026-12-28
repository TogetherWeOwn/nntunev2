import { describe, expect, it } from 'vitest';
import {
	addTrack,
	appendTracks,
	insertTracksNext,
	remainingListRows,
	clearQueue,
	createQueue,
	currentTrack,
	DEMO_TRACKS,
	moveTrack,
	nextTrack,
	playNext,
	previousTrack,
	removeTrack,
	restoreQueue,
	selectSame,
	selectTrack,
	serializeQueue,
	type Track
} from './queue.js';

describe('demo fixture', () => {
	it('ships exactly three tracks, the first on the plain demo stream', () => {
		expect(DEMO_TRACKS).toHaveLength(3);
		expect(new Set(DEMO_TRACKS.map((t) => t.id)).size).toBe(3);
		expect(DEMO_TRACKS[0]?.streamUrl).toBe('/api/demo/audio');
	});
});

describe('queue navigation', () => {
	it('tracks the picked occurrence when two rows share a track object', () => {
		const track = DEMO_TRACKS[0]!;
		const picked = selectTrack(createQueue([track, track, DEMO_TRACKS[1]!]), 1);
		expect(selectSame(picked, removeTrack(picked, 1))).toBeUndefined();
		expect(selectSame(picked, removeTrack(picked, 0))?.currentIndex).toBe(0);
		const moved = moveTrack(picked, 1, 0);
		expect(selectSame(picked, moved)?.currentIndex).toBe(0);
		expect(selectSame(picked, removeTrack(moved, 0))).toBeUndefined();
	});

	it('keeps the surviving copy through enrichment and insertion without restoring the removed copy', () => {
		const track = DEMO_TRACKS[0]!;
		const picked = selectTrack(createQueue([track, track]), 1);
		const one = removeTrack(picked, 0);
		for (const edit of [appendTracks, insertTracksNext]) {
			const next = edit(one, [{ ...track, artistMbid: 'artist' }, DEMO_TRACKS[1]!]);
			expect(next.tracks[0]?.artistMbid).toBe('artist');
			expect(selectSame(picked, next)?.currentIndex).toBe(0);
			expect(remainingListRows(picked, picked.tracks, next)).toEqual([false, true]);
		}
	});

	it('plays through next/prev and clamps at both ends (no wrap)', () => {
		let q = createQueue(DEMO_TRACKS);
		expect(currentTrack(q)?.id).toBe(DEMO_TRACKS[0]?.id);

		q = nextTrack(q);
		expect(currentTrack(q)?.id).toBe(DEMO_TRACKS[1]?.id);
		q = nextTrack(q);
		expect(currentTrack(q)?.id).toBe(DEMO_TRACKS[2]?.id);
		expect(nextTrack(q)).toEqual(q);

		q = previousTrack(q);
		expect(currentTrack(q)?.id).toBe(DEMO_TRACKS[1]?.id);
		q = previousTrack(previousTrack(q));
		expect(currentTrack(q)?.id).toBe(DEMO_TRACKS[0]?.id);
		expect(previousTrack(q)).toEqual(q);
	});

	it('is a no-op on an empty queue', () => {
		const q = createQueue([]);
		expect(currentTrack(q)).toBeNull();
		expect(nextTrack(q)).toEqual(q);
		expect(previousTrack(q)).toEqual(q);
	});
});

describe('queue editing', () => {
	it('adds tracks, ignores duplicates, and starts playback at the first add', () => {
		let q = clearQueue(createQueue(DEMO_TRACKS));
		expect(q.tracks).toEqual([]);
		expect(currentTrack(q)).toBeNull();

		q = addTrack(q, DEMO_TRACKS[1]!);
		expect(currentTrack(q)?.id).toBe(DEMO_TRACKS[1]?.id);
		q = addTrack(q, DEMO_TRACKS[1]!);
		expect(q.tracks).toHaveLength(1);
		q = addTrack(q, DEMO_TRACKS[0]!);
		expect(q.tracks.map((t) => t.id)).toEqual([DEMO_TRACKS[1]?.id, DEMO_TRACKS[0]?.id]);
		expect(currentTrack(q)?.id).toBe(DEMO_TRACKS[1]?.id);
	});

	it('reorders while the current track identity follows the move', () => {
		let q = selectTrack(createQueue(DEMO_TRACKS), 0);
		q = moveTrack(q, 0, 2);
		expect(q.tracks.map((t) => t.id)).toEqual([
			DEMO_TRACKS[1]?.id,
			DEMO_TRACKS[2]?.id,
			DEMO_TRACKS[0]?.id
		]);
		expect(currentTrack(q)?.id).toBe(DEMO_TRACKS[0]?.id);
		expect(q.currentIndex).toBe(2);

		q = moveTrack(q, 0, 2);
		expect(currentTrack(q)?.id).toBe(DEMO_TRACKS[0]?.id);
		expect(q.currentIndex).toBe(1);
	});
});

describe('queue management', () => {

	it('shifts the current index down when a track before it is removed', () => {
		const q = removeTrack(selectTrack(createQueue(DEMO_TRACKS), 2), 0);

		expect(q.tracks.map((t) => t.id)).toEqual([DEMO_TRACKS[1]?.id, DEMO_TRACKS[2]?.id]);
		expect(currentTrack(q)?.id).toBe(DEMO_TRACKS[2]?.id);
		expect(q.currentIndex).toBe(1);
	});

	it('advances to the following track when the current track is removed', () => {
		const q = removeTrack(createQueue(DEMO_TRACKS), 0);

		expect(q.tracks.map((t) => t.id)).toEqual([DEMO_TRACKS[1]?.id, DEMO_TRACKS[2]?.id]);
		expect(currentTrack(q)?.id).toBe(DEMO_TRACKS[1]?.id);
		expect(q.currentIndex).toBe(0);
	});

	it('empties the queue when its only track is removed', () => {
		const q = removeTrack(createQueue([DEMO_TRACKS[0]!]), 0);

		expect(q.tracks).toEqual([]);
		expect(q.currentIndex).toBe(-1);
		expect(currentTrack(q)).toBeNull();
	});

	it('inserts the track immediately after the current one without duplicating', () => {
		const q = playNext(createQueue(DEMO_TRACKS), 2);

		expect(q.tracks.map((t) => t.id)).toEqual([
			DEMO_TRACKS[0]?.id,
			DEMO_TRACKS[2]?.id,
			DEMO_TRACKS[1]?.id
		]);
		expect(currentTrack(q)?.id).toBe(DEMO_TRACKS[0]?.id);
		expect(q.currentIndex).toBe(0);
	});
});

describe('in-session persistence', () => {
	it('round-trips order and current track through serialize/restore', () => {
		const q = nextTrack(moveTrack(createQueue(DEMO_TRACKS), 2, 0));
		const restored = restoreQueue(serializeQueue(q), DEMO_TRACKS);
		expect(restored).toEqual(q);
	});

	it('falls back to the fixture queue on junk or unknown ids', () => {
		const fallback = createQueue(DEMO_TRACKS);
		expect(restoreQueue(null, DEMO_TRACKS)).toEqual(fallback);
		expect(restoreQueue('not json', DEMO_TRACKS)).toEqual(fallback);
		expect(restoreQueue('{"orderIds":["nope"],"currentId":"nope"}', DEMO_TRACKS)).toEqual(
			fallback
		);
	});

	it('restores a song queued twice on the copy that was playing', () => {
		const [a, b] = DEMO_TRACKS as [Track, Track];
		const q = { tracks: [a, b, b, a], currentIndex: 2 };
		expect(restoreQueue(serializeQueue(q), DEMO_TRACKS)).toEqual(q);
	});

	it('restores a queue saved before entries had positions', () => {
		const raw = '{"orderIds":["third-light","demo-track"],"currentId":"demo-track"}';
		expect(restoreQueue(raw, DEMO_TRACKS)).toEqual({ tracks: [DEMO_TRACKS[2], DEMO_TRACKS[0]], currentIndex: 1 });
	});

	it('restores a cleared queue instead of resurrecting the fixture', () => {
		const cleared = clearQueue(createQueue(DEMO_TRACKS));
		expect(restoreQueue(serializeQueue(cleared), DEMO_TRACKS)).toEqual(cleared);
	});
});
