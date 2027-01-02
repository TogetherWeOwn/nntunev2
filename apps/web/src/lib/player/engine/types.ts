import type { PlayPiece } from '../../api/client.js';

export type PieceReader = (response: Response) => Promise<ArrayBuffer>;
export type PieceFetch = (n: number, signal: AbortSignal, read: PieceReader) => Promise<PlayPiece>;
export type EngineState = 'idle' | 'loading' | 'buffering' | 'playing' | 'paused' | 'ended' | 'error';
export type EngineErrorCode = 'unsupported' | 'wasm_failed' | 'worklet_failed' | 'decode' | 'auth' | 'superseded' | 'unavailable' | 'budget';

export interface EnginePlayback extends EventTarget {
	readonly durationMs: number;
	readonly state: EngineState;
	/** False from the moment of a pause, while `state` can still say 'playing' until the engine has stopped. */
	readonly playWanted: boolean;
	positionMs(): number;
	bufferedUntilMs(): number;
	play(): Promise<void>;
	pause(): void;
	seek(ms: number): Promise<void>;
	setVolume(v: number): void;
	setRate(r: number): void;
	close(): void;
}

export interface PlayerEngine {
	readonly protocol: number;
	forNextTrack(): Promise<PlayerEngine>;
	begin(): Promise<{ clientPub: string }>;
	open(args: { trackId: string; playId: string; serverPub: string; durationMs: number; fetchPiece: PieceFetch; shortPieces?: boolean; protocol?: number }): Promise<EnginePlayback>;
	readonly context: AudioContext;
	readonly output: AudioNode;
	dispose(): void;
}
