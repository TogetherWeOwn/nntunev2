import { describe, expect, it, vi } from 'vitest';
import { createPlayback, endedForCurrent, type AudioLike } from './playback.js';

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

describe('createPlayback', () => {
	it('plays only after the pending src update has been flushed', async () => {
		let srcApplied = false;
		const seenAtPlay: boolean[] = [];
		const { audio } = fakeAudio({
			play: vi.fn(() => {
				seenAtPlay.push(srcApplied);
				return Promise.resolve();
			})
		});
		const playback = createPlayback({
			audio: () => audio,
			flush: async () => {
				await Promise.resolve();
				srcApplied = true;
			}
		});

		await playback.play();

		expect(seenAtPlay).toEqual([true]);
	});

	it('a pause while play waits for the flush wins: the element never starts', async () => {
		const { audio, calls } = fakeAudio();
		let release: () => void = () => {};
		const gate = new Promise<void>((resolve) => (release = resolve));
		const playback = createPlayback({ audio: () => audio, flush: () => gate });

		const pending = playback.play();
		playback.pause();
		release();
		await pending;

		expect(calls).toEqual(['pause']);
	});

	it('an end whose page handler already started the next play does not cancel it', async () => {
		const { audio, calls } = fakeAudio();
		const element = Object.assign(new EventTarget(), audio, { paused: false });
		const playback = createPlayback({ audio: () => element, flush: () => Promise.resolve() });
		let next: Promise<void> | undefined;
		element.addEventListener('ended', () => { next = playback.play(); });

		await playback.play();
		element.dispatchEvent(new Event('ended'));
		await next;

		expect(calls).toEqual(['play', 'play']);
	});

	it('unload pauses at once, then load()s only after the flush', async () => {
		const { audio, calls } = fakeAudio();
		let release: () => void = () => {};
		const gate = new Promise<void>((resolve) => (release = resolve));
		const playback = createPlayback({
			audio: () => audio,
			flush: async () => {
				calls.push('flush');
				await gate;
			}
		});

		const pending = playback.unload();
		expect(calls).toEqual(['pause', 'flush']);
		release();
		await pending;
		expect(calls).toEqual(['pause', 'flush', 'load']);
	});

	it('releases once when unload is called twice before the flush lands', async () => {
		const { audio, calls } = fakeAudio();
		let release: () => void = () => {};
		const gate = new Promise<void>((resolve) => (release = resolve));
		const playback = createPlayback({
			audio: () => audio,
			flush: async () => {
				calls.push('flush');
				await gate;
			}
		});

		const first = playback.unload();
		const second = playback.unload();
		expect(calls).toEqual(['pause', 'flush', 'pause', 'flush']);
		release();
		await Promise.all([first, second]);
		expect(calls.filter((call) => call === 'load')).toHaveLength(1);
	});

	it('is a no-op while the audio element is not mounted', async () => {
		const playback = createPlayback({ audio: () => undefined, flush: () => Promise.resolve() });
		playback.pause();
		await expect(playback.play()).resolves.toBeUndefined();
		await expect(playback.unload()).resolves.toBeUndefined();
	});
});

describe('endedForCurrent', () => {
	it('accepts an end for the source the queue still points at', () => {
		const { audio } = fakeAudio({ getAttribute: () => '/api/demo/audio?track=second-signal' });
		expect(endedForCurrent(audio, '/api/demo/audio?track=second-signal')).toBe(true);
	});

	it('ignores a late end from a superseded track', () => {
		const { audio } = fakeAudio({ getAttribute: () => '/api/demo/audio?track=second-signal' });
		expect(endedForCurrent(audio, '/api/demo/audio?track=third-light')).toBe(false);
	});
});
