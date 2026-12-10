import type { PlayPiece } from '../../api/client.js';

export type PieceFetch = (n: number, signal: AbortSignal) => Promise<PlayPiece>;
export type EngineState = 'idle' | 'loading' | 'buffering' | 'playing' | 'paused' | 'ended' | 'error';
export type EngineErrorCode = 'unsupported' | 'wasm_failed' | 'worklet_failed' | 'decode' | 'auth' | 'superseded' | 'unavailable' | 'budget';

/** One per track play. Events: 'state' (CustomEvent<EngineState>), 'ended', 'error' (CustomEvent<EngineErrorCode>), 'time' (CustomEvent<number ms>, about 4 per second while playing). */
export interface EnginePlayback extends EventTarget {
	readonly durationMs: number;
	readonly state: EngineState;
	/** From frames the worklet actually rendered. */
	positionMs(): number;
	/** End of decoded-or-queued audio ahead. */
	bufferedUntilMs(): number;
	/** Resolves once audio is rendering; rejects with a `NotAllowedError` DOMException when the context cannot start. */
	play(): Promise<void>;
	pause(): void;
	seek(ms: number): Promise<void>;
	/** 0..1 */
	setVolume(v: number): void;
	/** 0.5..2, applied by resampling, so pitch follows speed. */
	setRate(r: number): void;
	/** Frees wasm memory and keys, and aborts fetches. */
	close(): void;
}

export interface PlayerEngine {
	/** Fresh P-256 key pair per call; returns client_pub as 130 lowercase hex chars. Secret stays in the worklet. */
	begin(): Promise<{ clientPub: string }>;
	/**
	 * serverPub: hex from the start reply. The first piece header supplies the lease epoch.
	 * `protocol`: the start reply's protocol version; a different one than this engine speaks rejects with 'unsupported'.
	 */
	open(args: { trackId: string; playId: string; serverPub: string; durationMs: number; fetchPiece: PieceFetch; protocol?: number }): Promise<EnginePlayback>;
	/** The node the engine renders to, for the page's own AudioContext graph. */
	readonly context: AudioContext;
	readonly output: AudioNode;
	dispose(): void;
}
