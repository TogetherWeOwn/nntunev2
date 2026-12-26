import { PUBLIC_API_BASE_URL } from '$app/env/public';
import {
	clearPendingSignOut, generation, KEEPS_UNSENT, PAGE, readPendingSignOut, runPendingSignOut,
	subscribeAuthFenceInvalidation, type PendingSignOutState
} from '../auth-fence.js';
import { notifyLocalAuthTransition } from '../auth-transition.js';
import { clearSignedInEmail } from '../signed-in-email.js';

const FETCH_TIMEOUT_MS = 5_000;
const LEAVE_SETTLE_MS = 1_500;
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

export function resumePendingSignOut(): Promise<boolean> {
	if (typeof window === 'undefined') return Promise.resolve(false);
	if (active) return active;
	const marker = readPendingSignOut();
	if (!marker) return Promise.resolve(false);
	const matches = () => {
		const current = generation();
		return current === marker.from || current === marker.gen;
	};
	if (!matches()) {
		clearPendingSignOut(marker.id);
		return Promise.resolve(false);
	}
	const run = (async () => {
		const base = PUBLIC_API_BASE_URL.replace(/\/+$/, '');
		const guard = new AbortController();
		let aborted = false;
		subscribeAuthFenceInvalidation(() => {
			aborted = true;
			guard.abort();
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
				if (response.status === 401) return 'signed-out';
				return response.ok ? 'signed-in' : 'unknown';
			} catch {
				return 'unknown';
			}
		};
		const dispatch = () => timedFetch(`${base}${marker.path}`, {
			method: 'POST',
			keepalive: true,
			credentials: 'include',
			cache: 'no-store',
			redirect: 'error',
			body: '{}',
			headers: { ...PAGE, ...KEEPS_UNSENT, accept: 'application/json', 'content-type': 'application/json' }
		}, guard.signal);
		try {
			if (marker.leftAt !== undefined) {
				const first = await verify();
				if (aborted || !matches()) {
					if (!matches()) clearPendingSignOut(marker.id);
					return false;
				}
				if (first === 'signed-out') {
					clearPendingSignOut(marker.id);
					await finishLocally();
					return true;
				}
				if (first !== 'signed-in') return false;
				const remaining = Math.min(LEAVE_SETTLE_MS, Math.max(0, LEAVE_SETTLE_MS - (Date.now() - marker.leftAt)));
				await waitUnlessAborted(remaining, guard.signal);
				if (aborted || !matches()) {
					if (!matches()) clearPendingSignOut(marker.id);
					return false;
				}
			}
			const outcome = await runPendingSignOut(marker, verify, dispatch);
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
