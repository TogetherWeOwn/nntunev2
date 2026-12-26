import { describe, expect, it, vi } from 'vitest';
import { createPlayback, type AudioLike } from './playback.js';

interface ControlledFlush {
	flush: () => Promise<void>;
	release: (index: number) => void;
	callCount: () => number;
}

function controlledFlush(): ControlledFlush {
	const resolvers: Array<() => void> = [];
	return {
		flush: () =>
			new Promise<void>((resolve) => {
				resolvers.push(resolve);
			}),
		release: (index) => {
			const resolve = resolvers[index];
			if (!resolve) {
				throw new Error(`flush call ${index} was never made (only ${resolvers.length})`);
			}
			resolve();
		},
		callCount: () => resolvers.length
	};
}

function fakeAudio(overrides: Partial<AudioLike> = {}) {
	const calls: string[] = [];
	const audio: AudioLike = {
		play: vi.fn(() => {
			calls.push('play');
			return Promise.resolve();
		}),
		pause: vi.fn(() => void calls.push('pause')),
		load: vi.fn(() => void calls.push('load')),
		getAttribute: vi.fn(() => null),
		...overrides
	};
	return { audio, calls };
}

describe('latest playback intent across delayed flushes', () => {
	it('makes a play awaiting flush inert after a later pause', async () => {
		const { audio, calls } = fakeAudio();
		const gate = controlledFlush();
		const playback = createPlayback({ audio: () => audio, flush: gate.flush });

		const pendingPlay = playback.play();
		playback.pause();
		expect(calls).toEqual(['pause']);

		gate.release(0);
		await pendingPlay;

		expect(calls).toEqual(['pause']);
		expect(audio.play).not.toHaveBeenCalled();
	});

	it('makes a play awaiting flush inert after a later unload', async () => {
		const { audio, calls } = fakeAudio();
		const gate = controlledFlush();
		const playback = createPlayback({ audio: () => audio, flush: gate.flush });

		const pendingPlay = playback.play();
		const pendingUnload = playback.unload();
		expect(calls).toEqual(['pause']);

		gate.release(0);
		await pendingPlay;
		expect(calls).toEqual(['pause']);

		gate.release(1);
		await pendingUnload;
		expect(calls).toEqual(['pause', 'load']);
	});

	it('makes an unload awaiting flush inert after a later play', async () => {
		const { audio, calls } = fakeAudio();
		const gate = controlledFlush();
		const playback = createPlayback({ audio: () => audio, flush: gate.flush });

		const pendingUnload = playback.unload();
		const pendingPlay = playback.play();
		expect(calls).toEqual(['pause']);

		gate.release(0);
		await pendingUnload;
		expect(calls).toEqual(['pause']);
		expect(audio.load).not.toHaveBeenCalled();

		gate.release(1);
		await pendingPlay;
		expect(calls).toEqual(['pause', 'play']);
	});

	it('executes only the latest of two overlapping plays (out-of-order flush)', async () => {
		const { audio, calls } = fakeAudio();
		const gate = controlledFlush();
		const playback = createPlayback({ audio: () => audio, flush: gate.flush });

		const first = playback.play();
		const second = playback.play();

		gate.release(1);
		await second;
		expect(calls).toEqual(['play']);

		gate.release(0);
		await first;
		expect(calls).toEqual(['play']);
		expect(audio.play).toHaveBeenCalledTimes(1);
	});

	it.each([
		{ action: 'play', between: 'unload', pauses: ['pause'], effect: 'play' },
		{ action: 'unload', between: 'play', pauses: ['pause', 'pause'], effect: 'load' }
	] as const)('ignores stale flushes for $action, $between, $action', async (scenario) => {
		const { action, between, pauses, effect } = scenario;
		const expected = [...pauses, effect];
		const { audio, calls } = fakeAudio();
		const gate = controlledFlush();
		const playback = createPlayback({ audio: () => audio, flush: gate.flush });

		const first = playback[action]();
		const middle = playback[between]();
		const latest = playback[action]();

		gate.release(0);
		await first;
		expect(calls).toEqual(pauses);

		gate.release(2);
		await latest;
		expect(calls).toEqual(expected);

		gate.release(1);
		await middle;
		expect(calls).toEqual(expected);
	});

	it('keeps the newest play valid after an intervening pause (play, pause, play)', async () => {
		const { audio, calls } = fakeAudio();
		const gate = controlledFlush();
		const playback = createPlayback({ audio: () => audio, flush: gate.flush });

		const firstPlay = playback.play();
		playback.pause();
		const secondPlay = playback.play();

		gate.release(0);
		await firstPlay;
		expect(calls).toEqual(['pause']);

		gate.release(1);
		await secondPlay;
		expect(calls).toEqual(['pause', 'play']);
		expect(audio.play).toHaveBeenCalledTimes(1);
	});
});
