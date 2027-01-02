import { createQueueController } from './queueController.js';
import { describe, expect, it } from 'vitest';
import {
	addTrack,
	appendTracks,
	insertTracksNext,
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
	it('keeps the surviving copy through enrichment and insertion without restoring the removed copy', () => {
		const track = DEMO_TRACKS[0]!;
		for (const edit of [appendTracks, insertTracksNext]) {
			const picked = selectTrack(createQueue([track, track]), 1);
			const queue = createQueueController(picked);
			const kept = queue.entry(), removed = queue.entry(selectTrack(picked, 0));
			const one = removeTrack(picked, 0);
			queue.publish(one, queue.begin(one, 'remove'), undefined, (at) => at === 0 ? undefined : at - 1);
			const next = edit(one, [{ ...track, artistMbid: 'artist' }, DEMO_TRACKS[1]!]);
			queue.publish(next, queue.begin(next, 'replace'));
			expect(next.tracks[0]?.artistMbid).toBe('artist');
			expect(queue.withEntry(kept)?.currentIndex).toBe(0);
			expect(queue.withEntry(removed)).toBeUndefined();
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

it('Play next prefers an upcoming copy to a played one', () => {
	const [a, b, c] = DEMO_TRACKS;
	const state = selectTrack(createQueue([a!, b!, a!, c!]), 1);
	expect(insertTracksNext(state, [a!])).toEqual(state);
});

it('Play next prefers the upcoming copy while an unrelated song is loading', () => {
	const [a, b, c] = DEMO_TRACKS;
	const state = {
		...selectTrack(createQueue([a!, b!, a!, c!]), 1),
		loading: [{ position: 4, wire: 'd', id: 'd' }]
	};
	expect(insertTracksNext(state, [a!])).toEqual(state);
});
