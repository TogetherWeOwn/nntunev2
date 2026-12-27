import { afterEach, describe, expect, it, vi } from 'vitest';
import { createPlayback, type AudioLike } from './playback.js';

class Media extends EventTarget implements AudioLike {
	paused = true;
	ended = false;
	play = vi.fn((): Promise<void> => Promise.resolve());
	pause = vi.fn(() => { this.paused = true; });
	load = vi.fn();
	getAttribute = vi.fn(() => '/fixture/audio');

	fire(type: string) {
		if (type === 'playing' || type === 'play') this.paused = false;
		if (type === 'pause' || type === 'ended') this.paused = true;
		if (type === 'ended') this.ended = true;
		this.dispatchEvent(new Event(type));
	}
}

function setup() {
	let current: Media | undefined = new Media();
	const onBufferingChange = vi.fn<(buffering: boolean) => void>();
	const onPlaybackStarted = vi.fn();
	const onPlaybackFailure = vi.fn();
	const deps = {
		audio: () => current,
		flush: () => Promise.resolve(),
		onBufferingChange,
		onPlaybackStarted,
		onPlaybackFailure
	};
	return {
		media: current,
		playback: createPlayback(deps),
		onBufferingChange,
		onPlaybackStarted,
		onPlaybackFailure,
		replace: (next: Media | undefined) => { current = next; }
	};
}

function transitions(callback: ReturnType<typeof setup>['onBufferingChange']) {
	return callback.mock.calls.map(([value]) => value);
}

afterEach(() => vi.useRealTimers());

describe('buffering lifecycle acceptance', () => {
	it('BUF-U01 playing → waiting → playing reports interruption and recovery', async () => {
		const { media, playback, onBufferingChange } = setup();
		await playback.play();
		media.fire('playing');
		expect(transitions(onBufferingChange)).toEqual([]);
		media.fire('waiting');
		expect(transitions(onBufferingChange)).toEqual([true]);
		media.fire('playing');
		expect(transitions(onBufferingChange)).toEqual([true, false]);
	});

	it('BUF-U08 replacement/retry starts clean and old elements cannot enter or recover buffering', async () => {
		const { media: old, playback, onBufferingChange, replace } = setup();
		await playback.play();
		old.fire('playing');
		old.fire('waiting');
		const next = new Media();
		replace(next);
		await playback.play();
		expect(transitions(onBufferingChange)).toEqual([true, false]);
		old.fire('waiting');
		next.fire('waiting');
		expect(transitions(onBufferingChange)).toEqual([true, false]);
		next.fire('playing');
		next.fire('waiting');
		for (const name of ['playing', 'pause', 'ended', 'error', 'stalled']) old.fire(name);
		expect(transitions(onBufferingChange)).toEqual([true, false, true]);
		next.fire('playing');
		expect(transitions(onBufferingChange)).toEqual([true, false, true, false]);
	});

	it('BUF-U09 buffering does not retry, reload, pause, fail, or schedule work', async () => {
		vi.useFakeTimers();
		const { media, playback, onBufferingChange, onPlaybackFailure, onPlaybackStarted } = setup();
		await playback.play();
		media.fire('playing');
		const timers = vi.getTimerCount();
		const started = onPlaybackStarted.mock.calls.length;
		for (const name of ['waiting', 'waiting', 'stalled', 'playing', 'waiting']) media.fire(name);
		expect(media.play).toHaveBeenCalledTimes(1);
		expect(media.pause).not.toHaveBeenCalled();
		expect(media.load).not.toHaveBeenCalled();
		expect(onPlaybackFailure).not.toHaveBeenCalled();
		expect(onPlaybackStarted).toHaveBeenCalledTimes(started);
		expect(vi.getTimerCount()).toBe(timers);
		expect(transitions(onBufferingChange)).toEqual([true, false, true]);
	});

	it('BUF-U10 a minimal non-event AudioLike keeps the existing start/failure contract', async () => {
		const playable: AudioLike = {
			play: vi.fn(() => Promise.resolve()),
			pause: vi.fn(),
			load: vi.fn(),
			getAttribute: () => '/fixture/playable'
		};
		const unsupported: AudioLike = {
			play: vi.fn(() => Promise.reject(new Error('NotSupportedError'))),
			pause: vi.fn(),
			load: vi.fn(),
			getAttribute: () => '/fixture/unsupported'
		};
		let current = playable;
		let next = playable;
		const onPlaybackStarted = vi.fn();
		const onPlaybackFailure = vi.fn();
		const onBufferingChange = vi.fn();
		const playback = createPlayback({
			audio: () => current,
			flush: async () => { current = next; },
			onPlaybackStarted,
			onPlaybackFailure,
			onBufferingChange
		});

		await expect(playback.play()).resolves.toBeUndefined();
		expect(playable.play).toHaveBeenCalledTimes(1);
		expect(unsupported.play).not.toHaveBeenCalled();
		expect(onPlaybackStarted).toHaveBeenCalledTimes(1);
		expect(onPlaybackFailure).not.toHaveBeenCalled();
		expect(onBufferingChange).not.toHaveBeenCalled();

		next = unsupported;
		await expect(playback.play()).resolves.toBeUndefined();
		expect(playable.play).toHaveBeenCalledTimes(1);
		expect(unsupported.play).toHaveBeenCalledTimes(1);
		expect(onPlaybackStarted).toHaveBeenCalledTimes(1);
		expect(onPlaybackFailure).toHaveBeenCalledTimes(1);
		expect(onBufferingChange).not.toHaveBeenCalled();
	});
});
