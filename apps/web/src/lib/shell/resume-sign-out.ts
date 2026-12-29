import { PUBLIC_API_BASE_URL } from '$app/env/public';
import {
	clearPendingSignOut, generation, KEEPS_UNSENT, LIVE_SIGN_OUT_LOCK_PREFIX, PAGE, readPendingSignOut,
	runPendingSignOut, signInSettled, subscribeAuthFenceInvalidation, validSessionBinding,
	type PendingSignOut, type PendingSignOutState
} from '../auth-fence.js';
import { notifyLocalAuthTransition } from '../auth-transition.js';
import { clearSignedInEmail } from '../signed-in-email.js';

const FETCH_TIMEOUT_MS = 15_000;
const LEAVE_SETTLE_MS = 5_000;
const LEAVE_POLL_MS = 500;
const SW_REG_MS = 300;
const SW_STATUS_MS = 30_000;
// Matches public-routes.ts PUBLIC_BASES without forcing it to be exported from the root layout chunk.
const PUBLIC_PATH = /^\/(?:$|login(?:\/|$)|signup(?:\/|$)|pricing(?:\/|$)|demo(?:\/|$)|auth(?:\/|$)|s(?:\/|$))/;

let active: Promise<boolean> | undefined;

async function timedFetch(url: string, init: RequestInit, parentSignal: AbortSignal): Promise<Response> {
	const controller = new AbortController();
	const onAbort = () => controller.abort(parentSignal.reason);
	parentSignal.addEventListener('abort', onAbort, { once: true });
	const timer = setTimeout(() => controller.abort(), FETCH_TIMEOUT_MS);
	try {
		return await fetch(url, { ...init, signal: controller.signal });
	} finally {
		clearTimeout(timer);
		parentSignal.removeEventListener('abort', onAbort);
	}
}

function waitUnlessAborted(ms: number, signal: AbortSignal): Promise<void> {
	if (ms <= 0 || signal.aborted) return Promise.resolve();
	return new Promise((resolve) => {
		const onAbort = () => {
			clearTimeout(timer);
			resolve();
		};
		const timer = setTimeout(() => {
			signal.removeEventListener('abort', onAbort);
			resolve();
		}, ms);
		signal.addEventListener('abort', onAbort, { once: true });
	});
}

async function finishLocally(): Promise<void> {
	const { invalidateLibraryCache } = await import('../library/cache.js');
	const purge = invalidateLibraryCache();
	clearSignedInEmail();
	notifyLocalAuthTransition();
	await purge;
	if (!PUBLIC_PATH.test(window.location.pathname)) {
		window.location.replace('/login');
	}
}

async function isSignOutTabAlive(id: string): Promise<boolean> {
	const locks = globalThis.navigator?.locks;
	if (!locks) return false;
	try {
		const free = await locks.request(`${LIVE_SIGN_OUT_LOCK_PREFIX}${id}`, { mode: 'shared', ifAvailable: true }, (lock) => !!lock);
		return !free;
	} catch {
		return false;
	}
}

async function querySignOutWorkerStatus(id: string, signal: AbortSignal): Promise<{ ok: boolean; handled?: boolean; switched?: boolean } | null> {
	const sw = globalThis.navigator?.serviceWorker;
	if (!sw || typeof MessageChannel === 'undefined' || signal.aborted) return null;
	let worker: ServiceWorker | null | undefined = sw.controller;
	if (!worker && sw.getRegistration) {
		let regTimer: ReturnType<typeof setTimeout> | undefined;
		try {
			const reg = await Promise.race([
				sw.getRegistration('/'),
				new Promise<undefined>((resolve) => (regTimer = setTimeout(resolve, SW_REG_MS, undefined)))
			]);
			worker = reg?.active;
		} catch {
			return null;
		} finally {
			clearTimeout(regTimer);
		}
	}
	if (!worker || signal.aborted) return null;
	return await new Promise<{ ok: boolean; handled?: boolean; switched?: boolean } | null>((resolve) => {
		let done = false;
		const channel = new MessageChannel();
		const finish = (value: { ok: boolean; handled?: boolean; switched?: boolean } | null) => {
			if (done) return;
			done = true;
			clearTimeout(timer);
			signal.removeEventListener('abort', onAbort);
			try { channel.port1.close(); } catch {}
			resolve(value);
		};
		const onAbort = () => finish(null);
		const timer = setTimeout(() => finish(null), SW_STATUS_MS);
		signal.addEventListener('abort', onAbort, { once: true });
		channel.port1.onmessage = ({ data }) => {
			if (data && typeof data === 'object' && 'ok' in data) {
				finish({
					ok: Boolean(data.ok),
					...('handled' in data && data.handled ? { handled: true } : {}),
					...('switched' in data && data.switched ? { switched: true } : {})
				});
			} else {
				finish(null);
			}
		};
		try {
			worker.postMessage({ type: 'status', id }, [channel.port2]);
		} catch {
			finish(null);
		}
	});
}

export function resumePendingSignOut(): Promise<boolean> {
	if (typeof window === 'undefined') return Promise.resolve(false);
	if (active) return active;
	const initial = readPendingSignOut();
	if (!initial) return Promise.resolve(false);
	const matches = (entry: PendingSignOut) => {
		if (entry.binding) return true;
		const current = generation();
		return current === entry.from || current === entry.gen;
	};
	const run = (async () => {
		let marker = initial;
		const syncMarker = async (): Promise<boolean> => {
			await signInSettled();
			const latest = readPendingSignOut();
			if (!latest || latest.id !== marker.id || !matches(latest)) {
				if (latest?.id === marker.id && !matches(latest)) clearPendingSignOut(marker.id);
				return false;
			}
			marker = latest;
			return true;
		};
		if (!matches(marker) && !(await syncMarker())) return false;
		if (await isSignOutTabAlive(marker.id)) return false;
		const base = PUBLIC_API_BASE_URL.replace(/\/+$/, '');
		let guard = new AbortController();
		let aborted = false;
		let invalidated = false;
		let swHandled = false;
		subscribeAuthFenceInvalidation(() => {
			if (!marker.binding) {
				aborted = true;
				guard.abort();
				return;
			}
			invalidated = true;
			if (readPendingSignOut()?.id !== marker.id) {
				aborted = true;
				guard.abort();
			}
		}, guard.signal);
		const verify = async (): Promise<PendingSignOutState> => {
			try {
				const response = await timedFetch(`${base}/v1/me/likes/session`, {
					method: 'GET',
					credentials: 'include',
					cache: 'no-store',
					redirect: 'error',
					headers: { ...PAGE, accept: 'application/json' }
				}, guard.signal);
				if (response.status === 401 || response.status === 403) return 'signed-out';
				if (!response.ok) return 'unknown';
				if (!marker.binding) return 'signed-in';
				const body = await response.json().catch(() => null) as { session_binding?: unknown } | null;
				if (!validSessionBinding(body?.session_binding)) return 'unknown';
				return body.session_binding === marker.binding ? 'signed-in' : 'switched';
			} catch {
				return 'unknown';
			}
		};
		const dispatch = () => timedFetch(`${base}${marker.path}`, {
			method: 'POST',
			credentials: 'include',
			cache: 'no-store',
			redirect: 'error',
			body: '{}',
			headers: { ...PAGE, ...KEEPS_UNSENT, accept: 'application/json', 'content-type': 'application/json' }
		}, guard.signal);
		try {
			settle: if (marker.leftAt !== undefined) {
				const swStatus = await querySignOutWorkerStatus(marker.id, guard.signal);
				if (swStatus?.handled) swHandled = true;
				if (aborted || !matches(marker)) {
					if (marker.binding) {
						if (!matches(marker)) clearPendingSignOut(marker.id);
						return false;
					}
					if (!(await syncMarker())) return false;
					guard = new AbortController();
					break settle;
				}
				if (swStatus?.switched) {
					clearPendingSignOut(marker.id);
					return false;
				}
				if (swStatus?.ok) {
					if (invalidated && marker.binding) {
						const check = await verify();
						if (check === 'switched') {
							clearPendingSignOut(marker.id);
							return false;
						}
						if (check !== 'signed-out') return false;
					}
					clearPendingSignOut(marker.id);
					await finishLocally();
					return true;
				}
				if (!swStatus?.handled) {
					while (true) {
						const state = await verify();
						if (aborted || !matches(marker)) {
							if (marker.binding) {
								if (!matches(marker)) clearPendingSignOut(marker.id);
								return false;
							}
							if (!(await syncMarker())) return false;
							guard = new AbortController();
							break settle;
						}
						if (state === 'switched') {
							clearPendingSignOut(marker.id);
							return false;
						}
						if (state === 'signed-out') {
							clearPendingSignOut(marker.id);
							await finishLocally();
							return true;
						}
						if (state !== 'signed-in') return false;
						const remaining = Math.min(LEAVE_SETTLE_MS, Math.max(0, LEAVE_SETTLE_MS - (Date.now() - marker.leftAt)));
						if (remaining <= 0) break;
						await waitUnlessAborted(Math.min(LEAVE_POLL_MS, remaining), guard.signal);
						if (aborted || !matches(marker)) {
							if (marker.binding) {
								if (!matches(marker)) clearPendingSignOut(marker.id);
								return false;
							}
							if (!(await syncMarker())) return false;
							guard = new AbortController();
							break settle;
						}
					}
				}
			}
			const verifyForRun: () => Promise<PendingSignOutState> =
				!marker.binding && (marker.leftAt === undefined || swHandled)
					? async () => 'signed-in'
					: verify;
			const outcome = await runPendingSignOut(marker, verifyForRun, dispatch);
			if (outcome === 'signed-out') {
				await finishLocally();
				return true;
			}
			return false;
		} finally {
			guard.abort();
		}
	})().finally(() => {
		active = undefined;
	});
	active = run;
	return run;
}
