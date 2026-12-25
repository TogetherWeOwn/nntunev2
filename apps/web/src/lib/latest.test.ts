import { expect, it, vi } from 'vitest';
import { captureSystemActions, setup } from './player/fixtures/browserPlayback.js';
import { attempt, claimPause, claimPlay, currentTurn, endAttempts, onAttemptEnd, sendControl } from './latest.js';

/** Plays song `index`, then reports whether a Play that was already waiting is still wanted after `act`. */
async function stillWanted(index: number, act: (player: ReturnType<typeof setup>) => unknown) {
	const kit = setup();
	await kit.play(index);
	Object.assign(kit.media.audio!, { seekable: { length: 1, start: () => 0, end: () => 120 } });
	kit.media.audio!.dispatchEvent(new Event('playing'));
	const waiting = claimPlay();
	await act(kit);
	return waiting();
}

it.each<[string, number, (kit: ReturnType<typeof setup>) => unknown]>([
	['Pause', 0, ({ media }) => media.pauseCurrent()],
	['Play', 0, ({ media }) => { media.audio!.pause(); Object.assign(media.audio!, { paused: true }); return media.playCurrent(); }],
	['Next', 0, ({ media }) => media.nextFromQueue()],
	['Previous', 1, ({ media }) => media.previousFromTransport()],
	['Previous that restarts the song', 0, ({ media }) => { media.audio!.currentTime = 10; media.previousFromTransport(); }],
	['Restart', 0, ({ media }) => media.restart()],
	['Retry', 0, ({ media }) => { Object.assign(media.audio!, { error: { code: 2 } }); media.audio!.dispatchEvent(new Event('error')); return media.retryCurrent(); }]
])('%s overtakes a waiting Play', async (_, index, act) => {
	expect(await stillWanted(index, act)).toBe(false);
});

it.each([['pause', 0], ['nexttrack', 0], ['previoustrack', 1]] as const)('the system %s control overtakes a waiting Play', async (action, index) => {
	const actions = captureSystemActions();
	expect(await stillWanted(index, () => actions.get(action)!())).toBe(false);
});

it.each<[string, number, (kit: ReturnType<typeof setup>) => unknown]>([
	['the audio pausing by itself', 0, ({ media }) => media.audio!.dispatchEvent(new Event('pause'))],
	['Next with nothing after it', 1, ({ media }) => media.nextFromQueue()],
	['Previous with nothing before it', 0, ({ media }) => media.previousFromTransport()],
	['Play while this song already plays', 0, ({ media }) => media.playCurrent()],
	['a seek', 0, ({ media }) => media.jump('forward')]
])('%s leaves a waiting Play wanted', async (_, index, act) => {
	expect(await stillWanted(index, act)).toBe(true);
});

it('the sleep timer’s pause leaves a waiting Play wanted', async () => {
	vi.useFakeTimers();
	try {
		const kit = setup();
		await kit.play(0);
		kit.media.sleepTimer.start({ kind: 'duration', ms: 60_000 }, 'Sleep');
		const waiting = claimPlay();
		await vi.advanceTimersByTimeAsync(61_000);
		expect(kit.media.audio!.pause).toHaveBeenCalled();
		expect(waiting()).toBe(true);
	} finally { vi.useRealTimers(); }
});

it.each([['Next', 'nextFromQueue'], ['Previous', 'previousFromTransport']] as const)('%s ignored while an earlier control still loads its song leaves a waiting Play wanted', async (_, control) => {
	const { media, play, delayGrant } = setup();
	await play(control === 'nextFromQueue' ? 0 : 1);
	const grant = delayGrant();
	media[control]();
	await grant.started;
	const waiting = claimPlay();
	media[control]();
	expect(waiting()).toBe(true);
	grant.reply(undefined);
});

it('a control sent to another device counts from its press, once it works', async () => {
	const waiting = claimPlay(), control = sendControl();
	expect(waiting()).toBe(true);
	control.worked();
	expect(waiting()).toBe(false);
});

it('a control sent to another device overtakes nothing when it fails, or when something newer was chosen', async () => {
	const waiting = claimPlay(), failed = sendControl();
	failed.finish();
	expect(waiting()).toBe(true);
	const slow = sendControl(), newer = claimPlay();
	slow.worked();
	expect(newer()).toBe(true);
	expect(slow.isLatest()).toBe(false);
});

it('waits for newer controls only, and gives up after a while', async () => {
	vi.useFakeTimers();
	try {
		const older = sendControl(), waiting = claimPlay();
		await expect(waiting.settled(100)).resolves.toBe(true);
		const first = sendControl(), answered = waiting.settled(100);
		const second = sendControl();
		first.finish();
		second.finish();
		await expect(answered).resolves.toBe(true);
		const stuck = sendControl(), late = waiting.settled(100);
		await vi.advanceTimersByTimeAsync(100);
		await expect(late).resolves.toBe(false);
		stuck.finish();
		older.finish();
		expect(waiting()).toBe(true);
	} finally { vi.useRealTimers(); }
});

it('a control knows which presses of Play may still make a sound', async () => {
	const older = Promise.withResolvers<void>(), newer = Promise.withResolvers<void>(), ended = vi.fn();
	const stop = onAttemptEnd(ended);
	claimPlay();
	const first = attempt(older.promise), control = sendControl();
	expect([control.trying(false), control.trying(true)]).toEqual([false, true]);
	claimPlay();
	const second = attempt(newer.promise);
	expect(control.trying(false)).toBe(true);
	newer.reject(new Error('failed'));
	await expect(second).rejects.toThrow('failed');
	expect([control.trying(false), control.trying(true)]).toEqual([false, true]);
	older.resolve();
	await first;
	expect(control.trying(true)).toBe(false);
	expect(ended).toHaveBeenCalledTimes(2);
	stop();
});

it('a song that fails without its play() settling ends its own press, not a newer one', () => {
	const control = sendControl();
	claimPlay();
	void attempt(new Promise(() => {}));
	const failed = currentTurn();
	claimPlay();
	void attempt(new Promise(() => {}));
	endAttempts(failed);
	expect(control.trying(false)).toBe(true);
	endAttempts(currentTurn());
	expect(control.trying(true)).toBe(false);
});

it('a control tells a pause pressed since from a press of Play', () => {
	const control = sendControl();
	claimPlay();
	expect(control.pausedSince()).toBe(false);
	claimPause();
	expect([control.pausedSince(), control.isLatest()]).toEqual([true, false]);
	expect(sendControl().pausedSince()).toBe(false);
});
