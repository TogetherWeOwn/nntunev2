import type { AudioChannel } from './audioGraph.js';
import type { BrowserPlaybackSource } from './browserPlaybackGrant.js';
import { isNativeAudio, type PlaybackElement } from './playbackElement.js';

/**
 * Starts the next track before the current one ends, so the hand-over has no gap (gapless) or an
 * equal-power overlap (crossfade).
 *
 * An early grant moves the account's lease and cuts the old play's later range reads, so it is only asked
 * for once the whole old track is buffered: every position then stays readable even if the switch never
 * happens. A refused grant changes nothing. A grant that is issued and then dropped (pause, seek, queue edit)
 * leaves the old track playing from its buffer on a replaced play; a read the buffer cannot serve then fails
 * like any lost lease and needs Retry.
 *
 *   idle -> preparing (grant in flight) -> armed (grant held) -> starting (queue switched, new element loading)
 *        -> overlapping (both playing) -> idle
 */

export interface Timing {
	/** Early grant round trip. */
	grantMs: number;
	/** New element created until it can play. */
	readyMs: number;
	/** play() until the first audible frame. */
	playMs: number;
}

export const DEFAULT_TIMING: Timing = { grantMs: 700, readyMs: 2000, playMs: 80 };
const GRANT_GUARD_S = 0.5;
/** A held grant is dropped when a seek moves the end this much further out than the grant lead. */
const HOLD_SLACK_S = 10;
/** Closer to the end than this, the ordinary end handling is as fast as anything here. */
const MIN_REMAINING_S = 0.2;
const BUFFER_TOLERANCE_S = 0.5;
const BUFFER_START_TOLERANCE_S = 0.05;
const MAX_FADE_SHARE = 0.4;

type Playable = Pick<HTMLMediaElement, 'duration' | 'currentTime' | 'playbackRate' | 'paused' | 'ended' | 'seeking' | 'error' | 'buffered'>;

/** Wall-clock seconds until the element's own end, or undefined while its length is unknown. */
export function remainingSeconds({ duration, currentTime, playbackRate }: Pick<Playable, 'duration' | 'currentTime' | 'playbackRate'>): number | undefined {
	if (!(duration > 0) || !Number.isFinite(duration) || !Number.isFinite(currentTime)) return;
	return Math.max(0, duration - currentTime) / (playbackRate > 0 ? playbackRate : 1);
}

/** Whether the whole track is buffered, so no position needs the old play's stream once its lease moves on. */
export function fullyBuffered({ duration, buffered }: Pick<Playable, 'duration' | 'buffered'>): boolean {
	if (!(duration > 0) || !Number.isFinite(duration) || !buffered) return false;
	for (let i = 0; i < buffered.length; i++) {
		if (buffered.start(i) <= BUFFER_START_TOLERANCE_S && buffered.end(i) >= duration - BUFFER_TOLERANCE_S) return true;
	}
	return false;
}

/** Seconds before the old track's end at which each step must begin. */
export function leads(fade: number, timing: Timing) {
	const start = fade + timing.playMs / 1000;
	const commit = start + timing.readyMs / 1000;
	return { start, commit, prepare: commit + timing.grantMs / 1000 + GRANT_GUARD_S };
}

/** The overlap actually used: the setting, shortened for short tracks, and none without a graph to ramp it. */
export function fadeSeconds(crossfadeSeconds: number, duration: number, canFade: boolean): number {
	return canFade && crossfadeSeconds > 0 && duration > 0 ? Math.min(crossfadeSeconds, duration * MAX_FADE_SHARE) : 0;
}

export function blendTiming(timing: Timing, sample: Partial<Timing>): Timing {
	const next = { ...timing };
	for (const key of ['grantMs', 'readyMs', 'playMs'] as const) {
		const value = sample[key];
		if (value !== undefined && Number.isFinite(value)) next[key] = Math.min(5000, Math.max(30, (timing[key] + value) / 2));
	}
	return next;
}

export type Step = { step: 'wait'; seconds?: number } | { step: 'prepare' } | { step: 'commit' } | { step: 'drop' };

/** What to do next for the playing track. `idle` may ask for a grant; `armed` holds one and may switch or drop it. */
export function decide(
	phase: 'idle' | 'armed',
	{ remaining, playing, buffered }: { remaining: number | undefined; playing: boolean; buffered: boolean },
	fade: number, timing: Timing
): Step {
	const lead = leads(fade, timing);
	if (!playing || remaining === undefined) return phase === 'armed' ? { step: 'drop' } : { step: 'wait' };
	if (phase === 'idle') {
		if (!buffered || remaining < MIN_REMAINING_S) return { step: 'wait' };
		return remaining <= lead.prepare ? { step: 'prepare' } : { step: 'wait', seconds: remaining - lead.prepare };
	}
	if (remaining > lead.prepare + HOLD_SLACK_S) return { step: 'drop' };
	return remaining <= lead.commit ? { step: 'commit' } : { step: 'wait', seconds: remaining - lead.commit };
}

export interface Outgoing { audio: HTMLAudioElement; channel?: AudioChannel }
/** Runs on the new element once it is attached; resolves true when it should start playing now. */
export type Gate = (audio: HTMLAudioElement, channel: AudioChannel | undefined) => Promise<boolean>;

export interface TransitionHost<Plan extends { trackId: string }> {
	/** The playing attachment, only while it still owns the transport. */
	outgoing(): Outgoing | undefined;
	/** What a natural end would play next, without side effects. Undefined when playback would stop or repeat. */
	plan(): Plan | undefined;
	/** Advisory grant for the plan's track. `refused` reports a definite refusal; a superseded request reports nothing. */
	grant(plan: Plan, still: () => boolean, refused: () => void): Promise<BrowserPlaybackSource | undefined>;
	/** Switch the queue to the plan, with `gate` guarding the new element's first play. False when nothing changed. */
	switchTo(plan: Plan, grant: BrowserPlaybackSource, gate: Gate): boolean;
}

export interface TransitionOptions {
	crossfadeSeconds: () => number;
	/** Test seam and A/B switch: `globalThis.__nntuneEarlyTransition = false` keeps only the end-of-track advance. */
	disabled?: () => boolean;
	now?: () => number;
	/** Starting estimate of the latencies, refined from every transition. */
	timing?: Timing;
}

const WATCHED_EVENTS = new Set(['timeupdate', 'progress', 'playing', 'seeked', 'ratechange', 'durationchange', 'loadedmetadata', 'pause']);
const playingNow = (audio: Playable) => !audio.paused && !audio.ended && !audio.error;

export function createTransition<Plan extends { trackId: string }>(host: TransitionHost<Plan>, {
	crossfadeSeconds,
	disabled = () => (globalThis as { __nntuneEarlyTransition?: boolean }).__nntuneEarlyTransition === false,
	now = () => performance.now(),
	timing: initialTiming = DEFAULT_TIMING
}: TransitionOptions) {
	type Phase = 'idle' | 'preparing' | 'armed' | 'starting' | 'overlapping';
	let phase: Phase = 'idle';
	let timing = initialTiming;
	let watched: HTMLAudioElement | undefined;
	let waitTimer: ReturnType<typeof setTimeout> | undefined;
	let safetyTimer: ReturnType<typeof setTimeout> | undefined;
	let request = 0;
	let held: { plan: Plan; grant: BrowserPlaybackSource } | undefined;
	let outgoing: Outgoing | undefined;
	let incoming: { audio: HTMLAudioElement; channel?: AudioChannel } | undefined;
	let handoff: HTMLAudioElement | undefined;
	let refusedFor: HTMLAudioElement | undefined;
	let committedAt = 0;
	let gateTimer: ReturnType<typeof setTimeout> | undefined;
	let recheck: (() => void) | undefined;
	let cancelGate: (() => void) | undefined;
	let overlap: AbortController | undefined;

	const mark = (name: string, detail: Record<string, unknown> = {}) => {
		try { performance.mark(`nntune:transition:${name}`, { detail: { ...detail, timing } }); } catch { /* telemetry only */ }
	};
	const fadeFor = (out: Outgoing, channel = out.channel) => fadeSeconds(crossfadeSeconds(), out.audio.duration, !!out.channel && !!channel);

	function drop(): void {
		request += 1;
		held = undefined;
		if (phase === 'preparing' || phase === 'armed') phase = 'idle';
	}

	function evaluate(): void {
		if (phase !== 'idle' && phase !== 'armed') return;
		clearTimeout(waitTimer);
		const out = host.outgoing();
		if (!out || out.audio !== watched || disabled()) return drop();
		const { audio } = out;
		if (refusedFor === audio) return;
		const next = decide(phase, { remaining: remainingSeconds(audio), playing: playingNow(audio), buffered: fullyBuffered(audio) },
			fadeFor(out), timing);
		if (next.step === 'drop') drop();
		else if (next.step === 'prepare') prepare(out);
		else if (next.step === 'commit') commit(out);
		else if (next.seconds !== undefined) waitTimer = setTimeout(evaluate, Math.max(20, next.seconds * 1000));
	}

	function prepare(out: Outgoing): void {
		const plan = host.plan();
		if (!plan) return;
		phase = 'preparing';
		const mine = ++request;
		const asked = now();
		const still = () => phase === 'preparing' && request === mine && host.outgoing()?.audio === out.audio && playingNow(out.audio);
		let refused = false;
		const fail = () => {
			if (request !== mine) return;
			request += 1;
			phase = 'idle';
			refusedFor = out.audio;
			mark('refused');
		};
		try {
			host.grant(plan, still, () => { refused = true; }).then((grant) => {
				if (!still()) return;
				if (!grant) return refused ? fail() : drop();
				timing = blendTiming(timing, { grantMs: now() - asked });
				held = { plan, grant };
				phase = 'armed';
				evaluate();
			}, fail);
		} catch {
			fail();
		}
	}

	function commit(out: Outgoing): void {
		const entry = held;
		const plan = host.plan();
		if (!entry || !plan || plan.trackId !== entry.grant.trackId || !entry.grant.isCurrent()) return drop();
		held = undefined;
		phase = 'starting';
		outgoing = out;
		handoff = out.audio;
		committedAt = now();
		let switched = false;
		try { switched = host.switchTo(plan, entry.grant, gate); } catch { /* treated as not switched */ }
		handoff = undefined;
		if (!switched) {
			outgoing = undefined;
			phase = 'idle';
			refusedFor = out.audio;
			return mark('not-switched');
		}
		mark('committed');
		const lifetime = overlap = new AbortController();
		// Before the new element plays, the old one ending (or failing) means "start now"; afterwards it means "done".
		const gone = () => (phase === 'starting' ? recheck?.() : settle());
		out.audio.addEventListener('ended', gone, { signal: lifetime.signal });
		out.audio.addEventListener('error', gone, { signal: lifetime.signal });
		out.audio.addEventListener('pause', () => { if (!out.audio.ended) gone(); }, { signal: lifetime.signal });
		// A switch that never reaches the gate must not strand the old element.
		safetyTimer = setTimeout(settle, ((remainingSeconds(out.audio) ?? 0) + 3) * 1000);
	}

	const gate: Gate = (audio, channel) => new Promise<boolean>((resolve) => {
		const out = outgoing;
		if (phase !== 'starting' || !out) return resolve(false);
		incoming = { audio, channel };
		const finish = (go: boolean) => {
			clearTimeout(gateTimer);
			recheck = cancelGate = undefined;
			resolve(go);
		};
		cancelGate = () => finish(false);
		const check = () => {
			clearTimeout(gateTimer);
			if (phase !== 'starting') return finish(false);
			if (audio.error) return finish(false);
			const fade = fadeFor(out, channel);
			const remaining = remainingSeconds(out.audio);
			const start = leads(fade, timing).start;
			if (remaining !== undefined && remaining > start && !out.audio.ended && !out.audio.paused && !out.audio.error) {
				gateTimer = setTimeout(check, Math.min(100, Math.max(5, (remaining - start) * 1000)));
				return;
			}
			phase = 'overlapping';
			finish(true);
			startOverlap(out, audio, channel, fade);
		};
		recheck = check;
		// An element that was only told to load metadata would fetch its first seconds after play(), a gap of its own.
		try { audio.preload = 'auto'; } catch { /* readiness only */ }
		audio.addEventListener('canplay', () => { timing = blendTiming(timing, { readyMs: now() - committedAt }); }, { once: true });
		check();
	});

	function startOverlap(out: Outgoing, audio: HTMLAudioElement, channel: AudioChannel | undefined, fade: number): void {
		const lifetime = overlap!;
		const playRequested = now();
		const stop = () => settle();
		for (const type of ['pause', 'seeking', 'error', 'ended'] as const) audio.addEventListener(type, stop, { signal: lifetime.signal });
		// The old tail is still audible, so a volume change or mute must reach it as well.
		audio.addEventListener('volumechange', () => {
			out.audio.volume = audio.volume;
			out.audio.muted = audio.muted;
		}, { signal: lifetime.signal });
		audio.addEventListener('playing', () => {
			timing = blendTiming(timing, { playMs: now() - playRequested });
			const left = remainingSeconds(out.audio) ?? 0;
			if (fade > 0 && out.channel && channel && left > 0.1) {
				const seconds = Math.min(fade, left);
				out.channel.fadeOut(seconds);
				channel.fadeIn(seconds);
			} else {
				channel?.snap(1);
			}
			mark('overlap', { fade, left });
		}, { once: true, signal: lifetime.signal });
		clearTimeout(safetyTimer);
		safetyTimer = setTimeout(settle, ((remainingSeconds(out.audio) ?? 0) + 3) * 1000);
	}

	/** Finish everything now: the old element is retired and the new one plays alone at full level. */
	function settle(): void {
		const out = outgoing;
		clearTimeout(waitTimer);
		clearTimeout(safetyTimer);
		cancelGate?.();
		overlap?.abort();
		overlap = undefined;
		drop();
		if (!out) return;
		outgoing = undefined;
		phase = 'idle';
		incoming?.channel?.snap(1);
		incoming = undefined;
		const { audio, channel } = out;
		channel?.disconnect();
		try {
			audio.pause();
			audio.removeAttribute('src');
			audio.load();
			audio.remove();
		} catch { /* the element is retired either way */ }
		mark('settled');
	}

	let holder: HTMLElement | undefined;
	return {
		/** Follow the playing element until `signal` aborts. The caller reports its media events to `observe`. */
		watch(audio: HTMLAudioElement, signal: AbortSignal): void {
			watched = audio;
			refusedFor = undefined;
			signal.addEventListener('abort', () => {
				if (watched !== audio) return;
				watched = undefined;
				clearTimeout(waitTimer);
				if (phase === 'preparing' || phase === 'armed') drop();
			}, { once: true });
			evaluate();
		},
		observe(type: string): void {
			if (WATCHED_EVENTS.has(type)) evaluate();
		},
		/** Hand over the grant already held for `trackId`, once. */
		claim(trackId: string): BrowserPlaybackSource | undefined {
			const entry = held;
			if (!entry || entry.grant.trackId !== trackId || !entry.grant.isCurrent()) return;
			drop();
			return entry.grant;
		},
		/** Whether the audio is being handed over or is still playing out its tail. */
		keeps: (audio: PlaybackElement) => audio === handoff || audio === outgoing?.audio,
		/** Whether a new element attached now starts faded out, because it will be crossfaded in. */
		get silentStart(): boolean { return phase === 'starting' && !!outgoing?.channel && crossfadeSeconds() > 0; },
		/** Keep a retired element in the document, where removal would pause it. Call from its detach cleanup. */
		adopt(audio: PlaybackElement): void {
			if (!isNativeAudio(audio) || audio !== outgoing?.audio || typeof document === 'undefined') return;
			try {
				holder ??= Object.assign(document.createElement('div'), { hidden: true });
				audio.dataset.retiring = '';
				if (!holder.isConnected) document.body.append(holder);
				holder.append(audio);
			} catch { /* the tail is lost, the new track is unaffected */ }
		},
		settle,
		get phase(): Phase { return phase; }
	};
}
