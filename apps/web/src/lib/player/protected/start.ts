import { ApiError, protectedStartReply, type PlayPiece } from '../../api/client.js';
import type { PlayerEngine } from '../engine/types.js';
import { createProtectedPlay, type ProtectedPlay } from './play.js';

export type StartReply = { status: number; data: unknown; headers: Headers };
export type StartRequest = { trackId: string; playbackSessionId: string; playId?: string };
export type ProtectedStart = {
	reply: StartReply;
	play?: ProtectedPlay;
	discard?: () => void;
};
type FetchPiece = (trackId: string, tabId: string, playId: string, n: number, signal: AbortSignal) => Promise<PlayPiece>;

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

export function createProtectedStarter(fetchPiece: FetchPiece) {
	const plays = new Map<string, ProtectedPlay>();
	let engine: Promise<PlayerEngine> | undefined;
	let view: Promise<ProtectedPlay['view']> | undefined;
	let disposed = false;

	function oldPlayer(reply: StartReply, remember = true): ProtectedStart {
		if (remember) useOldPlayer = true;
		return { reply: { ...reply, data: withoutProtectedFields(reply.data) } };
	}

	return {
		async start({ trackId, playbackSessionId, playId }: StartRequest, post: (clientPub?: string, protocol?: number) => Promise<StartReply>): Promise<ProtectedStart | undefined> {
			const renewing = playId === undefined ? undefined : plays.get(playId);
			if (disposed || (playId !== undefined && !renewing) || (useOldPlayer && !renewing)) return;
			let starting: Promise<PlayerEngine>, loaded: PlayerEngine, shown: ProtectedPlay['view'], clientPub: string;
			try {
				if (engine && !renewing) {
					engine = engine.then(async (current) => {
						const next = await current.forNextTrack();
						if (next !== current) current.dispose();
						return next;
					});
				}
				starting = engine ??= import('../engine/index.js').then(({ loadEngine }) => loadEngine());
				view ??= import('./ProtectedAudio.svelte').then((module) => module.default);
				[loaded, shown] = await Promise.all([starting, view]);
			} catch (error) {
				engine = view = undefined;
				if (!cannotRun(error)) throw error;
				useOldPlayer = true;
				return;
			}
			if (disposed) throw new DOMException('The playback session ended', 'AbortError');
			try {
				({ clientPub } = await loaded.begin());
			} catch (error) {
				if (!cannotRun(error)) throw error;
				if (engine === starting) {
					engine = undefined;
					loaded.dispose();
				}
				if (renewing) throw error;
				return;
			}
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
			let playback;
			try {
				playback = await loaded.open({ trackId, playId: answer.playId, serverPub: keys.serverPub, durationMs: answer.durationMs, protocol: keys.protocol,
					fetchPiece: (n, signal) => fetchPiece(trackId, playbackSessionId, answer.playId, n, signal) });
			} catch (error) {
				if (!cannotRun(error) || renewing) throw error;
				return oldPlayer(reply, !(error instanceof Error && 'code' in error && error.code === 'unsupported'));
			}
			if (disposed) {
				playback.close();
				throw new DOMException('The playback session ended', 'AbortError');
			}
			const settled: StartReply = { ...reply, data: withoutProtectedFields(reply.data) };
			if (renewing) {
				renewing.replace(playback);
				return { reply: settled, play: renewing };
			}
			const play = createProtectedPlay(answer.playId, shown, playback, () => { plays.delete(answer.playId); });
			plays.set(answer.playId, play);
			return { reply: settled, play, discard: () => play.close() };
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
