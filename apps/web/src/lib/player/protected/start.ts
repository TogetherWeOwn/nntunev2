import { API_REQUEST_TIMEOUT_MS, ApiError, protectedStartReply, type ApiClient } from '../../api/client.js';
import { PLAYER_PAYWALL, withdrawPaywall } from '../../billing/paywall-bus.js';
import { EngineError } from '../engine/errors.js';
import type { EnginePlayback, PlayerEngine } from '../engine/types.js';
import { createProtectedPlay, type ProtectedPlay } from './play.js';

export type StartReply = { status: number; data: unknown; headers: Headers };
export type StartRequest = { trackId: string; playbackSessionId: string; playId?: string; resume?: boolean };
export type ProtectedStart = {
	reply: StartReply;
	play?: ProtectedPlay;
	discard?: () => void;
};

const BROWSER_CANNOT = new Set(['unsupported', 'wasm_failed', 'worklet_failed']);
const cannotRun = (error: unknown) => error instanceof Error && 'code' in error && typeof error.code === 'string' && BROWSER_CANNOT.has(error.code);

let useOldPlayer = false;

const withoutProtectedFields = (data: unknown): unknown =>
	typeof data === 'object' && data !== null ? Object.fromEntries(Object.entries(data).filter(([key]) => key !== 'serverPub' && key !== 'protocol')) : data;

function issued(data: unknown) {
	if (typeof data !== 'object' || data === null || !('playId' in data) || !('durationMs' in data)) return;
	const { playId, durationMs } = data;
	return typeof playId === 'string' && typeof durationMs === 'number' ? { playId, durationMs } : undefined;
}

// Only the protected player owns the speaker route. Raw engine consumers
// supply their own graph, and renewals reuse the existing connection.
function connectOutput(engine: PlayerEngine): PlayerEngine {
	try {
		engine.output.connect(engine.context.destination);
	} catch (cause) {
		engine.dispose();
		throw new EngineError('worklet_failed', 'Could not connect audio output', { cause });
	}
	return engine;
}

async function engineForNextTrack(current: PlayerEngine): Promise<PlayerEngine> {
	const next = await current.forNextTrack();
	if (next === current) return current;
	try { return connectOutput(next); } catch { return current; }
}

export function createProtectedStarter(fetchPiece: ApiClient['fetchPlayPiece'], onClose: () => void = () => {}, isStarting?: () => boolean) {
	const grants = new WeakMap<EnginePlayback, { protocol: number; valid: () => boolean }>();
	const plays = new Map<string, ProtectedPlay>();
	let engine: Promise<PlayerEngine> | undefined;
	let view: Promise<ProtectedPlay['view']> | undefined;
	let disposed = false;
	/** Whether the last refused piece is shown as the notice, which has no Retry of its own. */
	let noticed = false;
	/** The start whose piece was refused last. The song before it can still play while it opens on a newer engine. */
	let refused = 0, starts = 0;

	function oldPlayer(reply: StartReply, remember = true): ProtectedStart {
		if (remember) useOldPlayer = true;
		return { reply: { ...reply, data: withoutProtectedFields(reply.data) } };
	}

	return {
		async start({ trackId, playbackSessionId, playId, resume }: StartRequest, post: (clientPub?: string, protocol?: number) => Promise<StartReply>): Promise<ProtectedStart | undefined> {
			const renewing = playId === undefined ? undefined : plays.get(playId);
			if (disposed || (playId !== undefined && !renewing) || (useOldPlayer && !renewing)) return;
			if (resume && renewing && renewing.playback.state === 'paused') {
				const grant = grants.get(renewing.playback);
				if (grant?.valid()) {
					// Confirm ownership and the protected-player gate without replacing the stream key.
					const reply = await post(undefined, grant.protocol);
					return { reply, play: renewing };
				}
			}
			const reused = engine !== undefined && !renewing;
			let starting: Promise<PlayerEngine>, current: PlayerEngine, loaded: PlayerEngine, shown: ProtectedPlay['view'], clientPub: string;
			try {
				starting = engine ??= import('../engine/index.js').then(({ loadEngine }) => loadEngine()).then(connectOutput);
				view ??= import('./ProtectedAudio.svelte').then((module) => module.default);
				[current, shown] = await Promise.all([starting, view]);
				loaded = reused ? await engineForNextTrack(current) : current;
			} catch (error) {
				engine = view = undefined;
				if (!cannotRun(error)) throw error;
				useOldPlayer = true;
				return;
			}
			try {
				if (disposed) throw new DOMException('The playback session ended', 'AbortError');
				try {
					({ clientPub } = await loaded.begin());
				} catch (error) {
					if (!cannotRun(error)) throw error;
					if (loaded === current && engine === starting) {
						engine = undefined;
						loaded.dispose();
					}
					if (renewing) throw error;
					return;
				}
				const wall = Date.now(), monotonic = performance.now();
				let reply: StartReply;
				try {
					reply = await post(clientPub, loaded.protocol);
				} catch (error) {
					if (!(error instanceof ApiError) || error.status !== 404 || renewing) throw error;
					const plain = await post();
					useOldPlayer = true;
					return { reply: plain };
				}
				const keys = protectedStartReply(reply.data);
				const answer = issued(reply.data);
				if (!keys || !answer || (renewing && answer.playId !== renewing.playId)) {
					if (renewing) throw new Error('A protected renewal was not answered with keys');
					return oldPlayer(reply);
				}
				const order = ++starts;
				const isPlaying = () => {
					refused = order;
					const active = plays.get(answer.playId)?.playback;
					noticed = !!active?.playWanted && (active.state === 'playing' || active.state === 'buffering') && active.bufferedUntilMs() > active.positionMs();
					return noticed;
				};
				let playback;
				try {
					playback = await loaded.open({ trackId, playId: answer.playId, serverPub: keys.serverPub, durationMs: answer.durationMs, protocol: keys.protocol, shortPieces: true,
						fetchPiece: (n, signal, read) => fetchPiece(trackId, playbackSessionId, answer.playId, n, signal, read, isPlaying) });
				} catch (error) {
					if (!cannotRun(error) || renewing) throw error;
					return oldPlayer(reply, !(error instanceof Error && 'code' in error && error.code === 'unsupported'));
				}
				if (disposed) {
					playback.close();
					throw new DOMException('The playback session ended', 'AbortError');
				}
				if (loaded !== current) {
					engine = Promise.resolve(loaded);
					// Closing the old engine ends a Play that still waits there, and its pause would cancel this start.
					for (const play of plays.values()) play.playback.dispatchEvent(new CustomEvent('renewing', { detail: answer.playId }));
					current.dispose();
					current = loaded;
				}
				playback.addEventListener('state', (event) => {
					if (event instanceof CustomEvent && event.detail === 'playing' && refused <= order) withdrawPaywall(PLAYER_PAYWALL);
				});
				playback.addEventListener('piece', () => {
					if (!noticed || refused > order) return;
					noticed = false;
					withdrawPaywall(PLAYER_PAYWALL);
				});
				// Only opening a stream key extends its lifetime. A permission check cannot.
				const ttl = Number(reply.headers.get('x-nntune-playback-ttl'));
				if (reply.headers.get('x-nntune-playback-resume') === '1' && Number.isSafeInteger(ttl) && ttl > 0) grants.set(playback, {
					protocol: loaded.protocol,
					valid: () => Math.max(Date.now() - wall, performance.now() - monotonic) + API_REQUEST_TIMEOUT_MS < ttl * 1000
				});
				const settled: StartReply = { ...reply, data: withoutProtectedFields(reply.data) };
				if (renewing) {
					renewing.replace(playback);
					return { reply: settled, play: renewing };
				}
				const play = createProtectedPlay(answer.playId, shown, playback, () => {
					plays.delete(answer.playId);
					onClose();
				}, isStarting);
				plays.set(answer.playId, play);
				return { reply: settled, play, discard: () => play.close() };
			} finally {
				// The current song plays on until its successor is open, so a refused start drops only the replacement.
				if (loaded !== current) loaded.dispose();
			}
		},
		/** No start is under way: a Play that still waits for the engine can no longer begin. */
		release(): void {
			for (const play of plays.values()) play.playback.dispatchEvent(new Event('released'));
		},
		dispose(): void {
			disposed = true;
			for (const play of [...plays.values()]) play.close();
			const loaded = engine;
			engine = view = undefined;
			void loaded?.then((value) => value.dispose(), () => {});
		}
	};
}
