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

/**
 * The slice of an audio element the player drives, on top of the protected engine. It owns no media
 * element: sound comes from the engine, and this object only reports what the engine does the way
 * the transport expects to hear it.
 */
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
	#playToken = 0;
	#seekToken = 0;

	constructor(host: { readonly isConnected: boolean }, src: string, play: ProtectedPlay, notice: (message: string) => void) {
		super();
		this.#host = host;
		this.#src = src;
		this.#play = play;
		this.#notice = notice;
		this.#playback = play.playback;
		this.#bind(this.#playback);
		this.#unfollow = play.follow((next) => this.#swap(next));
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

	/** Tells the transport the source is ready, as a media element does once its metadata arrives. */
	announce(): void {
		this.#announced = true;
		for (const type of ['loadedmetadata', 'durationchange', 'canplay']) this.#emit(type);
	}

	async play(): Promise<void> {
		if (this.#error) throw new DOMException('The source is not supported.', 'NotSupportedError');
		const token = ++this.#playToken;
		if (this.#ended) this.#seek(0);
		if (this.#paused) {
			this.#paused = false;
			this.#emit('play');
		}
		try {
			await this.#playback.play();
		} catch {
			if (token !== this.#playToken) throw new DOMException('The play() request was interrupted.', 'AbortError');
			this.#paused = true;
			this.#emit('pause');
			throw new DOMException('Playback was not allowed to start.', 'NotAllowedError');
		}
		if (token !== this.#playToken) throw new DOMException('The play() request was interrupted.', 'AbortError');
		this.#waiting = false;
		this.#emit('playing');
	}

	pause(): void {
		this.#playToken += 1;
		this.#playback.pause();
		if (this.#paused) return;
		this.#paused = true;
		this.#emit('pause');
	}

	/** Reloading forgets a failure and any pending play, and keeps the position the engine holds. */
	load(): void {
		this.#playToken += 1;
		this.#seekToken += 1;
		if (!this.#paused) {
			this.#paused = true;
			try { this.#playback.pause(); } catch { /* a failed playback has nothing to pause */ }
		}
		this.#error = null;
		this.#ended = false;
		this.#waiting = false;
		this.#seeking = false;
		this.#target = undefined;
		this.#emit('emptied');
		this.announce();
	}

	/** Called when the element that hosts this source goes away. */
	destroy(): void {
		if (this.#closed) return;
		this.#closed = true;
		this.#off.abort();
		this.#unfollow();
		this.#play.close();
	}

	#emit(type: string): void {
		queueMicrotask(() => { if (!this.#closed) this.dispatchEvent(new Event(type)); });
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
		const { signal } = this.#off;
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
			if (!this.#paused) this.#emit('playing');
		} else if (state === 'paused' && !this.#paused) {
			this.#paused = true;
			this.#emit('pause');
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
		this.#waiting = false;
		next.setVolume(this.#muted ? 0 : this.#volume);
		try { next.setRate(this.#rate); } catch { /* the rate shows its own readback */ }
		if (at > 0) next.seek(at).catch(() => {});
		if (!this.#paused) {
			next.play().catch(() => {
				this.#paused = true;
				this.#emit('pause');
			});
		}
	}
}
