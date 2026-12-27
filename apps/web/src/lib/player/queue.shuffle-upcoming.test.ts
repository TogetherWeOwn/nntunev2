import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import PlayerQueue from './PlayerQueue.svelte';
import * as queue from './queue.js';
import type { QueueState, Track } from './queue.js';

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
					for (const track of result.tracks.slice(1)) {
						expect(track).toEqual(state.tracks.find((original) => original.id === track.id));
					}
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
