import { EngineClient, type LoadOptions } from './engineClient.js';
import type { PlayerEngine } from './types.js';

export { EngineError } from './errors.js';
export type { EngineErrorCode, EnginePlayback, EngineState, PieceFetch, PlayerEngine } from './types.js';

/** Loads the engine on first use, so nothing here costs a page that never plays protected audio. Throws `EngineError`. */
export function loadEngine(options?: LoadOptions): Promise<PlayerEngine> {
	return EngineClient.load(options);
}
