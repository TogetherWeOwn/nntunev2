import {
	createLoudnessMeter, dbToGain, equalPowerCurve, levelTargetDb, LEVEL_WINDOW_SECONDS, limiterMakeupDb
} from './audioGraphMath.js';
import { monoOutput, type MonoSource } from './monoOutput.js';
import { EQ_BANDS_HZ, playbackPrefs, type PlaybackPrefs } from './playbackPrefs.js';

/**
 * Optional sound shaping behind each `<audio>` element: element -> level -> fade -> shared bus
 * (six EQ bands -> limiter -> make-up trim -> optional mono mix) -> speakers. Everything here is best effort. Once Web Audio takes an
 * element its sound goes only through this graph, so an element is captured only while the context
 * is running, and any failure before that leaves it playing natively.
 */

type PrefsSource = { get(): PlaybackPrefs; subscribe(run: (prefs: PlaybackPrefs) => void): () => void };

export interface AudioChannel {
	/** Equal-power ramp from silence to full over `seconds`. */
	fadeIn(seconds: number): void;
	/** Equal-power ramp from full to silence over `seconds`. */
	fadeOut(seconds: number): void;
	/** Settle the fade at `value` within a few milliseconds. */
	snap(value: 0 | 1): void;
	disconnect(): void;
}

export interface AudioGraph {
	/** Create the context and resume it. Call it inside a user gesture. */
	wake(): Promise<void>;
	/** Capture `audio` when the context is running. `silent` starts it faded out for a crossfade. */
	connect(audio: HTMLAudioElement, options?: { silent?: boolean }): AudioChannel | undefined;
	destroy(): void;
}

const POLL_MS = 100;
const LEVEL_EASE_SECONDS = 0.8;
const PREF_EASE_SECONDS = 0.02;
const SNAP_EASE_SECONDS = 0.01;

/** Web Audio on iOS WebKit can stop captured elements when the screen locks, so it stays native there. */
function iosWebKit(): boolean {
	const nav = globalThis.navigator;
	return !!nav && (/iP(hone|ad|od)/.test(nav.userAgent) || (nav.platform === 'MacIntel' && nav.maxTouchPoints > 1));
}

function defaultContext(): AudioContext | undefined {
	if (iosWebKit()) return;
	const Context = globalThis.AudioContext ?? (globalThis as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext;
	return Context ? new Context({ latencyHint: 'playback' }) : undefined;
}

function sameOrigin(audio: HTMLAudioElement): boolean {
	try {
		return new URL(audio.src, globalThis.location?.href).origin === globalThis.location?.origin;
	} catch {
		return false;
	}
}

export function createAudioGraph(prefs: PrefsSource = playbackPrefs, createContext = defaultContext, mono: MonoSource = monoOutput): AudioGraph {
	let context: AudioContext | undefined;
	let unavailable = false;
	let waking: Promise<void> | undefined;
	let bus: GainNode;
	let bands: BiquadFilterNode[];
	let limiter: DynamicsCompressorNode;
	let trim: GainNode;
	let mix: GainNode;
	let unsubscribe: (() => void) | undefined;
	let unsubscribeMono: (() => void) | undefined;
	let poll: ReturnType<typeof setInterval> | undefined;
	let lastLevelDb = 0;
	const channels = new Set<{ sample(): void; retarget(): void; release(): void }>();

	function applyPrefs({ eq, normalise }: PlaybackPrefs): void {
		if (!context) return;
		const at = context.currentTime;
		bands.forEach((band, i) => band.gain.setTargetAtTime(eq.enabled ? (eq.gains[i] ?? 0) : 0, at, PREF_EASE_SECONDS));
		// Transparent unless something can push the signal toward full scale.
		const limiting = normalise || eq.enabled;
		const threshold = limiting ? -3 : 0, ratio = limiting ? 20 : 1;
		limiter.threshold.value = threshold;
		limiter.ratio.value = ratio;
		// The compressor lifts everything by its make-up gain, which would make switching it on louder.
		trim.gain.setValueAtTime(dbToGain(-limiterMakeupDb(threshold, ratio)), at);
		for (const channel of channels) channel.retarget();
	}

	function applyMono(on: boolean): void {
		// One explicit input channel with speaker rules sums both ears; the output then plays that sum in both.
		mix.channelCount = on ? 1 : 2;
		mix.channelCountMode = on ? 'explicit' : 'max';
		mix.channelInterpretation = 'speakers';
	}

	function build(): AudioContext | undefined {
		if (context || unavailable) return context;
		try {
			const created = createContext();
			if (!created) throw new Error('no audio context');
			context = created;
			bus = created.createGain();
			bands = EQ_BANDS_HZ.map((hz, i) => {
				const band = created.createBiquadFilter();
				band.type = i === 0 ? 'lowshelf' : i === EQ_BANDS_HZ.length - 1 ? 'highshelf' : 'peaking';
				band.frequency.value = hz;
				band.Q.value = 1;
				return band;
			});
			limiter = created.createDynamicsCompressor();
			limiter.knee.value = 0;
			limiter.attack.value = 0.003;
			limiter.release.value = 0.25;
			trim = created.createGain();
			mix = created.createGain();
			const chain: AudioNode[] = [bus, ...bands, limiter, trim, mix, created.destination];
			for (let i = 1; i < chain.length; i++) chain[i - 1]!.connect(chain[i]!);
			unsubscribe = prefs.subscribe(applyPrefs);
			applyMono(mono.get());
			unsubscribeMono = mono.subscribe(applyMono);
			created.addEventListener('statechange', () => {
				// A phone call or tab policy can suspend the context under a captured element.
				if (created.state !== 'running' && channels.size) void created.resume().catch(() => {});
			});
		} catch {
			unavailable = true;
			context = undefined;
		}
		return context;
	}

	function startPolling(): void {
		poll ??= setInterval(() => { for (const channel of channels) channel.sample(); }, POLL_MS);
	}

	function stopPolling(): void {
		if (channels.size || poll === undefined) return;
		clearInterval(poll);
		poll = undefined;
	}

	return {
		wake(): Promise<void> {
			const ctx = build();
			if (!ctx || ctx.state === 'running') return Promise.resolve();
			// Without a gesture resume() can stay pending, so nothing awaits this for playback.
			return waking ??= ctx.resume().catch(() => {}).finally(() => { waking = undefined; });
		},

		connect(audio, { silent = false } = {}): AudioChannel | undefined {
			if (!context || context.state !== 'running' || !sameOrigin(audio)) return;
			const ctx: AudioContext = context;
			let source: MediaElementAudioSourceNode;
			let level: GainNode, fade: GainNode, analyser: AnalyserNode;
			try {
				level = ctx.createGain();
				fade = ctx.createGain();
				analyser = ctx.createAnalyser();
				analyser.fftSize = 2048;
				level.gain.value = dbToGain(lastLevelDb);
				fade.gain.value = silent ? 0 : 1;
				// Once this succeeds the element's sound exists only inside the graph, so nothing is wired before it.
				source = ctx.createMediaElementSource(audio);
			} catch {
				return;
			}
			try {
				level.connect(fade);
				fade.connect(bus);
				source.connect(level);
				source.connect(analyser);
			} catch {
				for (const node of [source, level, fade]) {
					try { node.disconnect(); } catch { /* not connected */ }
				}
				try { source.connect(ctx.destination); } catch { /* nothing else can restore the sound */ }
				return;
			}

			const meter = createLoudnessMeter();
			const samples = new Float32Array(analyser.fftSize);
			const startDb = lastLevelDb;
			let heardAt = audio.currentTime;
			let appliedDb = lastLevelDb;

			function retarget(): void {
				const db = prefs.get().normalise ? levelTargetDb(meter, startDb) : 0;
				lastLevelDb = db;
				if (Math.abs(db - appliedDb) < 0.05) return;
				appliedDb = db;
				level.gain.setTargetAtTime(dbToGain(db), ctx.currentTime, LEVEL_EASE_SECONDS);
			}

			function sample(): void {
				const advance = audio.currentTime - heardAt;
				heardAt = audio.currentTime;
				if (meter.seconds >= LEVEL_WINDOW_SECONDS || audio.paused || audio.ended || audio.seeking || audio.muted) return;
				// Only continuous playback stands for the media time it covers; a seek does not.
				if (!(advance > 0 && advance < 1) || audio.volume < 0.02) return;
				try {
					analyser.getFloatTimeDomainData(samples);
					let sum = 0;
					for (const value of samples) sum += value * value;
					// Element volume applies before the graph, so divide it out or levelling would undo the volume setting.
					meter.push(sum / samples.length / (audio.volume * audio.volume), advance);
					retarget();
				} catch { /* A measurement failure leaves the gain where it is. */ }
			}

			function curve(direction: 'in' | 'out', seconds: number): void {
				const at = ctx.currentTime, param = fade.gain;
				param.cancelScheduledValues(at);
				param.setValueAtTime(direction === 'in' ? 0 : 1, at);
				try {
					param.setValueCurveAtTime(equalPowerCurve(direction), at, seconds);
				} catch {
					param.linearRampToValueAtTime(direction === 'in' ? 1 : 0, at + seconds);
				}
			}

			const channel = {
				sample, retarget,
				release(): void {
					channels.delete(channel);
					for (const node of [source, level, fade, analyser]) {
						try { node.disconnect(); } catch { /* already gone */ }
					}
					stopPolling();
				},
				fadeIn: (seconds: number) => curve('in', Math.max(seconds, 0.05)),
				fadeOut: (seconds: number) => curve('out', Math.max(seconds, 0.05)),
				snap(value: 0 | 1): void {
					const at = ctx.currentTime, now = fade.gain.value;
					fade.gain.cancelScheduledValues(at);
					fade.gain.setValueAtTime(now, at);
					fade.gain.setTargetAtTime(value, at, SNAP_EASE_SECONDS);
				},
				disconnect: () => channel.release()
			};
			channels.add(channel);
			startPolling();
			retarget();
			return channel;
		},

		destroy(): void {
			unsubscribe?.();
			unsubscribeMono?.();
			for (const channel of [...channels]) channel.release();
			clearInterval(poll);
			poll = undefined;
			void context?.close().catch(() => {});
			context = undefined;
			unavailable = true;
		}
	};
}
