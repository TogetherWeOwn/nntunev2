import type { EngineErrorCode, EnginePlayback, EngineState } from '../engine/types.js';
import type { PlaybackElement } from '../playbackElement.js';
import type { ProtectedPlay } from './play.js';

const ranges = (...spans: [number, number][]): TimeRanges => ({
	length: spans.length,
	start: (index) => spans[index]?.[0] ?? NaN,
	end: (index) => spans[index]?.[1] ?? NaN
});

const mediaError = (code: 2 | 3 | 4, message: string): MediaError => ({
	code, message, MEDIA_ERR_ABORTED: 1, MEDIA_ERR_NETWORK: 2, MEDIA_ERR_DECODE: 3, MEDIA_ERR_SRC_NOT_SUPPORTED: 4
});

const failures: Record<EngineErrorCode, readonly [2 | 3 | 4, string]> = {
	unsupported: [4, 'This browser cannot play protected audio.'],
	wasm_failed: [4, 'The protected player could not start.'],
	worklet_failed: [4, 'The protected player could not start.'],
	decode: [3, 'The audio could not be decoded.'],
	auth: [2, 'This session may no longer play this track.'],
	superseded: [2, 'Playing on another device.'],
	unavailable: [4, 'This track is unavailable.'],
	budget: [2, 'Playback is being paced. Try again shortly.']
};
const isFailure = (code: unknown): code is EngineErrorCode => typeof code === 'string' && code in failures;

type PlayRequest = { resolve: () => void; reject: (error: DOMException) => void };
type Attempt = { request: PlayRequest | undefined; refused?: boolean };

export class EngineAudio extends EventTarget implements PlaybackElement {
	readonly selfRendered = true as const;
	readonly HAVE_METADATA = 1 as const;
	#host: { readonly isConnected: boolean };
	#src: string;
	#play: ProtectedPlay;
	#notice: (message: string) => void;
	#playback: EnginePlayback;
	#off = new AbortController();
	#unfollow: () => void;
	#closed = false;
	#announced = false;
	#paused = true;
	#ended = false;
	#waiting = false;
	#seeking = false;
	#target: number | undefined;
	#error: MediaError | null = null;
	#volume = 1;
	#muted = false;
	#rate = 1;
	#playedMs = 0;
	#attempt: Attempt | undefined;
	/** The play whose open has taken the engine from this one. */
	#awaiting: string | undefined;
	#seekToken = 0;

	constructor(host: { readonly isConnected: boolean }, src: string, play: ProtectedPlay, notice: (message: string) => void) {
		super();
		this.#host = host;
		this.#src = src;
		this.#play = play;
		this.#notice = notice;
		this.#playback = play.playback;
		this.#bind(this.#playback);
		this.#unfollow = play.follow((next) => {
			if (next) this.#swap(next);
			else this.#refusePlay();
		});
	}

	get isConnected(): boolean { return this.#host.isConnected; }
	get paused(): boolean { return this.#paused; }
	get ended(): boolean { return this.#ended; }
	get seeking(): boolean { return this.#seeking; }
	get error(): MediaError | null { return this.#error; }
	get duration(): number { return this.#announced ? this.#playback.durationMs / 1000 : NaN; }
	get readyState(): number { return !this.#announced ? 0 : this.#waiting ? 1 : 4; }
	get seekable(): TimeRanges { return this.#announced && !this.#error ? ranges([0, this.duration]) : ranges(); }
	get played(): TimeRanges { return ranges([0, this.#playedMs / 1000]); }
	get buffered(): TimeRanges {
		const until = this.#playback.bufferedUntilMs();
		return until > 0 ? ranges([0, until / 1000]) : ranges();
	}

	get currentTime(): number {
		return this.#ended ? this.#playback.durationMs / 1000 : (this.#target ?? this.#playback.positionMs()) / 1000;
	}
	set currentTime(seconds: number) {
		if (!Number.isFinite(seconds)) throw new TypeError('The provided double value is non-finite.');
		this.#seek(seconds);
	}

	get volume(): number { return this.#volume; }
	set volume(value: number) {
		if (!(value >= 0 && value <= 1)) throw new DOMException('The volume is outside 0 to 1.', 'IndexSizeError');
		this.#volume = value;
		this.#applyVolume();
	}

	get muted(): boolean { return this.#muted; }
	set muted(value: boolean) {
		this.#muted = value;
		this.#applyVolume();
	}

	get playbackRate(): number { return this.#rate; }
	set playbackRate(rate: number) {
		if (!(rate > 0) || !Number.isFinite(rate)) throw new DOMException('The playback rate is not supported.', 'NotSupportedError');
		this.#playback.setRate(rate);
		this.#rate = rate;
		this.#emit('ratechange');
	}

	getAttribute(name: string): string | null { return name === 'src' ? this.#src : null; }

	announce(): void {
		this.#announced = true;
		for (const type of ['loadedmetadata', 'durationchange', 'canplay']) this.#emit(type);
	}

	async play(): Promise<void> {
		if (this.#error) throw new DOMException('The source is not supported.', 'NotSupportedError');
		this.#interruptPlay();
		if (this.#ended) this.#seek(0);
		if (this.#paused) {
			this.#paused = false;
			this.#emit('play');
		}
		return new Promise<void>((resolve, reject) => {
			void this.#start({ resolve, reject });
		});
	}

	pause(): Event | undefined {
		this.#interruptPlay();
		this.#playback.pause();
		if (this.#paused) return;
		this.#paused = true;
		return this.#emit('pause');
	}

	load(): void {
		this.#interruptPlay();
		this.#seekToken += 1;
		if (!this.#paused) {
			this.#paused = true;
			try { this.#playback.pause(); } catch {}
		}
		this.#error = null;
		this.#ended = false;
		this.#waiting = false;
		this.#seeking = false;
		this.#target = undefined;
		this.#emit('emptied');
		this.announce();
	}

	destroy(): void {
		if (this.#closed) return;
		this.#closed = true;
		this.#awaiting = undefined;
		this.#interruptPlay();
		this.#off.abort();
		this.#unfollow();
		this.#play.close();
	}

	#interruptPlay(): void {
		this.#attempt?.request?.reject(new DOMException('The play() request was interrupted.', 'AbortError'));
		this.#attempt = undefined;
	}

	#refusePlay(): void {
		this.#awaiting = undefined;
		const attempt = this.#attempt;
		attempt?.request?.reject(new DOMException('Playback was not allowed to start.', 'NotAllowedError'));
		this.#attempt = undefined;
		this.#waiting = false;
		if (!this.#paused && (attempt || !this.#error)) {
			this.#paused = true;
			this.#emit('pause');
		}
	}

	async #start(request?: PlayRequest): Promise<void> {
		const attempt: Attempt = { request };
		this.#attempt = attempt;
		if (this.#awaiting !== undefined) return;
		try {
			await this.#playback.play();
		} catch {
			if (this.#attempt !== attempt || this.#awaiting !== undefined) return;
			// A pause now would cancel the start of another song that is still on its way.
			if (this.#play.startPending) attempt.refused = true;
			else this.#refusePlay();
			return;
		}
		if (this.#attempt !== attempt || this.#awaiting !== undefined) return;
		this.#attempt = undefined;
		if (request) {
			this.#waiting = false;
			if (!this.#ended) this.#emit('playing');
			request.resolve();
		}
	}

	#emit(type: string): Event {
		const event = new Event(type);
		queueMicrotask(() => { if (!this.#closed) this.dispatchEvent(event); });
		return event;
	}

	#applyVolume(): void {
		this.#playback.setVolume(this.#muted ? 0 : this.#volume);
		this.#emit('volumechange');
	}

	#seek(seconds: number): void {
		const ms = Math.min(this.#playback.durationMs, Math.max(0, seconds * 1000));
		const token = ++this.#seekToken;
		this.#target = ms;
		this.#seeking = true;
		this.#ended = false;
		this.#emit('seeking');
		const settle = () => {
			if (token !== this.#seekToken) return;
			this.#seeking = false;
			this.#target = undefined;
			this.#emit('seeked');
			this.#emit('timeupdate');
		};
		this.#playback.seek(ms).then(settle, settle);
	}

	#bind(playback: EnginePlayback): void {
		this.#off.abort();
		this.#off = new AbortController();
		this.#awaiting = undefined;
		const { signal } = this.#off;
		playback.addEventListener('renewing', (event) => {
			// A pause here would cancel the start of another song. That start ends this Play when it commits, and 'released' does when it does not.
			if (event instanceof CustomEvent) this.#awaiting = event.detail;
		}, { signal });
		playback.addEventListener('released', () => {
			// A refused or discarded handoff can leave settled playback displaced too.
			if (this.#awaiting !== undefined || this.#attempt?.refused) this.#refusePlay();
		}, { signal });
		playback.addEventListener('renewalfailed', () => {
			if (this.#awaiting === this.#play.playId) this.#refusePlay();
		}, { signal });
		playback.addEventListener('state', (event) => {
			if (event instanceof CustomEvent) this.#onState(event.detail);
		}, { signal });
		playback.addEventListener('time', (event) => {
			const ms = event instanceof CustomEvent && typeof event.detail === 'number' ? event.detail : playback.positionMs();
			this.#playedMs = Math.max(this.#playedMs, ms);
			this.#emit('timeupdate');
		}, { signal });
		playback.addEventListener('ended', () => {
			this.#ended = true;
			if (!this.#paused) {
				this.#paused = true;
				this.#emit('pause');
			}
			this.#emit('ended');
		}, { signal });
		playback.addEventListener('error', (event) => this.#fail(event instanceof CustomEvent ? event.detail : undefined), { signal });
	}

	#onState(state: EngineState): void {
		if (state === 'buffering' && !this.#paused && !this.#waiting) {
			this.#waiting = true;
			this.#emit('waiting');
		} else if (state === 'playing' && this.#waiting) {
			this.#waiting = false;
			if (!this.#paused && !this.#attempt?.request) this.#emit('playing');
		}
	}

	#fail(code: unknown): void {
		const [kind, message] = failures[isFailure(code) ? code : 'decode'];
		this.#error = mediaError(kind, message);
		this.#waiting = false;
		if (code === 'superseded') this.#notice(message);
		this.#emit('error');
	}

	#swap(next: EnginePlayback): void {
		const at = this.#target ?? this.#playback.positionMs();
		this.#playback = next;
		this.#bind(next);
		next.setVolume(this.#muted ? 0 : this.#volume);
		try { next.setRate(this.#rate); } catch {}
		if (at > 0) next.seek(at).catch(() => {});
		if (this.#paused) {
			this.#waiting = false;
			this.#interruptPlay();
		} else {
			void this.#start(this.#attempt?.request);
		}
	}
}
