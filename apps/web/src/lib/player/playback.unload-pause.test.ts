import { describe, expect, it, vi } from 'vitest';
import { createPlayback, type AudioLike } from './playback.js';

describe('unload then pause', () => {
	it('still load()s after the flush when pause follows unload', async () => {
		const calls: string[] = [];
		const makeAudio = (): AudioLike => ({
			play: vi.fn(() => {
				calls.push('play');
				return Promise.resolve();
			}),
			pause: vi.fn(() => void calls.push('pause')),
			load: vi.fn(() => void calls.push('load')),
			getAttribute: vi.fn(() => null)
		});
		const original = makeAudio();
		const replacement = makeAudio();
		let audio = original;
		let release: () => void = () => {};
		const gate = new Promise<void>((resolve) => (release = resolve));
		const playback = createPlayback({ audio: () => audio, flush: () => gate });

		const pendingUnload = playback.unload();
		playback.pause();
		expect(calls).toEqual(['pause', 'pause']);

		audio = replacement;
		release();
		await pendingUnload;

		expect(calls).toEqual(['pause', 'pause', 'load']);
		expect(original.load).not.toHaveBeenCalled();
		expect(replacement.load).toHaveBeenCalledTimes(1);
	});
});
