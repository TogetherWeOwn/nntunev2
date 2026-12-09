import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import type { AudioChannel } from './audioGraph.js';
import type { BrowserPlaybackSource } from './browserPlaybackGrant.js';
import {
	blendTiming, createTransition, decide, fadeSeconds, fullyBuffered, leads, remainingSeconds, type Gate
} from './transition.js';

beforeEach(() => { vi.useFakeTimers(); });
afterEach(() => { vi.useRealTimers(); });

// Pinned so the lead-time arithmetic below stays readable; the shipped defaults are tuned on the real stream.
const timing = { grantMs: 700, readyMs: 400, playMs: 80 };
const ready = { remaining: 1, playing: true, buffered: true };

test('decisions follow the buffer, the lead times and the held grant', () => {
	const gapless = leads(0, timing);
	expect(gapless.prepare).toBeCloseTo(0.08 + 0.4 + 0.7 + 0.5, 6);
	// Nothing is asked for before the whole old track is buffered, or too far from the end.
	expect(decide('idle', { ...ready, buffered: false, remaining: 1 }, 0, timing)).toEqual({ step: 'wait' });
	expect(decide('idle', { ...ready, remaining: 30 }, 0, timing)).toEqual({ step: 'wait', seconds: 30 - gapless.prepare });
	expect(decide('idle', { ...ready, remaining: gapless.prepare }, 0, timing)).toEqual({ step: 'prepare' });
	expect(decide('idle', { ...ready, remaining: 0.1 }, 0, timing)).toEqual({ step: 'wait' });
	expect(decide('idle', { ...ready, playing: false }, 0, timing)).toEqual({ step: 'wait' });
	// A held grant is switched in at its lead, and dropped when the track stops or a seek moves the end far away.
	expect(decide('armed', { ...ready, remaining: gapless.commit }, 0, timing)).toEqual({ step: 'commit' });
	expect(decide('armed', { ...ready, remaining: 1.5 }, 0, timing)).toEqual({ step: 'wait', seconds: 1.5 - gapless.commit });
	expect(decide('armed', { ...ready, playing: false }, 0, timing)).toEqual({ step: 'drop' });
	expect(decide('armed', { ...ready, remaining: 90 }, 0, timing)).toEqual({ step: 'drop' });
	// A crossfade moves every lead out by its length.
	expect(leads(8, timing).start).toBeCloseTo(8.08, 6);
});

test('time and buffer readings', () => {
	const range = (start: number, end: number) => ({ length: 1, start: () => start, end: () => end }) as unknown as TimeRanges;
	expect(remainingSeconds({ duration: 100, currentTime: 90, playbackRate: 2 })).toBe(5);
	expect(remainingSeconds({ duration: Infinity, currentTime: 1, playbackRate: 1 })).toBeUndefined();
	expect(remainingSeconds({ duration: Number.NaN, currentTime: 1, playbackRate: 1 })).toBeUndefined();
	expect(fullyBuffered({ duration: 100, buffered: range(0, 100) })).toBe(true);
	expect(fullyBuffered({ duration: 100, buffered: range(0.04, 99.7) })).toBe(true);
	expect(fullyBuffered({ duration: 100, buffered: range(0, 95) })).toBe(false);
	// The stretch from the playhead to the end is not enough: a seek or restart would need the old play's stream.
	expect(fullyBuffered({ duration: 100, buffered: range(80, 100) })).toBe(false);
	expect(fullyBuffered({ duration: 100, buffered: range(0.5, 100) })).toBe(false);
	expect(fullyBuffered({ duration: Infinity, buffered: range(0, 100) })).toBe(false);
	expect(fullyBuffered({ duration: 100, buffered: { length: 2, start: (i: number) => [0, 60][i]!, end: (i: number) => [40, 100][i]! } as unknown as TimeRanges })).toBe(false);
	expect(fadeSeconds(8, 100, true)).toBe(8);
	expect(fadeSeconds(8, 10, true)).toBe(4);
	expect(fadeSeconds(8, 100, false)).toBe(0);
	expect(blendTiming(timing, { grantMs: 100 }).grantMs).toBe(400);
});

class FakeAudio extends EventTarget {
	paused = false; ended = false; seeking = false; error = null; playbackRate = 1; currentTime = 0; volume = 1; muted = false; preload = 'metadata';
	buffered = { length: 1, start: () => 0, end: () => 200 };
	pause = vi.fn(() => { this.paused = true; });
	load = vi.fn();
	remove = vi.fn();
	removeAttribute = vi.fn();
	constructor(public duration = 200) { super(); }
	get element() { return this as unknown as HTMLAudioElement; }
	emit(type: string) { this.dispatchEvent(new Event(type)); }
}

const fakeChannel = () => ({ fadeIn: vi.fn(), fadeOut: vi.fn(), snap: vi.fn(), disconnect: vi.fn() }) satisfies AudioChannel;
const source = (trackId: string): BrowserPlaybackSource => ({ streamUrl: `/media/${trackId}`, trackId, playId: `play-${trackId}`, isCurrent: () => true });

function setup({ crossfade = 0, granted = true, plan = true } = {}) {
	const old = new FakeAudio();
	const oldChannel = crossfade ? fakeChannel() : undefined;
	let attached: FakeAudio = old;
	const gates: { gate: Gate; result: Promise<boolean> }[] = [];
	const created: { audio: FakeAudio; channel?: ReturnType<typeof fakeChannel>; silent: boolean }[] = [];
	let transition!: ReturnType<typeof createTransition>;
	const host = {
		outgoing: () => ({ audio: attached.element, channel: attached === old ? oldChannel : undefined }),
		plan: vi.fn(() => (plan ? { trackId: 'next' } : undefined)),
		grant: vi.fn(async (_plan: unknown, _still: () => boolean, refused: () => void) => {
			await Promise.resolve();
			if (!granted) { refused(); return undefined; }
			return source('next');
		}),
		switchTo: vi.fn((_plan: unknown, _grant: BrowserPlaybackSource, gate: Gate) => {
			// The new element attaches after the queue switch, as the controller's flush would do.
			const next = new FakeAudio(), channel = crossfade ? fakeChannel() : undefined;
			attached = next;
			created.push({ audio: next, channel, silent: transition.silentStart });
			gates.push({ gate, result: gate(next.element, channel) });
			return true;
		})
	};
	transition = createTransition(host, { crossfadeSeconds: () => crossfade, timing });
	const lifetime = new AbortController();
	transition.watch(old.element, lifetime.signal);
	for (const type of ['timeupdate', 'progress', 'playing', 'seeked', 'ratechange', 'durationchange', 'loadedmetadata', 'pause']) {
		old.addEventListener(type, () => transition.observe(type), { signal: lifetime.signal });
	}
	/** Play the old element forward, delivering the timeupdate events the browser would. */
	const play = async (seconds: number) => {
		for (let spent = 0; spent < seconds; spent += 0.25) {
			if (!old.paused && !old.ended) old.currentTime = Math.min(old.duration, old.currentTime + 0.25);
			old.emit('timeupdate');
			await vi.advanceTimersByTimeAsync(250);
		}
	};
	return { old, oldChannel, host, transition, play, gates, created, lifetime };
}

test('gapless: one early grant, the old element plays out its tail, then the new one takes over', async () => {
	const { old, host, transition, play, gates } = setup();
	old.currentTime = 150;
	await play(40);
	expect(host.grant).not.toHaveBeenCalled();
	await play(8.5);
	// Buffered to the end and inside the lead: exactly one advisory request.
	expect(host.grant).toHaveBeenCalledOnce();
	expect(transition.phase).toBe('armed');
	await play(1.2);
	expect(host.switchTo).toHaveBeenCalledOnce();
	expect(transition.phase).toBe('starting');
	expect(transition.keeps(old.element)).toBe(true);
	const [{ gate, result }] = gates;
	expect(gate).toBeTypeOf('function');
	await play(0.25);
	await expect(result).resolves.toBe(true);
	expect(transition.phase).toBe('overlapping');
	// Nothing paused the old element while it finished.
	expect(old.pause).not.toHaveBeenCalled();
	await play(2);
	old.ended = true;
	old.emit('ended');
	expect(transition.phase).toBe('idle');
	expect(old.pause).toHaveBeenCalledOnce();
	expect(old.remove).toHaveBeenCalledOnce();
	expect(transition.keeps(old.element)).toBe(false);
});

test('without a buffered end nothing is requested and the ordinary end of track stays in charge', async () => {
	const { old, host, play } = setup();
	old.buffered = { length: 1, start: () => 0, end: () => 180 };
	old.currentTime = 190;
	await play(9);
	expect(host.grant).not.toHaveBeenCalled();
	expect(host.switchTo).not.toHaveBeenCalled();
});

test('a buffer that no longer holds the start of the track blocks the early grant', async () => {
	const { old, host, play } = setup();
	old.buffered = { length: 1, start: () => 120, end: () => 200 };
	old.currentTime = 197;
	await play(2.5);
	expect(host.grant).not.toHaveBeenCalled();
});

test('a grant dropped after it was issued switches nothing, leaves the old element playing, and is only asked for again near the end', async () => {
	const { old, host, transition, play } = setup();
	old.currentTime = 198.3;
	await play(0.25);
	expect(transition.phase).toBe('armed');
	expect(host.grant).toHaveBeenCalledOnce();
	old.currentTime = 20;
	old.emit('timeupdate');
	expect(transition.phase).toBe('idle');
	expect(transition.claim('next')).toBeUndefined();
	expect([host.switchTo.mock.calls.length, old.pause.mock.calls.length]).toEqual([0, 0]);
	await play(5);
	expect(host.grant).toHaveBeenCalledOnce();
	old.currentTime = 198;
	await play(1);
	expect(host.grant).toHaveBeenCalledTimes(2);
});

test('a refused early grant changes nothing and is not asked for again', async () => {
	const { old, host, transition, play } = setup({ granted: false });
	old.currentTime = 197;
	await play(2);
	expect(host.grant).toHaveBeenCalledOnce();
	await play(0.75);
	expect(host.grant).toHaveBeenCalledOnce();
	expect(host.switchTo).not.toHaveBeenCalled();
	expect(transition.phase).toBe('idle');
	expect(old.pause).not.toHaveBeenCalled();
	expect(transition.claim('next')).toBeUndefined();
});

test('repeat-one, a stopped queue end and a disabled switch never ask for a grant', async () => {
	const none = setup({ plan: false });
	none.old.currentTime = 197;
	await none.play(2.5);
	expect(none.host.grant).not.toHaveBeenCalled();
	vi.stubGlobal('__nntuneEarlyTransition', false);
	const off = setup();
	off.old.currentTime = 197;
	await off.play(2.5);
	expect(off.host.grant).not.toHaveBeenCalled();
	vi.unstubAllGlobals();
});

test('a held grant is handed to the ordinary end of track once, and pausing drops it', async () => {
	const held = setup();
	held.old.currentTime = 198.3;
	await held.play(0.25);
	expect(held.transition.phase).toBe('armed');
	expect(held.transition.claim('other')).toBeUndefined();
	expect(held.transition.claim('next')?.trackId).toBe('next');
	expect(held.transition.claim('next')).toBeUndefined();
	expect(held.transition.phase).toBe('idle');

	const paused = setup();
	paused.old.currentTime = 198.3;
	await paused.play(0.25);
	paused.old.paused = true;
	paused.transition.settle();
	expect(paused.transition.claim('next')).toBeUndefined();
	await paused.play(2);
	expect(paused.host.switchTo).not.toHaveBeenCalled();
});

test('crossfade: the new element starts silent, both ramp for the overlap, and the fade ends with the old track', async () => {
	const { old, oldChannel, host, transition, play, created } = setup({ crossfade: 6 });
	old.currentTime = 150;
	await play(43);
	// Seven seconds out is inside the grant lead (6 s fade plus latencies) but not yet the switch lead.
	expect(host.grant).toHaveBeenCalledOnce();
	expect(host.switchTo).not.toHaveBeenCalled();
	await play(1);
	expect(host.switchTo).toHaveBeenCalledOnce();
	expect(transition.phase).toBe('overlapping');
	const [{ audio: next, channel, silent }] = created as [(typeof created)[number]];
	// A new element attached for a crossfade must start at zero, or its first frames would be heard at full level.
	expect(silent).toBe(true);
	expect(oldChannel!.fadeOut).not.toHaveBeenCalled();
	// The ramps begin when the new element is actually heard, over the same stretch, ending with the old track.
	const left = old.duration - old.currentTime;
	next.emit('playing');
	const [outSeconds] = oldChannel!.fadeOut.mock.calls[0]!, [inSeconds] = channel!.fadeIn.mock.calls[0]!;
	expect(outSeconds).toBe(inSeconds);
	expect(outSeconds).toBeCloseTo(Math.min(6, left), 1);
	expect(old.pause).not.toHaveBeenCalled();
	// The old tail is still audible, so the listener's volume change reaches it too, and the new element was told to buffer ahead.
	expect(next.preload).toBe('auto');
	next.volume = 0.4;
	next.muted = true;
	next.emit('volumechange');
	expect([old.volume, old.muted]).toEqual([0.4, true]);
	await play(left + 0.5);
	old.ended = true;
	old.emit('ended');
	expect(transition.phase).toBe('idle');
	expect(channel!.snap).toHaveBeenCalledWith(1);
	expect(oldChannel!.disconnect).toHaveBeenCalledOnce();
});

test('skipping or pausing during a crossfade completes it at once, and doing it twice is harmless', async () => {
	const { old, oldChannel, transition, play, created } = setup({ crossfade: 6 });
	old.currentTime = 150;
	await play(44);
	expect(transition.phase).toBe('overlapping');
	const { channel } = created[0]!;
	transition.settle();
	expect(transition.phase).toBe('idle');
	expect(channel!.snap).toHaveBeenCalledWith(1);
	expect(oldChannel!.disconnect).toHaveBeenCalledOnce();
	expect(old.pause).toHaveBeenCalledOnce();
	transition.settle();
	expect(old.pause).toHaveBeenCalledOnce();
});

test('pausing before the new element has started stops the hand-over without starting it', async () => {
	const { old, transition, play, gates } = setup();
	old.currentTime = 197;
	await play(2.75);
	expect(transition.phase).toBe('starting');
	transition.settle();
	await expect(gates[0]!.result).resolves.toBe(false);
	expect(transition.phase).toBe('idle');
});
