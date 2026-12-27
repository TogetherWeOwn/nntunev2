import { describe, expect, it, vi } from 'vitest';
import { createSleepTimer, type SleepTimerMode } from './sleepTimer.js';

function harness() {
	const state = { now: 1_000_000 };
	const onFire = vi.fn();
	const timer = createSleepTimer({ now: () => state.now, onFire });
	return { state, onFire, timer };
}

function duration(ms: number): SleepTimerMode {
	return { kind: 'duration', ms };
}

describe('sleep timer duration mode', () => {
	it('does not fire before the deadline', () => {
		const { state, onFire, timer } = harness();
		timer.start(duration(15 * 60_000));

		expect(timer.tick(state.now + 14 * 60_000)).toBe(false);
		expect(onFire).not.toHaveBeenCalled();
		expect(timer.mode).toEqual(duration(15 * 60_000));
	});

	it('fires exactly once at the deadline via the injected clock', () => {
		const { state, onFire, timer } = harness();
		timer.start(duration(60_000));

		state.now += 60_000;
		expect(timer.tick()).toBe(true);
		expect(onFire).toHaveBeenCalledTimes(1);
		expect(timer.mode).toBeNull();

		state.now += 60_000;
		expect(timer.tick()).toBe(false);
		expect(timer.trackEnded()).toBe(false);
		expect(onFire).toHaveBeenCalledTimes(1);
	});

	it('ignores track ends without counting them', () => {
		const { state, onFire, timer } = harness();
		timer.start(duration(60_000));

		expect(timer.trackEnded()).toBe(false);
		expect(timer.trackEnded()).toBe(false);
		expect(timer.tracksElapsed).toBe(0);
		expect(onFire).not.toHaveBeenCalled();

		state.now += 60_000;
		expect(timer.tick()).toBe(true);
		expect(onFire).toHaveBeenCalledTimes(1);
	});
});

describe('sleep timer end-of-track mode', () => {
	it('fires on the first track end', () => {
		const { onFire, timer } = harness();
		timer.start({ kind: 'end-of-track' });

		expect(timer.trackEnded()).toBe(true);
		expect(onFire).toHaveBeenCalledTimes(1);
		expect(timer.mode).toBeNull();
	});

	it('never fires from wall-clock ticks alone', () => {
		const { state, onFire, timer } = harness();
		timer.start({ kind: 'end-of-track' });

		expect(timer.tick(state.now + 24 * 3_600_000)).toBe(false);
		expect(onFire).not.toHaveBeenCalled();
		expect(timer.mode).toEqual({ kind: 'end-of-track' });
	});
});

describe('sleep timer stop-after-N mode', () => {
	it('fires on the Nth end and counts the earlier ones', () => {
		const { onFire, timer } = harness();
		timer.start({ kind: 'stop-after-tracks', count: 3 });

		expect(timer.trackEnded()).toBe(false);
		expect(timer.tracksElapsed).toBe(1);
		expect(timer.trackEnded()).toBe(false);
		expect(timer.tracksElapsed).toBe(2);
		expect(onFire).not.toHaveBeenCalled();

		expect(timer.trackEnded()).toBe(true);
		expect(onFire).toHaveBeenCalledTimes(1);
		expect(timer.mode).toBeNull();
	});
});

describe('sleep timer cancel and re-arm', () => {
	it('cancel disarms a duration timer so the deadline passes silently', () => {
		const { state, onFire, timer } = harness();
		timer.start(duration(1_000));
		timer.cancel();

		expect(timer.mode).toBeNull();
		state.now += 60_000;
		expect(timer.tick()).toBe(false);
		expect(onFire).not.toHaveBeenCalled();
	});

	it('start replaces an armed timer and resets its progress', () => {
		const { state, onFire, timer } = harness();
		timer.start({ kind: 'stop-after-tracks', count: 5 });
		timer.trackEnded();
		timer.trackEnded();
		expect(timer.tracksElapsed).toBe(2);

		state.now += 12_000;
		timer.start(duration(30_000));
		expect(timer.mode).toEqual(duration(30_000));
		expect(timer.progress).toEqual({ kind: 'duration', remainingMs: 30_000 });
		expect(timer.tracksElapsed).toBe(0);

		state.now += 30_000;
		expect(timer.tick()).toBe(true);
		expect(onFire).toHaveBeenCalledTimes(1);
	});
});

describe('sleep timer validation', () => {
	it.each([[0], [-1], [Number.NaN], [Number.POSITIVE_INFINITY]])(
		'rejects a duration of %s ms with RangeError',
		(ms) => {
			const { timer } = harness();

			expect(() => timer.start(duration(ms))).toThrow(RangeError);
			expect(timer.mode).toBeNull();
		}
	);
});
