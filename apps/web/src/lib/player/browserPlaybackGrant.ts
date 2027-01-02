import { ApiError } from '../api/errors.js';
import { validSessionBinding, type AccountSession } from '../auth-fence.js';
import type { ProtectedPlay } from './protected/play.js';
import type { QueuedPlaySource } from './queueController.js';

type Target = { readonly trackId: string; readonly playId?: string; readonly resume?: boolean; readonly autoAdvance?: boolean; readonly beside?: boolean };
type Owner = { readonly sessionBinding: string; readonly playbackSessionId: string };
type Reply = Owner & { trackId: string; playId: string; durationMs: number };
type Prepare = (request: Owner & Target, signal: AbortSignal) => Promise<{
	data: unknown; protectedPlay?: ProtectedPlay; discardProtected?: () => void
} | undefined>;
export type BrowserPlaybackSource = QueuedPlaySource & {
	readonly trackId: string;
	readonly playId: string;
	readonly protectedPlay?: ProtectedPlay;
};

export type GrantOpenHooks = {
	readonly onDispatched?: () => void;
	readonly onOffline?: () => void;
	readonly onIssued?: (playId: string) => void;
	readonly onDiscarded?: () => void;
	readonly onMissing?: (current: boolean) => void;
};

function validId(value: unknown): value is string {
	return typeof value === 'string' && /^[A-Za-z0-9_-]{1,512}$/.test(value);
}

/** The API's reply, when it is a whole receipt for exactly what was asked. */
export function receiptFor(data: unknown, { sessionBinding, playbackSessionId, trackId, playId }: Owner & Target): Reply | undefined {
	const reply = data as Reply | undefined;
	if (!reply || Object.keys(reply).length !== 5 || reply.sessionBinding !== sessionBinding ||
		reply.playbackSessionId !== playbackSessionId || reply.trackId !== trackId || !validId(reply.playId) ||
		(playId !== undefined && reply.playId !== playId) || !Number.isSafeInteger(reply.durationMs) || reply.durationMs <= 0) return;
	return reply;
}

export function createBrowserPlaybackGrant(owner: AccountSession, sessionBinding: string, prepare?: Prepare, playbackSessionId: string = crypto.randomUUID()) {
	const lifetime = new AbortController();
	let opening = false;
	return {
		playbackSessionId,
		dispose: () => lifetime.abort(),
		async open(
			{ trackId, playId, resume, autoAdvance, beside }: Target, cancellation: AbortSignal, isCurrent: () => boolean,
			publish: (source: BrowserPlaybackSource, durationMs: number) => void, hooks?: GrantOpenHooks
		): Promise<boolean> {
			const signal = AbortSignal.any([owner.signal, lifetime.signal, cancellation]);
			const ownsAccount = () => !signal.aborted && owner.isCurrent();
			const current = () => ownsAccount() && isCurrent();
			if (opening || !prepare || !current() || !validSessionBinding(sessionBinding) || !validId(trackId) ||
				(playId !== undefined && !validId(playId))) return false;
			opening = true;
			let discardProtected: (() => void) | undefined;
			try {
				const dispatched = await owner.run(() => {
					if (!current()) return;
					if (playId === undefined) hooks?.onDispatched?.();
					return {
						pending: prepare({ sessionBinding, playbackSessionId, trackId, playId, ...(resume && { resume }), ...(autoAdvance && { autoAdvance }), ...(beside && { beside }) }, signal).catch((error) => {
							if (playId && ownsAccount() && error instanceof ApiError && error.status === 404 && error.code === 'not_found' && !error.retryable) {
								hooks?.onMissing?.(current());
							} else if (playId && current() && !(error instanceof ApiError) && (error as { name?: unknown } | null)?.name !== 'AbortError') {
								hooks?.onOffline?.();
							}
							return undefined;
						})
					};
				});
				if (!dispatched) return false;
				const prepared = await dispatched.pending;
				discardProtected = prepared?.discardProtected;
				const reply = receiptFor(prepared?.data, { sessionBinding, playbackSessionId, trackId, playId });
				if (!reply) return false;
				const { playId: issuedPlayId, durationMs } = reply;
				return (await owner.run(() => {
					if (!ownsAccount()) return false;
					if (playId === undefined) hooks?.onIssued?.(issuedPlayId);
					if (!isCurrent()) {
						hooks?.onDiscarded?.();
						return false;
					}
					const protectedPlay = prepared?.protectedPlay;
					publish({ streamUrl: protectedPlay ? `protected:${issuedPlayId}` : `/v1/plays/media/${trackId}/${playbackSessionId}/${issuedPlayId}`, trackId,
						playId: issuedPlayId, isCurrent: ownsAccount, ...(protectedPlay && { protectedPlay }) }, durationMs);
					discardProtected = undefined;
					return true;
				})) ?? false;
			} finally {
				opening = false;
				discardProtected?.();
			}
		}
	};
}
