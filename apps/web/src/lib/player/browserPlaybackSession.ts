import { API_REQUEST_TIMEOUT_MS, ApiClient, ApiError } from '../api/client.js';
import type { AccountSession } from '../auth-fence.js';
import { createBrowserPlaybackGrant, type BrowserPlaybackSource } from './browserPlaybackGrant.js';
import { protectedPlayerAllowed } from './protected/capability.js';

export type PrivateListeningState = { enabled: boolean; pending: boolean; feedback: string };
const PRIVATE_TTL_MS = 6 * 60 * 60 * 1000;
export function createBrowserPlaybackSession(
	owner: AccountSession, binding: string, show: (state: PrivateListeningState) => void, fetchFn?: typeof fetch,
	playbackSessionId?: string
) {
	const lifetime = new AbortController();
	const signal = AbortSignal.any([owner.signal, lifetime.signal]);
	const isCurrent = () => !signal.aborted && owner.isCurrent();
	const api = new ApiClient({ baseUrl: '', fetchFn, session: { owner, binding } });
	// The protected player's code is fetched only for an account the session read allowed to use it.
	const protectedStarter = protectedPlayerAllowed(binding)
		? import('./protected/start.js').then(({ createProtectedStarter }) =>
			createProtectedStarter((...args) => api.fetchPlayPiece(...args))).catch(() => undefined)
		: undefined;
	const grant = createBrowserPlaybackGrant(owner, binding, async ({ trackId, playbackSessionId, playId, autoAdvance }, signal) => {
		const wall = Date.now(), monotonic = performance.now();
		const post = (clientPub?: string) => api.writeBrowserPlayback({ track_id: trackId, session_id: playbackSessionId, play_id: playId,
			auto_advance: autoAdvance, ...(clientPub && { client_pub: clientPub }) }, signal);
		// Without the capability nothing is awaited, so the start is dispatched inside the fence as before.
		const starter = protectedStarter && await protectedStarter;
		const started = starter && await starter.start({ trackId, playbackSessionId, playId }, post);
		const { status, data, headers } = started?.reply ?? await post();
		if (status !== 200) return void started?.discard?.();
		const protectedPlay = started?.play && { protectedPlay: started.play, discardProtected: started.discard };
		const ttl = headers.get('x-nntune-playback-ttl');
		if (ttl === null || !/^\d{1,3}$/.test(ttl)) return { data, ...protectedPlay };
		const duration = Number(ttl) * 1000;
		return { data, ...protectedPlay, expired: () => Math.max(Date.now() - wall, performance.now() - monotonic) >= duration };
	}, playbackSessionId);
	let enabled = false, uncertain = false, pending = false;
	let tail = Promise.resolve();
	function serialize<T>(work: () => Promise<T>) {
		const result = tail.then(work);
		tail = result.then(() => {}, () => {});
		return result;
	}
	let expiry: ReturnType<typeof setTimeout> | undefined, expired: (() => boolean) | undefined;
	function expire() {
		if (!enabled || !isCurrent()) return;
		enabled = false;
		uncertain = true;
		show({ enabled, pending, feedback: 'Confirm private listening again to start another track.' });
	}
	return {
		owner, binding,
		dispose() { lifetime.abort(); grant.dispose(); clearTimeout(expiry); void protectedStarter?.then((starter) => starter?.dispose()); },
		setPrivate(next: boolean) {
			if (!isCurrent() || pending) return;
			pending = true;
			show({ enabled, pending, feedback: '' });
			return serialize(async () => {
				let feedback = 'Could not change private listening.';
				try {
					const wall = Date.now(), monotonic = performance.now();
					const dispatched = await owner.run(() => isCurrent() && {
						pending: api.writeBrowserPlayback({ session_id: grant.playbackSessionId, enabled: next }, signal)
							.then((reply) => ({ reply }), (error: unknown) => ({ error }))
					});
					if (!dispatched) return;
					const result = await dispatched.pending;
					if (!isCurrent()) return;
					if ('error' in result) throw result.error;
					const { status, data } = result.reply;
					const ack = data as { session_id?: unknown; private_until?: unknown } | null;
					const advertised = Number.isSafeInteger(ack?.private_until) ? Number(ack?.private_until) * 1000 - wall : 0;
					const remaining = () => Math.min(PRIVATE_TTL_MS, advertised) - API_REQUEST_TIMEOUT_MS -
						Math.max(Date.now() - wall, performance.now() - monotonic);
					uncertain = true;
					if (status !== 200 || ack?.session_id !== grant.playbackSessionId ||
						(next ? remaining() <= 0 : ack.private_until !== null)) return;
					await owner.run(() => {
						if (!isCurrent() || (next && remaining() <= 0)) return;
						clearTimeout(expiry);
						enabled = next;
						uncertain = false;
						feedback = '';
						expired = next ? () => remaining() <= 0 : undefined;
						if (next) expiry = setTimeout(expire, remaining());
					});
				} catch (error) {
					uncertain ||= !(error instanceof ApiError && error.status >= 400 && error.status < 500);
				} finally {
					pending = false;
					if (isCurrent()) show({ enabled, pending, feedback });
				}
			});
		},
		open(trackId: string, current: () => boolean, publish: (source: BrowserPlaybackSource) => void, playId?: string,
			onDiscarded?: () => void, autoAdvance?: boolean) {
			return serialize(() => grant.open({ trackId, playId, autoAdvance }, signal, () => {
				if (expired?.()) expire();
				return (playId !== undefined || !uncertain) && current();
			}, publish, onDiscarded));
		}
	};
}
