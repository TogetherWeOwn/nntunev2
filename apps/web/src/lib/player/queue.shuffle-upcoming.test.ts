import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import PlayerQueue from './PlayerQueue.svelte';
import * as queue from './queue.js';
import type { QueueState, Track } from './queue.js';

/**
 * Acceptance-owned: shuffle only the upcoming suffix of the explicit queue.
 * Builder continues this test-only branch; do not edit these assertions to get GREEN.
 *
 * Run from repo root:
 * pnpm --dir apps/web test src/lib/player/queue.shuffle-upcoming.test.ts --reporter=json
 * Browser companion: apps/web/tests/shuffle-upcoming.spec.ts (execution/handoff note).
 *
 * Seam: export shuffleUpcoming(state: QueueState, random?: () => number): QueueState
 * from the existing queue module. Namespace lookup keeps the pre-feature module
 * loadable: baseline RED is an assertion, never an absent named-import/compile error.
 * Shared-panel seam: PlayerQueue accepts onshuffle?: () => void and
 * radioActive?: boolean (default false), following its existing onnext callback
 * convention. U07 gives it THREE upcoming entries, so radio disablement cannot
 * accidentally pass just because the explicit queue is already at its end.
 * No fallback shuffle, production stub, backend fixture, or source-text assertion.
 *
 * Breaks caught: shuffling the prefix/current; mutating tracks; losing/duplicating
 * entries; biased bucket selection; rejecting identity permutations; changing
 * serialization, manual edits or clamped navigation. Five synthetic stable IDs
 * cover a played prefix AND at least two upcoming entries without changing DEMO_TRACKS.
 */

type ShuffleUpcoming = (state: QueueState, random?: () => number) => QueueState;

function shuffle(state: QueueState, random: () => number): QueueState {
	const operation: unknown = Reflect.get(queue, 'shuffleUpcoming');
	expect(operation, 'UP-SHUF: queue exposes the one-shot shuffleUpcoming operation').toBeTypeOf('function');
	return (operation as ShuffleUpcoming)(state, random);
}

const TRACKS: Track[] = ['mango', 'apple', 'zebra', 'birch', 'cobalt'].map((id) => ({
	id,
	title: `Synthetic ${id}`,
	artist: 'Shuffle Acceptance Band',
	streamUrl: `/api/demo/audio?track=${id}`,
	artworkUrl: null
}));

function frozenQueue(size: number, index = 0): QueueState {
	const state = queue.selectTrack(queue.createQueue(TRACKS.slice(0, size)), index);
	for (const track of state.tracks) Object.freeze(track);
	Object.freeze(state.tracks);
	return Object.freeze(state);
}

function ids(state: QueueState): string[] {
	return state.tracks.map((track) => track.id);
}

describe('shuffle upcoming acceptance', () => {

	it('UP-SHUF-U03: all six three-upcoming permutations have equal bucket weight, including unchanged order', () => {
		const state = frozenQueue(4);
		const counts = new Map<string, number>();
		// Six equal bins divide the 3-choice and 2-choice draws exactly. Allow
		// a draw for the final singleton too; neither traversal direction nor
		// exact output for one RNG sequence is pinned. This is an exhaustive
		// 216-vector grid, not a flaky random-frequency experiment.
		for (let first = 0; first < 6; first += 1) {
			for (let second = 0; second < 6; second += 1) {
				for (let third = 0; third < 6; third += 1) {
					const draws = [(first + 0.5) / 6, (second + 0.5) / 6, (third + 0.5) / 6];
					const random = vi.fn(() => {
						const draw = draws.shift();
						expect(draw, 'bounded three-item permutation exhausted its random vector').toBeDefined();
						return draw!;
					});
					const result = shuffle(state, random);
					expect(result.currentIndex).toBe(0);
					expect(result.tracks[0]).toBe(state.tracks[0]);
					const key = ids(result).slice(1).join(',');
					counts.set(key, (counts.get(key) ?? 0) + 1);
				}
			}
		}
		expect(Object.fromEntries(counts)).toEqual({
			'apple,zebra,birch': 36,
			'apple,birch,zebra': 36,
			'zebra,apple,birch': 36,
			'zebra,birch,apple': 36,
			'birch,apple,zebra': 36,
			'birch,zebra,apple': 36
		});
	});

	it('UP-SHUF-U04: repeated one-shot operations preserve identity and the suffix multiset', () => {
		let state = frozenQueue(5, 1);
		for (const value of [0, 0.8, 0.5, 0.01, 0.99]) {
			state = shuffle(state, () => value);
			expect(state.currentIndex).toBe(1);
			expect(ids(state).slice(0, 2)).toEqual(['mango', 'apple']);
			expect(ids(state).slice(2).sort()).toEqual(['birch', 'cobalt', 'zebra']);
		}
	});

	it('UP-SHUF-U05: existing serialization stores only order/current ID and restores that exact result', () => {
		const state = shuffle(frozenQueue(5, 1), () => 0);
		const raw = queue.serializeQueue(state);
		expect(JSON.parse(raw)).toEqual({ orderIds: ids(state), currentId: 'apple' });
		const restored = queue.restoreQueue(raw, TRACKS);
		expect(ids(restored)).toEqual(ids(state));
		expect(restored.currentIndex).toBe(1);
		expect(queue.currentTrack(restored)?.id).toBe('apple');
	});
});
