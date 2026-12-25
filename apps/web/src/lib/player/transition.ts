import type { AudioChannel } from './audioGraph.js';
import type { BrowserPlaybackSource } from './browserPlaybackGrant.js';
import { isNativeAudio, type PlaybackElement } from './playbackElement.js';

export interface Timing {
	grantMs: number;
	readyMs: number;
	playMs: number;
}

export const DEFAULT_TIMING: Timing = { grantMs: 700, readyMs: 2000, playMs: 80 };
const GRANT_GUARD_S = 0.5;
const HOLD_SLACK_S = 10;
const MIN_REMAINING_S = 0.2;
const BUFFER_TOLERANCE_S = 0.5;
const BUFFER_START_TOLERANCE_S = 0.05;
const MAX_FADE_SHARE = 0.4;

type Playable = Pick<HTMLMediaElement, 'duration' | 'currentTime' | 'playbackRate' | 'paused' | 'ended' | 'seeking' | 'error' | 'buffered'>;

export function remainingSeconds({ duration, currentTime, playbackRate }: Pick<Playable, 'duration' | 'currentTime' | 'playbackRate'>): number | undefined {
	if (!(duration > 0) || !Number.isFinite(duration) || !Number.isFinite(currentTime)) return;
	return Math.max(0, duration - currentTime) / (playbackRate > 0 ? playbackRate : 1);
}

export function fullyBuffered({ duration, buffered }: Pick<Playable, 'duration' | 'buffered'>): boolean {
	if (!(duration > 0) || !Number.isFinite(duration) || !buffered) return false;
	for (let i = 0; i < buffered.length; i++) {
		if (buffered.start(i) <= BUFFER_START_TOLERANCE_S && buffered.end(i) >= duration - BUFFER_TOLERANCE_S) return true;
	}
	return false;
}

export function leads(fade: number, timing: Timing) {
	const start = fade + timing.playMs / 1000;
	const commit = start + timing.readyMs / 1000;
	return { start, commit, prepare: commit + timing.grantMs / 1000 + GRANT_GUARD_S };
}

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
export type Gate = (audio: HTMLAudioElement, channel: AudioChannel | undefined) => Promise<boolean>;

export interface TransitionHost<Plan extends { trackId: string }> {
	outgoing(): Outgoing | undefined;
	plan(): Plan | undefined;
	grant(plan: Plan, still: () => boolean, refused: () => void): Promise<BrowserPlaybackSource | undefined>;
	switchTo(plan: Plan, grant: BrowserPlaybackSource, gate: Gate): boolean;
}

export interface TransitionOptions {
	crossfadeSeconds: () => number;
	disabled?: () => boolean;
	now?: () => number;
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
	let preparing: { trackId: string; done: Promise<void> } | undefined;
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
		try { performance.mark(`nntune:transition:${name}`, { detail: { ...detail, timing } }); } catch {}
	};
	const fadeFor = (out: Outgoing, channel = out.channel) => fadeSeconds(crossfadeSeconds(), out.audio.duration, !!out.channel && !!channel);

	function drop(): void {
		request += 1;
		preparing = undefined;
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
		// A native end can fire timeupdate and pause before ended claims the grant.
		if (phase === 'armed' && audio.ended && !audio.error) return;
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
		const still = () => phase === 'preparing' && request === mine && host.outgoing()?.audio === out.audio &&
			!out.audio.error && (!out.audio.paused || out.audio.ended);
		let refused = false;
		const fail = () => {
			if (request !== mine) return;
			drop();
			refusedFor = out.audio;
			mark('refused');
		};
		try {
			const done = host.grant(plan, still, () => { refused = true; }).then((grant) => {
				if (request !== mine) return;
				if (!still()) return drop();
				if (!grant) return refused ? fail() : drop();
				preparing = undefined;
				timing = blendTiming(timing, { grantMs: now() - asked });
				held = { plan, grant };
				phase = 'armed';
				evaluate();
			}, fail);
			preparing = { trackId: plan.trackId, done };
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
		try { switched = host.switchTo(plan, entry.grant, gate); } catch {}
		handoff = undefined;
		if (!switched) {
			outgoing = undefined;
			phase = 'idle';
			refusedFor = out.audio;
			return mark('not-switched');
		}
		mark('committed');
		const lifetime = overlap = new AbortController();
		const gone = () => (phase === 'starting' ? recheck?.() : settle());
		out.audio.addEventListener('ended', gone, { signal: lifetime.signal });
		out.audio.addEventListener('error', gone, { signal: lifetime.signal });
		out.audio.addEventListener('pause', () => { if (!out.audio.ended) gone(); }, { signal: lifetime.signal });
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
		try { audio.preload = 'auto'; } catch {}
		audio.addEventListener('canplay', () => { timing = blendTiming(timing, { readyMs: now() - committedAt }); }, { once: true });
		check();
	});

	function startOverlap(out: Outgoing, audio: HTMLAudioElement, channel: AudioChannel | undefined, fade: number): void {
		const lifetime = overlap!;
		const playRequested = now();
		const stop = () => settle();
		for (const type of ['pause', 'seeking', 'error', 'ended'] as const) audio.addEventListener(type, stop, { signal: lifetime.signal });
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
		} catch {}
		mark('settled');
	}

	let holder: HTMLElement | undefined;
	return {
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
		pending(trackId: string) {
			return preparing?.trackId === trackId ? preparing.done : undefined;
		},
		claim(trackId: string): BrowserPlaybackSource | undefined {
			const entry = held;
			if (!entry || entry.grant.trackId !== trackId || !entry.grant.isCurrent()) return;
			drop();
			return entry.grant;
		},
		keeps: (audio: PlaybackElement) => audio === handoff || audio === outgoing?.audio,
		get silentStart(): boolean { return phase === 'starting' && !!outgoing?.channel && crossfadeSeconds() > 0; },
		/** Keep a retired element in the document, where removal would pause it. Call from its detach cleanup. */
		adopt(audio: PlaybackElement): void {
			if (!isNativeAudio(audio) || audio !== outgoing?.audio || typeof document === 'undefined') return;
			try {
				holder ??= Object.assign(document.createElement('div'), { hidden: true });
				audio.dataset.retiring = '';
				if (!holder.isConnected) document.body.append(holder);
				holder.append(audio);
			} catch {}
		},
		settle,
		get phase(): Phase { return phase; }
	};
}
