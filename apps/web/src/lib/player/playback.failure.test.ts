import { describe, expect, it, vi } from 'vitest';
import { createPlayback, type AudioLike } from './playback.js';

interface Deferred<T> {
	promise: Promise<T>;
	resolve: (value: T | PromiseLike<T>) => void;
	reject: (reason?: unknown) => void;
}

function deferred<T = void>(): Deferred<T> {
	let resolve: Deferred<T>['resolve'] = () => {};
	let reject: Deferred<T>['reject'] = () => {};
	const promise = new Promise<T>((res, rej) => {
		resolve = res;
		reject = rej;
	});
	return { promise, resolve, reject };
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

function setup(audio: AudioLike, flush: () => Promise<void> = () => Promise.resolve()) {
	const onPlaybackFailure = vi.fn();
	const playback = createPlayback({ audio: () => audio, flush, onPlaybackFailure });
	return { playback, onPlaybackFailure };
}

describe('playback failure visibility', () => {
	it('reports a rejected play() from the latest attempt exactly once', async () => {
		const { audio } = fakeAudio({
			play: vi.fn(() => Promise.reject(new Error('NotSupportedError')))
		});
		const { playback, onPlaybackFailure } = setup(audio);

		await expect(playback.play()).resolves.toBeUndefined();

		expect(onPlaybackFailure).toHaveBeenCalledTimes(1);
		expect(audio.play).toHaveBeenCalledTimes(1);
	});

	it('allows an explicit retry after a failure and stays quiet when it succeeds', async () => {
		let shouldReject = true;
		const { audio } = fakeAudio({
			play: vi.fn(() =>
				shouldReject ? Promise.reject(new Error('NotAllowedError')) : Promise.resolve()
			)
		});
		const { playback, onPlaybackFailure } = setup(audio);

		await playback.play();
		expect(onPlaybackFailure).toHaveBeenCalledTimes(1);

		shouldReject = false;
		await playback.play();

		expect(audio.play).toHaveBeenCalledTimes(2);
		expect(onPlaybackFailure).toHaveBeenCalledTimes(1);
	});

	it.each([
		{ intent: 'current', failures: 2 },
		{ intent: 'paused', failures: 1 }
	])('reports a rejected retry only if it is still current ($intent)', async ({ intent, failures }) => {
		const retry = deferred();
		const { audio } = fakeAudio({
			play: vi.fn(() => retry.promise).mockRejectedValueOnce(new Error('NotAllowedError'))
		});
		const { playback, onPlaybackFailure } = setup(audio);

		await playback.play();
		expect(audio.play).toHaveBeenCalledTimes(1);
		expect(onPlaybackFailure).toHaveBeenCalledTimes(1);

		const pending = playback.play();
		await vi.waitFor(() => expect(audio.play).toHaveBeenCalledTimes(2));
		expect(onPlaybackFailure).toHaveBeenCalledTimes(1);
		if (intent === 'paused') playback.pause();

		retry.reject(new DOMException('Playback was aborted', 'AbortError'));
		await expect(pending).resolves.toBeUndefined();
		expect(onPlaybackFailure).toHaveBeenCalledTimes(failures);
	});
});

describe('stale failures cannot overwrite newer intent', () => {
	it('ignores a delayed rejection from a play superseded by a newer play', async () => {
		const first = deferred();
		let attempt = 0;
		const { audio } = fakeAudio({
			play: vi.fn(() => {
				attempt += 1;
				return attempt === 1 ? first.promise : Promise.resolve();
			})
		});
		const { playback, onPlaybackFailure } = setup(audio);

		const stalePlay = playback.play();
		await vi.waitFor(() => expect(audio.play).toHaveBeenCalledTimes(1));

		const currentPlay = playback.play();
		await currentPlay;
		expect(audio.play).toHaveBeenCalledTimes(2);

		first.reject(new Error('AbortError'));
		await expect(stalePlay).resolves.toBeUndefined();

		expect(onPlaybackFailure).not.toHaveBeenCalled();
	});
});
