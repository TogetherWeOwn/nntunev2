// Dedicated watchdog service worker for sign-outs that are waiting on playlist edits.
// Intentionally has no fetch handler so it never intercepts page, asset, or API traffic.
const AUTH_LOCK = 'nntune.auth.cookie-transition.v1';
const PENDING_PREFIX = 'nntune.auth.pending.v1.';
const WATCH_PREFIX = 'nntune.signout.watch.';
const PATHS = new Set(['/v1/session/logout', '/v1/session/revoke-all']);
const WATCH_MS = 30_000;
const SETTLE_MS = 50;
const LOCK_MS = 1_500;
const FETCH_MS = 15_000;
const RESULT_MS = 60_000;

/** @type {Map<string, { url: string; fromGen: string; nextGen: string; sourceId: string | undefined }>} */
const armed = new Map();
/** @type {Set<string>} */
const cancelled = new Set();
/** @type {Map<string, Promise<boolean>>} */
const inflight = new Map();
/** @type {Map<string, { ok: boolean; expires: number }>} */
const results = new Map();

function timedSignal(ms) {
	const controller = new AbortController();
	const timer = setTimeout(() => controller.abort(), ms);
	return {
		signal: controller.signal,
		clear: () => clearTimeout(timer)
	};
}

function pruneResults() {
	const now = Date.now();
	for (const [id, entry] of results) {
		if (entry.expires <= now) results.delete(id);
	}
}

function buildUrl(base, path) {
	if (typeof path !== 'string' || !PATHS.has(path) || typeof base !== 'string') return null;
	const cleanBase = base.replace(/\/+$/, '');
	let url;
	try {
		url = cleanBase ? new URL(`${cleanBase}${path}`) : new URL(path, self.location.origin);
	} catch {
		return null;
	}
	if (
		(url.protocol !== 'http:' && url.protocol !== 'https:') ||
		url.search ||
		url.hash ||
		url.username ||
		url.password ||
		!url.pathname.endsWith(path)
	) {
		return null;
	}
	return url.href;
}

async function cachePending() {
	try {
		if (!self.caches?.keys) return false;
		return (await self.caches.keys()).some((key) => key.startsWith(PENDING_PREFIX));
	} catch {
		return true;
	}
}

async function notifyOtherTabs(id, entry) {
	try {
		if (!self.clients?.matchAll) return;
		const windows = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
		for (const client of windows) {
			if (entry.sourceId && client.id === entry.sourceId) continue;
			try {
				client.postMessage({ type: 'signed-out', id, fromGen: entry.fromGen, nextGen: entry.nextGen });
			} catch {}
		}
	} catch {}
}

function sendOnce(id, entry) {
	const existing = inflight.get(id);
	if (existing) return existing;
	const run = (async () => {
		let ok = false;
		try {
			const locks = self.navigator?.locks;
			if (!locks) {
				armed.delete(id);
				return false;
			}
			const free = await locks.request(AUTH_LOCK, { mode: 'shared', ifAvailable: true }, (lock) => !!lock);
			if (!free || cancelled.has(id) || !armed.has(id)) {
				armed.delete(id);
				return false;
			}
			const lockTimeout = timedSignal(LOCK_MS);
			try {
				ok = await locks.request(AUTH_LOCK, { signal: lockTimeout.signal }, async () => {
					if (cancelled.has(id) || !armed.has(id)) {
						armed.delete(id);
						return false;
					}
					armed.delete(id);
					if ((await cachePending()) || cancelled.has(id)) return false;
					const fetchTimeout = timedSignal(FETCH_MS);
					try {
						const response = await fetch(entry.url, {
							method: 'POST',
							credentials: 'include',
							cache: 'no-store',
							redirect: 'error',
							body: '{}',
							headers: {
								'x-nntune-page': '1',
								'x-nntune-session-binding': 'keeps-unsent',
								accept: 'application/json',
								'content-type': 'application/json'
							},
							signal: fetchTimeout.signal
						});
						if (response.ok || response.status === 401) {
							await notifyOtherTabs(id, entry);
							return true;
						}
						return false;
					} finally {
						fetchTimeout.clear();
					}
				});
			} finally {
				lockTimeout.clear();
			}
			return Boolean(ok);
		} catch {
			armed.delete(id);
			return false;
		} finally {
			armed.delete(id);
			results.set(id, { ok: Boolean(ok), expires: Date.now() + RESULT_MS });
			inflight.delete(id);
		}
	})();
	inflight.set(id, run);
	return run;
}

async function finishWatch(id, entry) {
	if (cancelled.has(id) || !armed.has(id)) return;
	await new Promise((resolve) => setTimeout(resolve, SETTLE_MS));
	if (cancelled.has(id) || !armed.has(id)) return;
	await sendOnce(id, entry);
}

self.addEventListener('install', () => {
	self.skipWaiting();
});

self.addEventListener('activate', (event) => {
	event.waitUntil(self.clients.claim());
});

self.addEventListener('message', (event) => {
	const data = event.data;
	if (!data || typeof data !== 'object') return;
	const reply = event.ports?.[0];

	if (data.type === 'arm') {
		pruneResults();
		const { id, lock, base, path, fromGen, nextGen } = data;
		const url = buildUrl(base, path);
		if (
			!self.navigator?.locks ||
			typeof id !== 'string' ||
			!id ||
			typeof lock !== 'string' ||
			!lock.startsWith(WATCH_PREFIX) ||
			!url ||
			typeof fromGen !== 'string' ||
			!fromGen ||
			typeof nextGen !== 'string' ||
			!nextGen ||
			cancelled.has(id)
		) {
			reply?.postMessage({ armed: false });
			return;
		}
		const sourceId = event.source && typeof event.source === 'object' && 'id' in event.source
			? event.source.id
			: undefined;
		const entry = { url, fromGen, nextGen, sourceId };
		armed.set(id, entry);
		const watchTimeout = timedSignal(WATCH_MS);
		const waiting = self.navigator.locks.request(lock, { signal: watchTimeout.signal }, () => {});
		event.waitUntil(
			waiting
				.then(
					() => finishWatch(id, entry),
					() => {
						armed.delete(id);
					}
				)
				.finally(watchTimeout.clear)
		);
		const report = (async () => {
			let hasOther = false;
			try {
				if (self.clients?.matchAll) {
					const windows = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
					hasOther = sourceId
						? windows.some((client) => client.id !== sourceId)
						: windows.length > 1;
				}
			} catch {}
			reply?.postMessage({ armed: true, hasOther });
		})();
		event.waitUntil(report);
		return;
	}

	if (data.type === 'cancel') {
		if (typeof data.id === 'string') {
			cancelled.add(data.id);
			armed.delete(data.id);
		}
		reply?.postMessage({ ok: true });
		return;
	}

	if (data.type === 'auth-mutation') {
		for (const id of armed.keys()) cancelled.add(id);
		armed.clear();
		reply?.postMessage({ ok: true });
		return;
	}

	if (data.type === 'leave') {
		const { id, base, path, fromGen, nextGen } = data;
		if (typeof id !== 'string' || !id || cancelled.has(id)) {
			reply?.postMessage({ ok: false });
			return;
		}
		const pending = inflight.get(id);
		if (pending) {
			event.waitUntil(pending.then((ok) => reply?.postMessage({ ok }), () => reply?.postMessage({ ok: false })));
			return;
		}
		const done = results.get(id);
		if (done) {
			reply?.postMessage({ ok: done.ok });
			return;
		}
		let entry = armed.get(id);
		if (!entry) {
			const url = buildUrl(base, path);
			if (!url || typeof fromGen !== 'string' || !fromGen || typeof nextGen !== 'string' || !nextGen) {
				reply?.postMessage({ ok: false });
				return;
			}
			const sourceId = event.source && typeof event.source === 'object' && 'id' in event.source
				? event.source.id
				: undefined;
			entry = { url, fromGen, nextGen, sourceId };
			armed.set(id, entry);
		} else if (typeof nextGen === 'string' && nextGen) {
			entry.nextGen = nextGen;
		}
		event.waitUntil(sendOnce(id, entry).then((ok) => reply?.postMessage({ ok }), () => reply?.postMessage({ ok: false })));
		return;
	}

	if (data.type === 'status') {
		if (!reply) return;
		const { id } = data;
		if (typeof id !== 'string' || !id) {
			reply.postMessage({ ok: false });
			return;
		}
		const replyStatus = (ok) => reply.postMessage(ok ? { ok: true } : { ok: false, handled: true });
		const pending = inflight.get(id);
		if (pending) {
			event.waitUntil(pending.then(replyStatus, () => replyStatus(false)));
			return;
		}
		const done = results.get(id);
		if (done) {
			replyStatus(done.ok);
			return;
		}
		const entry = armed.get(id);
		if (entry && !cancelled.has(id)) {
			event.waitUntil(sendOnce(id, entry).then(replyStatus, () => replyStatus(false)));
			return;
		}
		if (cancelled.has(id)) {
			replyStatus(false);
			return;
		}
		reply.postMessage({ ok: false });
	}
});
