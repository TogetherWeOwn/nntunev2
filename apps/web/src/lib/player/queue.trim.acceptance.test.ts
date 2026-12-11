import { describe, expect, it } from 'vitest';
import * as queue from './queue.js';
import type { QueueState, Track } from './queue.js';

type TrimName = 'keepCurrentAndUpcoming' | 'clearUpcoming';
type Transition = (state: QueueState) => QueueState;

function transition(name: TrimName): Transition {
	const candidate: unknown = Reflect.get(queue, name);
	expect(candidate, `TRIM requires production queue.${name}(state)`).toBeTypeOf('function');
	return candidate as Transition;
}

const TRACKS: Track[] = [
	{ id: 'trim-zulu', title: 'Zulu', artist: 'Trim Band', streamUrl: '/test-audio/zulu', artworkUrl: null },
	{ id: 'trim-apple', title: 'Apple', artist: 'Trim Band', streamUrl: '/test-audio/apple', artworkUrl: null },
	{ id: 'trim-mango', title: 'Mango', artist: 'Trim Band', streamUrl: '/test-audio/mango', artworkUrl: null },
	{ id: 'trim-kiwi', title: 'Kiwi', artist: 'Trim Band', streamUrl: '/test-audio/kiwi', artworkUrl: null }
];

function frozen(tracks: Track[], currentIndex: number): QueueState {
	tracks.forEach(Object.freeze);
	const value = { tracks: [...tracks], currentIndex };
	Object.freeze(value.tracks);
	return Object.freeze(value);
}

function ids(value: QueueState): string[] {
	return value.tracks.map((track) => track.id);
}

const EXAMPLES: {
	id: string; name: TrimName; index: number; want: string[]; wantIndex: number;
}[] = [
	{ id: 'TRIM-U01', name: 'keepCurrentAndUpcoming', index: 0, want: ['trim-zulu', 'trim-apple', 'trim-mango', 'trim-kiwi'], wantIndex: 0 },
	{ id: 'TRIM-U02', name: 'keepCurrentAndUpcoming', index: 2, want: ['trim-mango', 'trim-kiwi'], wantIndex: 0 },
	{ id: 'TRIM-U03', name: 'keepCurrentAndUpcoming', index: 3, want: ['trim-kiwi'], wantIndex: 0 },
	{ id: 'TRIM-U04', name: 'clearUpcoming', index: 0, want: ['trim-zulu'], wantIndex: 0 },
	{ id: 'TRIM-U05', name: 'clearUpcoming', index: 1, want: ['trim-zulu', 'trim-apple'], wantIndex: 1 },
	{ id: 'TRIM-U06', name: 'clearUpcoming', index: 3, want: ['trim-zulu', 'trim-apple', 'trim-mango', 'trim-kiwi'], wantIndex: 3 }
];

describe('TRIM immutable queue transitions', () => {
	it('TRIM-U00 control: real queue exports create and select without replacing track objects', () => {
		const value = queue.selectTrack(queue.createQueue(TRACKS), 2);
		expect(ids(value)).toEqual(['trim-zulu', 'trim-apple', 'trim-mango', 'trim-kiwi']);
		expect(queue.currentTrack(value)).toBe(TRACKS[2]);
	});

	for (const example of EXAMPLES) {
		it(`${example.id} ${example.name} at index ${example.index} preserves current object and survivor order`, () => {
			const apply = transition(example.name);
			const value = frozen(TRACKS, example.index);
			const before = structuredClone(value);
			const selected = queue.currentTrack(value);
			const result = apply(value);

			expect(ids(result)).toEqual(example.want);
			expect(result.currentIndex).toBe(example.wantIndex);
			expect(queue.currentTrack(result)).toBe(selected);
			for (const track of result.tracks) {
				expect(track).toBe(value.tracks.find((original) => original.id === track.id));
			}
			expect(value).toEqual(before);
			if (example.want.length < value.tracks.length) {
				expect(result).not.toBe(value);
				expect(result.tracks).not.toBe(value.tracks);
			}
		});
	}

	it('TRIM-U11 trims use arranged order after move/play-next, not catalogue order', () => {
		const keep = transition('keepCurrentAndUpcoming');
		const clear = transition('clearUpcoming');
		const selected = queue.selectTrack(queue.createQueue(TRACKS), 2);
		const arranged = queue.playNext(queue.moveTrack(selected, 3, 0), 1);
		expect(ids(arranged)).toEqual(['trim-kiwi', 'trim-apple', 'trim-mango', 'trim-zulu']);
		expect(ids(keep(arranged))).toEqual(['trim-mango', 'trim-zulu']);
		expect(ids(clear(arranged))).toEqual(['trim-kiwi', 'trim-apple', 'trim-mango']);
		expect(queue.currentTrack(keep(arranged))).toBe(TRACKS[2]);
		expect(queue.currentTrack(clear(arranged))).toBe(TRACKS[2]);
	});
});
