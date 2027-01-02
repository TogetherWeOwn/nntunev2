import { API_REQUEST_TIMEOUT_MS, ApiClient, ApiError } from '../api/client.js';
import type { AccountSession } from '../auth-fence.js';
import { createBrowserPlaybackGrant, receiptFor, type BrowserPlaybackSource, type GrantOpenHooks } from './browserPlaybackGrant.js';
import { protectedPlayerAllowed } from './protected/capability.js';
import { parseSolo, type SoloDevice, type UnsyncedDevice } from './devicesApi.js';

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
	const protectedStarter = protectedPlayerAllowed(binding)
		? import('./protected/start.js').then(({ createProtectedStarter }) =>
			createProtectedStarter((...args) => api.fetchPlayPiece(...args), releaseWhenIdle, () => opens > 0)).catch(() => undefined)
		: undefined;
	let opens = 0, releasing: ReturnType<typeof setTimeout> | undefined;
	/** After the caller has reported the failure or begun its next start, because the pause that follows cancels both. */
	function releaseWhenIdle() {
		clearTimeout(releasing);
		if (protectedStarter) releasing = setTimeout(() => { if (!opens) void protectedStarter.then((starter) => starter?.release()); });
	}
	// The next song's play is opened before the current one ends, and from then on the API knows only that one.
	let newest: { trackId: string; playId: string } | undefined;
	const grant = createBrowserPlaybackGrant(owner, binding, async ({ trackId, playbackSessionId, playId, resume, autoAdvance, beside }, signal) => {
		const post = (clientPub?: string, protocol?: number) => api.writeBrowserPlayback({ track_id: trackId, session_id: playbackSessionId, play_id: playId,
			auto_advance: autoAdvance, ...(beside && { beside: true as const }), client_pub: clientPub, protocol }, signal);
		const starter = protectedStarter && await protectedStarter;
		const started = starter && await starter.start({ trackId, playbackSessionId, playId, resume }, post);
		const { status, data } = started?.reply ?? await post();
		if (status !== 200) return void started?.discard?.();
		newest = receiptFor(data, { sessionBinding: binding, playbackSessionId, trackId, playId }) ?? newest;
		return { data, ...(started?.play && { protectedPlay: started.play, discardProtected: started.discard }) };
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
	const gone = (error: unknown) => error instanceof ApiError && error.status === 404 && error.code === 'not_found' && !error.retryable;
	/** A question to the start route that starts nothing. */
	function ask(put: () => { track_id: string; play_id?: string; check?: true; stop_others?: true; device?: UnsyncedDevice } | undefined) {
		return serialize(async (): Promise<{ reply?: { status: number; data: unknown }; error?: unknown }> => {
			if (expired?.()) expire();
			const question = put();
			if (!question || !isCurrent() || (!question.play_id && uncertain)) return {};
			const dispatched = await owner.run(() => isCurrent() && {
				pending: api.writeBrowserPlayback({ ...question, session_id: grant.playbackSessionId }, signal)
					.then((reply) => ({ reply }), (error: unknown) => ({ error }))
			});
			return dispatched ? dispatched.pending : {};
		});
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
		open(
			trackId: string, current: () => boolean, publish: (source: BrowserPlaybackSource) => void,
			{ playId, resume, autoAdvance, beside, onDispatched, onIssued, onDiscarded, onMissing, onOffline }:
				{ playId?: string; resume?: boolean; autoAdvance?: boolean; beside?: boolean } & GrantOpenHooks = {}
		) {
			opens += 1;
			clearTimeout(releasing);
			let under = true;
			const settle = () => { if (under) opens -= 1; under = false; };
			return serialize(() => grant.open({ trackId, playId, resume, autoAdvance, beside }, signal, () => {
				if (expired?.()) expire();
				return (playId !== undefined || !uncertain) && current();
			}, (source) => {
				settle();
				publish(source);
			}, { onDispatched, onIssued, onDiscarded, onMissing, onOffline })).then((published) => {
				settle();
				if (!published) releaseWhenIdle();
				return published;
			}, (error) => {
				settle();
				releaseWhenIdle();
				throw error;
			});
		},
		/**
		 * Whether the API would start this track here now, or with `playId` let that play go on. It changes nothing there.
		 * 'room' when it can start beside the devices that play.
		 */
		async check(trackId: string, playId?: string): Promise<'yes' | 'room' | 'missing' | 'no'> {
			const { reply, error } = await ask(() => ({ track_id: trackId, ...(playId ? { play_id: playId } : { check: true as const }) }));
			if (reply?.status === 200) {
				if (!playId && (reply.data as { room?: unknown } | null)?.room === true) return 'room';
				return !playId || receiptFor(reply.data, { sessionBinding: binding, playbackSessionId: grant.playbackSessionId, trackId, playId }) ? 'yes' : 'no';
			}
			if (!(error instanceof ApiError)) return 'no';
			if (playId) return gone(error) ? 'missing' : 'no';
			// An API from before this question refuses it, and only the start itself can tell.
			return error.status === 400 ? 'yes' : 'no';
		},
		/** Whether what this page opened last is still the member's newest play. 'missing' once a start elsewhere has replaced it. */
		async holds(): Promise<'yes' | 'missing' | 'no'> {
			const { reply, error } = await ask(() => newest && { track_id: newest.trackId, play_id: newest.playId });
			return reply?.status === 200 ? 'yes' : gone(error) ? 'missing' : 'no';
		},
		/**
		 * For a page whose device syncs get no answer: asks the others to pause, unless the API would not start this track here.
		 * 'wait' while one still plays, 'unknown' from an API that does not know this. `solo` played alone and is out of reach.
		 */
		async stopOthers(trackId: string, visit: number): Promise<{ free: 'yes' | 'no' | 'wait' | 'unknown'; solo?: SoloDevice | null }> {
			const { reply, error } = await ask(() => ({ track_id: trackId, check: true, stop_others: true, visit }));
			const said = reply?.data as { playing?: unknown; solo?: unknown } | null | undefined;
			if (typeof said?.playing === 'boolean') return { free: said.playing ? 'wait' : 'yes', solo: parseSolo(said.solo) };
			return { free: error instanceof ApiError && error.status > 400 && error.status < 500 ? 'no' : 'unknown' };
		},
		/**
		 * For a page whose device syncs get no answer: says what it does, so that a start elsewhere waits until it has stopped.
		 * 'stop' when one waits or has replaced its play, 'unknown' when the API did not take the report.
		 */
		async report(trackId: string, visit: number, device: UnsyncedDevice): Promise<'heard' | 'stop' | 'unknown'> {
			const { reply, error } = await ask(() => ({ track_id: newest?.trackId ?? trackId, ...(newest && { play_id: newest.playId }), device, visit }));
			if (reply?.status === 200) return (reply.data as { stop?: unknown } | null)?.stop === true ? 'stop' : 'heard';
			if (!(error instanceof ApiError)) return 'unknown';
			// An API from before this report refuses it. It can still say that the play was replaced.
			return (error.status === 400 ? await this.holds() === 'missing' : newest && gone(error)) ? 'stop' : 'unknown';
		}
	};
}
