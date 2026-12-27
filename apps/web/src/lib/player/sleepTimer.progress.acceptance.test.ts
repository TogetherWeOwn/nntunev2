import { describe, expect, it, vi } from 'vitest';
import { createSleepTimer, type SleepTimer } from './sleepTimer.js';

type Progress =
	| { readonly kind: 'duration'; readonly remainingMs: number }
	| { readonly kind: 'end-of-track' }
	| { readonly kind: 'stop-after-tracks'; readonly remainingTracks: number }
	| null;
type ProgressTimer = SleepTimer & { readonly progress?: Progress };

function harness() {
	const clock = { now: 1_000_000 };
	const onFire = vi.fn();
	const timer: ProgressTimer = createSleepTimer({ now: () => clock.now, onFire });
	return { clock, onFire, timer };
}

function progress(timer: ProgressTimer): Progress | undefined {
	expect(timer, 'Expose a read-only progress snapshot on the existing timer').toHaveProperty('progress');
	return timer.progress;
}

describe('sleep progress from the single existing authority', () => {
	it('SLP-U01 reads elapsed wall time before any tick and clamps without firing', () => {
		const { clock, timer, onFire } = harness();
		timer.start({ kind: 'duration', ms: 90_000 });
		expect(progress(timer)).toEqual({ kind: 'duration', remainingMs: 90_000 });
		clock.now = 1_012_345;
		expect(progress(timer)).toEqual({ kind: 'duration', remainingMs: 77_655 });
		clock.now = 1_089_999;
		expect(progress(timer)).toEqual({ kind: 'duration', remainingMs: 1 });
		clock.now = 1_090_000;
		expect(progress(timer)).toEqual({ kind: 'duration', remainingMs: 0 });
		clock.now = 1_900_000;
		expect(progress(timer)).toEqual({ kind: 'duration', remainingMs: 0 });
		expect(onFire).not.toHaveBeenCalled();
		expect(timer.mode).toEqual({ kind: 'duration', ms: 90_000 });
		expect(timer.tick()).toBe(true);
		expect(progress(timer)).toBeNull();
		expect(onFire).toHaveBeenCalledTimes(1);
	});

	it('SLP-U05 after-N reports remaining natural completions, not original count', () => {
		const { clock, timer, onFire } = harness();
		timer.start({ kind: 'stop-after-tracks', count: 3 });
		expect(progress(timer)).toEqual({ kind: 'stop-after-tracks', remainingTracks: 3 });
		clock.now += 86_400_000;
		expect(timer.tick()).toBe(false);
		expect(timer.trackEnded()).toBe(false);
		expect(progress(timer)).toEqual({ kind: 'stop-after-tracks', remainingTracks: 2 });
		expect(timer.trackEnded()).toBe(false);
		expect(progress(timer)).toEqual({ kind: 'stop-after-tracks', remainingTracks: 1 });
		expect(onFire).not.toHaveBeenCalled();
		expect(timer.trackEnded()).toBe(true);
		expect(progress(timer)).toBeNull();
		expect(timer.tracksElapsed).toBe(3);
		expect(onFire).toHaveBeenCalledTimes(1);
	});

	it('SLP-U08 invalid replacement leaves the original elapsed deadline intact', () => {
		const { clock, timer, onFire } = harness();
		timer.start({ kind: 'duration', ms: 60_000 });
		clock.now += 15_000;
		for (const ms of [0, -1, NaN, Infinity, -Infinity, 1e308 * 60_000]) {
			expect(() => timer.start({ kind: 'duration', ms })).toThrow(RangeError);
			expect(progress(timer)).toEqual({ kind: 'duration', remainingMs: 45_000 });
		}
		for (const count of [0, -1, 1.5, NaN, Infinity]) {
			expect(() => timer.start({ kind: 'stop-after-tracks', count })).toThrow(RangeError);
			expect(progress(timer)).toEqual({ kind: 'duration', remainingMs: 45_000 });
		}
		clock.now += 44_999;
		expect(timer.tick()).toBe(false);
		expect(onFire).not.toHaveBeenCalled();

		clock.now += 1;
		expect(timer.tick()).toBe(true);
		expect(onFire).toHaveBeenCalledTimes(1);
	});
});
