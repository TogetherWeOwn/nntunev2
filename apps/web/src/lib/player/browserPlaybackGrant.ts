import { validSessionBinding, type AccountSession } from '../auth-fence.js';
import type { ProtectedPlay } from './protected/play.js';
import type { QueuedPlaySource } from './queueController.js';

type Target = { readonly trackId: string; readonly playId?: string; readonly autoAdvance?: boolean };
type Owner = { readonly sessionBinding: string; readonly playbackSessionId: string };
type Reply = Owner & { trackId: string; playId: string; durationMs: number };
type Prepare = (request: Owner & Target, signal: AbortSignal) => Promise<{
	data: unknown; expired?: () => boolean; protectedPlay?: ProtectedPlay; discardProtected?: () => void
} | undefined>;
export type BrowserPlaybackSource = QueuedPlaySource & {
	readonly trackId: string;
	readonly playId: string;
	readonly expired?: () => boolean;
	/** Set when the engine, not an <audio> element, plays this grant. Its stream URL is only a marker. */
	readonly protectedPlay?: ProtectedPlay;
};

function validId(value: unknown): value is string {
	return typeof value === 'string' && /^[A-Za-z0-9_-]{1,512}$/.test(value);
}

/** Expose only the media locator and duration for one verified account and tab. */
export function createBrowserPlaybackGrant(owner: AccountSession, sessionBinding: string, prepare?: Prepare, playbackSessionId: string = crypto.randomUUID()) {
	const lifetime = new AbortController();
	let opening = false;
	return {
		playbackSessionId,
		dispose: () => lifetime.abort(),
		async open(
			{ trackId, playId, autoAdvance }: Target, cancellation: AbortSignal, isCurrent: () => boolean,
			publish: (source: BrowserPlaybackSource, durationMs: number) => void, onDiscarded?: () => void
		): Promise<boolean> {
			const signal = AbortSignal.any([owner.signal, lifetime.signal, cancellation]);
			const ownsAccount = () => !signal.aborted && owner.isCurrent();
			const current = () => ownsAccount() && isCurrent();
			if (opening || !prepare || !current() || !validSessionBinding(sessionBinding) || !validId(trackId) ||
				(playId !== undefined && !validId(playId))) return false;
			opening = true;
			let discardProtected: (() => void) | undefined;
			try {
				// Hold the auth fence for dispatch and publication. The transport
				// observes cancellation while its response is pending.
				const dispatched = await owner.run(() => current() && {
					pending: prepare({ sessionBinding, playbackSessionId, trackId, playId, ...(autoAdvance && { autoAdvance }) }, signal).catch(() => undefined)
				});
				if (!dispatched) return false;
				const prepared = await dispatched.pending;
				discardProtected = prepared?.discardProtected;
				const reply = prepared?.data as Reply | undefined;
				if (!reply || Object.keys(reply).length !== 5 || reply.sessionBinding !== sessionBinding ||
					reply.playbackSessionId !== playbackSessionId || reply.trackId !== trackId || !validId(reply.playId) ||
					(playId !== undefined && reply.playId !== playId) || !Number.isSafeInteger(reply.durationMs) || reply.durationMs <= 0) return false;
				const { playId: issuedPlayId, durationMs } = reply;
				return (await owner.run(() => {
					if (!ownsAccount()) return false;
					if (!isCurrent()) {
						// The verified new receipt may already have replaced the previous lease.
						onDiscarded?.();
						return false;
					}
					const protectedPlay = prepared?.protectedPlay;
					publish({ streamUrl: protectedPlay ? `protected:${issuedPlayId}` : `/v1/plays/media/${trackId}/${playbackSessionId}/${issuedPlayId}`, trackId,
						playId: issuedPlayId, expired: prepared?.expired, isCurrent: ownsAccount, ...(protectedPlay && { protectedPlay }) }, durationMs);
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
