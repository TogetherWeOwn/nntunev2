// Dedicated watchdog service worker for sign-outs that are waiting on playlist edits.
// Intentionally has no fetch handler so it never intercepts page, asset, or API traffic.
const AUTH_LOCK = 'nntune.auth.cookie-transition.v1';
const PENDING_PREFIX = 'nntune.auth.pending.v1.';
const WATCH_PREFIX = 'nntune.signout.watch.';
const PATHS = new Set(['/v1/session/logout', '/v1/session/revoke-all']);
const SESSION_PATHS = new Set(['/v1/me/likes/session']);
const VALID_BINDING = /^[\w-]{42}[AEIMQUYcgkosw048]$/;
const WATCH_MS = 30_000;
const SETTLE_MS = 50;
const LOCK_MS = 1_500;
const BOUND_LOCK_MS = 15_000;
const VERIFY_MS = 10_000;
const FETCH_MS = 15_000;
const RESULT_MS = 60_000;

/** @type {Map<string, { url: string; fromGen: string; nextGen: string; sourceId: string | undefined; binding: string | null; sessionUrl: string | null; needsVerify: boolean }>} */
const armed = new Map();
/** @type {Set<string>} */
const cancelled = new Set();
/** @type {Map<string, Promise<boolean>>} */
const inflight = new Map();
/** @type {Map<string, { ok: boolean; switched: boolean; expires: number }>} */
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

function buildUrl(base, path, allowed = PATHS) {
	if (typeof path !== 'string' || !allowed.has(path) || typeof base !== 'string') return null;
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

function parseBinding(base, binding) {
	if (binding === undefined) return { ok: true, binding: null, sessionUrl: null };
	if (typeof binding !== 'string' || !VALID_BINDING.test(binding)) return { ok: false, binding: null, sessionUrl: null };
	const sessionUrl = buildUrl(base, '/v1/me/likes/session', SESSION_PATHS);
	return sessionUrl ? { ok: true, binding, sessionUrl } : { ok: false, binding: null, sessionUrl: null };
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
		let switched = false;
		try {
			const locks = self.navigator?.locks;
			if (!locks) {
				armed.delete(id);
				return false;
			}
			const free = await locks.request(AUTH_LOCK, { mode: 'shared', ifAvailable: true }, (lock) => !!lock);
			if (!free) {
				if (!entry.binding) {
					armed.delete(id);
					return false;
				}
				entry.needsVerify = true;
			}
			if (cancelled.has(id) || !armed.has(id)) {
				armed.delete(id);
				return false;
			}
			const lockTimeout = timedSignal(entry.binding ? BOUND_LOCK_MS : LOCK_MS);
			try {
				ok = await locks.request(AUTH_LOCK, { signal: lockTimeout.signal }, async () => {
					if (cancelled.has(id) || !armed.has(id)) {
						armed.delete(id);
						return false;
					}
					armed.delete(id);
					if ((await cachePending()) || cancelled.has(id)) return false;
					if (entry.needsVerify) {
						if (!entry.binding || !entry.sessionUrl) return false;
						const verifyTimeout = timedSignal(VERIFY_MS);
						try {
							const probe = await fetch(entry.sessionUrl, {
								method: 'GET',
								credentials: 'include',
								cache: 'no-store',
								redirect: 'error',
								headers: {
									'x-nntune-page': '1',
									accept: 'application/json'
								},
								signal: verifyTimeout.signal
							});
							if (probe.status === 401 || probe.status === 403) return true;
							if (!probe.ok) return false;
							const body = await probe.json().catch(() => null);
							const currentBinding = body && typeof body === 'object' ? body.session_binding : null;
							if (typeof currentBinding !== 'string' || !VALID_BINDING.test(currentBinding)) return false;
							if (currentBinding !== entry.binding) {
								switched = true;
								return false;
							}
						} finally {
							verifyTimeout.clear();
						}
						if (cancelled.has(id)) return false;
					}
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
			results.set(id, { ok: Boolean(ok), switched, expires: Date.now() + RESULT_MS });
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
		const { id, lock, base, path, fromGen, nextGen, binding } = data;
		const url = buildUrl(base, path);
		const parsed = parseBinding(base, binding);
		if (
			!self.navigator?.locks ||
			typeof id !== 'string' ||
			!id ||
			typeof lock !== 'string' ||
			!lock.startsWith(WATCH_PREFIX) ||
			!url ||
			!parsed.ok ||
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
		const entry = { url, fromGen, nextGen, sourceId, binding: parsed.binding, sessionUrl: parsed.sessionUrl, needsVerify: false };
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

	if (data.type === 'bind') {
		const { id, base, binding } = data;
		if (typeof id === 'string' && typeof binding === 'string' && VALID_BINDING.test(binding)) {
			const entry = armed.get(id);
			if (entry && !entry.binding) {
				const sessionUrl = buildUrl(base, '/v1/me/likes/session', SESSION_PATHS);
				if (sessionUrl) {
					entry.binding = binding;
					entry.sessionUrl = sessionUrl;
				}
			}
		}
		reply?.postMessage({ ok: true });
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
		for (const [id, entry] of [...armed.entries()]) {
			if (entry.binding && !data.force) {
				entry.needsVerify = true;
			} else {
				cancelled.add(id);
				armed.delete(id);
			}
		}
		reply?.postMessage({ ok: true });
		return;
	}

	if (data.type === 'leave') {
		const { id, base, path, fromGen, nextGen, binding, verifyBinding } = data;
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
			const parsed = parseBinding(base, binding);
			if (!url || !parsed.ok || typeof fromGen !== 'string' || !fromGen || typeof nextGen !== 'string' || !nextGen) {
				reply?.postMessage({ ok: false });
				return;
			}
			const sourceId = event.source && typeof event.source === 'object' && 'id' in event.source
				? event.source.id
				: undefined;
			entry = { url, fromGen, nextGen, sourceId, binding: parsed.binding, sessionUrl: parsed.sessionUrl, needsVerify: Boolean(parsed.binding && verifyBinding) };
			armed.set(id, entry);
		} else {
			if (typeof nextGen === 'string' && nextGen) entry.nextGen = nextGen;
			if (!entry.binding && binding !== undefined) {
				const parsed = parseBinding(base, binding);
				if (parsed.ok && parsed.binding) {
					entry.binding = parsed.binding;
					entry.sessionUrl = parsed.sessionUrl;
				}
			}
			if (verifyBinding && entry.binding) entry.needsVerify = true;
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
		const replyStatus = (ok, switched = false) =>
			reply.postMessage(ok ? { ok: true } : { ok: false, handled: true, ...(switched ? { switched: true } : {}) });
		const pending = inflight.get(id);
		if (pending) {
			event.waitUntil(pending.then((ok) => replyStatus(ok, Boolean(results.get(id)?.switched)), () => replyStatus(false)));
			return;
		}
		const done = results.get(id);
		if (done) {
			replyStatus(done.ok, done.switched);
			return;
		}
		const entry = armed.get(id);
		if (entry && !cancelled.has(id)) {
			event.waitUntil(sendOnce(id, entry).then((ok) => replyStatus(ok, Boolean(results.get(id)?.switched)), () => replyStatus(false)));
			return;
		}
		reply.postMessage({ ok: false });
	}
});
