import { describe, expect, it } from 'vitest';
import { createQueue, currentTrack, naturalEndPolicy, nextTrack, previousTrack, selectTrack, type Track } from './queue.js';

const track = (id: string): Track => ({ id, title: id, artist: 'A', streamUrl: '' });
const queue = (current: number) => selectTrack(createQueue(['a', 'b', 'c', 'd'].map(track)), current);
const hidden = new Set(['b', 'c']);
const skip = (t: Track) => hidden.has(t.id);
const id = (state: ReturnType<typeof queue>) => currentTrack(state)?.id;

describe('hidden tracks in navigation', () => {
	it('next and previous pass over skipped tracks and stay put when nothing is left', () => {
		expect(id(nextTrack(queue(0), skip))).toBe('d');
		expect(id(previousTrack(queue(3), skip))).toBe('a');
		const end = queue(3);
		expect(nextTrack(end, skip)).toBe(end);
		const start = queue(0);
		expect(previousTrack(start, skip)).toBe(start);
		expect(nextTrack(queue(2), (t) => t.id === 'd')).toEqual(queue(2));
	});

	it('an explicitly chosen skipped track is still selectable', () => {
		expect(id(selectTrack(queue(0), 1))).toBe('b');
	});

	it('auto-advance skips them and a repeating queue wraps to its first unskipped track', () => {
		const end = (state: ReturnType<typeof queue>, repeat: 'off' | 'queue', skipTrack = skip) =>
			naturalEndPolicy(state, { repeat, radioActive: false, continueRadio: false, playing: true, validEnd: true, sleepComplete: false, skip: skipTrack });
		expect(id(end(queue(0), 'off').queue)).toBe('d');
		expect(end(queue(3), 'off').action).toBe('stop');
		const wrapped = end(queue(3), 'queue', (t) => t.id === 'a');
		expect(wrapped.action).toBe('play');
		expect(id(wrapped.queue)).toBe('b');
		expect(end(queue(3), 'queue', () => true).action).toBe('stop');
	});
});
