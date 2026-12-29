import { readFileSync } from 'node:fs';
import { afterEach, describe, expect, it, vi } from 'vitest';

const SW_SOURCE = readFileSync(new URL('../../../static/sign-out-sw.js', import.meta.url), 'utf8');
const AUTH_LOCK = 'nntune.auth.cookie-transition.v1';

interface MockClient {
	id: string;
	postMessage: ReturnType<typeof vi.fn>;
}

function createSwHarness(options: {
	fetch?: ReturnType<typeof vi.fn>;
	cacheKeys?: () => Promise<string[]>;
	clients?: MockClient[];
} = {}) {
	const listeners = new Map<string, Array<(event: unknown) => void>>();
	const heldExclusive = new Set<string>();
	const heldShared = new Map<string, number>();
	const waiters = new Map<string, Array<() => void>>();
	const pending = new Set<Promise<unknown>>();

	const wake = (name: string) => {
		const queue = waiters.get(name);
		if (!queue?.length) return;
		waiters.set(name, []);
		for (const fn of queue) fn();
	};

	const locks = {
		request: vi.fn(async (name: string, optsOrCb: unknown, maybeCb?: unknown) => {
			const opts = (typeof optsOrCb === 'function' ? {} : optsOrCb) as {
				mode?: 'exclusive' | 'shared';
				ifAvailable?: boolean;
				signal?: AbortSignal;
			};
			const cb = (typeof optsOrCb === 'function' ? optsOrCb : maybeCb) as (lock: object | null) => unknown;
			const mode = opts.mode ?? 'exclusive';
			const canAcquire = () =>
				mode === 'shared'
					? !heldExclusive.has(name)
					: !heldExclusive.has(name) && (heldShared.get(name) ?? 0) === 0;

			if (!canAcquire()) {
				if (opts.ifAvailable) return cb(null);
				await new Promise<void>((resolve, reject) => {
					const onAbort = () => reject(new DOMException('Aborted', 'AbortError'));
					if (opts.signal?.aborted) {
						onAbort();
						return;
					}
					opts.signal?.addEventListener('abort', onAbort, { once: true });
					const list = waiters.get(name) ?? [];
					const tryWake = () => {
						if (opts.signal?.aborted) return;
						if (canAcquire()) {
							opts.signal?.removeEventListener('abort', onAbort);
							resolve();
						} else {
							const retry = waiters.get(name) ?? [];
							retry.push(tryWake);
							waiters.set(name, retry);
						}
					};
					list.push(tryWake);
					waiters.set(name, list);
				});
			}

			if (mode === 'shared') heldShared.set(name, (heldShared.get(name) ?? 0) + 1);
			else heldExclusive.add(name);
			try {
				return await cb({ name, mode });
			} finally {
				if (mode === 'shared') {
					const left = (heldShared.get(name) ?? 1) - 1;
					if (left <= 0) heldShared.delete(name);
					else heldShared.set(name, left);
				} else {
					heldExclusive.delete(name);
				}
				wake(name);
			}
		})
	};

	const fetchMock = options.fetch ?? vi.fn(async () => new Response(null, { status: 204 }));
	const cacheKeys = options.cacheKeys ?? (async () => []);
	const clients = options.clients ?? [];

	const selfObj = {
		location: { origin: 'https://nntune.test' },
		navigator: { locks },
		caches: { keys: cacheKeys },
		clients: {
			claim: vi.fn(async () => {}),
			matchAll: vi.fn(async () => clients)
		},
		skipWaiting: vi.fn(() => {}),
		addEventListener: (type: string, handler: (event: unknown) => void) => {
			const list = listeners.get(type) ?? [];
			list.push(handler);
			listeners.set(type, list);
		}
	};

	new Function('self', 'fetch', SW_SOURCE)(selfObj, fetchMock);

	const dispatch = (type: string, event: Record<string, unknown>) => {
		const waits: Promise<unknown>[] = [];
		const full = {
			...event,
			waitUntil: (promise: Promise<unknown>) => {
				waits.push(promise);
				pending.add(promise);
				void promise.finally(() => pending.delete(promise));
			}
		};
		for (const handler of listeners.get(type) ?? []) handler(full);
		return waits;
	};

	const sendMessage = (data: unknown, sourceId?: string) => {
		let replied: unknown;
		const port = { postMessage: vi.fn((value: unknown) => { replied = value; }) };
		const waits = dispatch('message', {
			data,
			ports: [port],
			source: sourceId ? { id: sourceId } : null
		});
		return { port, waits, reply: () => replied };
	};

	const holdLock = (name: string, mode: 'exclusive' | 'shared' = 'exclusive') => {
		let release!: () => void;
		const done = locks.request(name, { mode }, () => new Promise<void>((resolve) => {
			release = resolve;
		}));
		return { release: () => release(), done };
	};

	const drain = async () => {
		while (pending.size > 0) {
			await Promise.allSettled([...pending]);
		}
	};

	return { listeners, locks, fetchMock, sendMessage, holdLock, drain };
}

afterEach(() => {
	vi.restoreAllMocks();
});

describe('sign-out-sw.js', () => {
	it('registers no fetch handler', () => {
		const { listeners } = createSwHarness();
		expect(listeners.has('fetch')).toBe(false);
	});

	it.each(['/v1/session/logout', '/v1/session/revoke-all'])('sends %s once on watch-lock release and notifies only other tabs', async (path) => {
		const source = { id: 'tab-1', postMessage: vi.fn() };
		const other = { id: 'tab-2', postMessage: vi.fn() };
		const sw = createSwHarness({ clients: [source, other] });
		const watch = sw.holdLock('nntune.signout.watch.1');

		const arm = sw.sendMessage({
			type: 'arm',
			id: '1',
			lock: 'nntune.signout.watch.1',
			base: 'https://api.nntune.test/',
			path,
			fromGen: 'gen-a',
			nextGen: 'gen-b'
		}, 'tab-1');
		await vi.waitFor(() => expect(arm.reply()).toEqual({ armed: true, hasOther: true }));
		expect(sw.fetchMock).not.toHaveBeenCalled();

		watch.release();
		await sw.drain();

		expect(sw.fetchMock).toHaveBeenCalledOnce();
		expect(sw.fetchMock).toHaveBeenCalledWith(`https://api.nntune.test${path}`, expect.objectContaining({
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
			}
		}));
		expect(source.postMessage).not.toHaveBeenCalled();
		expect(other.postMessage).toHaveBeenCalledExactlyOnceWith({
			type: 'signed-out',
			id: '1',
			fromGen: 'gen-a',
			nextGen: 'gen-b'
		});
	});

	it('reports hasOther false when only the arming window is open', async () => {
		const source = { id: 'tab-only', postMessage: vi.fn() };
		const sw = createSwHarness({ clients: [source] });
		const watch = sw.holdLock('nntune.signout.watch.only');
		const arm = sw.sendMessage({
			type: 'arm',
			id: 'only',
			lock: 'nntune.signout.watch.only',
			base: 'https://api.nntune.test',
			path: '/v1/session/logout',
			fromGen: 'gen-a',
			nextGen: 'gen-b'
		}, 'tab-only');
		await vi.waitFor(() => expect(arm.reply()).toEqual({ armed: true, hasOther: false }));
		sw.sendMessage({ type: 'cancel', id: 'only' });
		watch.release();
		await sw.drain();
	});

	it('skips sign-out after cancel', async () => {
		const sw = createSwHarness();
		const watch = sw.holdLock('nntune.signout.watch.cancel');
		sw.sendMessage({
			type: 'arm',
			id: 'cancel',
			lock: 'nntune.signout.watch.cancel',
			base: 'https://api.nntune.test',
			path: '/v1/session/logout',
			fromGen: 'gen-a',
			nextGen: 'gen-b'
		});
		expect(sw.sendMessage({ type: 'cancel', id: 'cancel' }).reply()).toEqual({ ok: true });
		watch.release();
		await sw.drain();
		expect(sw.fetchMock).not.toHaveBeenCalled();
	});

	it('acknowledges auth-mutation and cancels armed sign-out', async () => {
		const sw = createSwHarness();
		const watch = sw.holdLock('nntune.signout.watch.auth');
		sw.sendMessage({
			type: 'arm',
			id: 'auth',
			lock: 'nntune.signout.watch.auth',
			base: 'https://api.nntune.test',
			path: '/v1/session/revoke-all',
			fromGen: 'gen-a',
			nextGen: 'gen-b'
		});
		expect(sw.sendMessage({ type: 'auth-mutation' }).reply()).toEqual({ ok: true });
		watch.release();
		await sw.drain();
		expect(sw.fetchMock).not.toHaveBeenCalled();
	});

	it('aborts when AUTH_LOCK is held exclusively', async () => {
		const sw = createSwHarness();
		const watch = sw.holdLock('nntune.signout.watch.excl');
		const auth = sw.holdLock(AUTH_LOCK, 'exclusive');
		sw.sendMessage({
			type: 'arm',
			id: 'excl',
			lock: 'nntune.signout.watch.excl',
			base: 'https://api.nntune.test',
			path: '/v1/session/logout',
			fromGen: 'gen-a',
			nextGen: 'gen-b'
		});
		watch.release();
		await sw.drain();
		auth.release();
		expect(sw.fetchMock).not.toHaveBeenCalled();
	});

	it('aborts on the initial shared lock check even when exclusive AUTH_LOCK releases quickly', async () => {
		const sw = createSwHarness();
		const watch = sw.holdLock('nntune.signout.watch.excl-brief');
		const auth = sw.holdLock(AUTH_LOCK, 'exclusive');
		sw.sendMessage({
			type: 'arm',
			id: 'excl-brief',
			lock: 'nntune.signout.watch.excl-brief',
			base: 'https://api.nntune.test',
			path: '/v1/session/logout',
			fromGen: 'gen-a',
			nextGen: 'gen-b'
		});
		watch.release();
		setTimeout(() => auth.release(), 150);
		await sw.drain();
		expect(sw.fetchMock).not.toHaveBeenCalled();
	});

	it('waits for a benign shared AUTH_LOCK reader and still signs out once it releases', async () => {
		const sw = createSwHarness();
		const watch = sw.holdLock('nntune.signout.watch.shared');
		const reader = sw.holdLock(AUTH_LOCK, 'shared');
		sw.sendMessage({
			type: 'arm',
			id: 'shared',
			lock: 'nntune.signout.watch.shared',
			base: 'https://api.nntune.test',
			path: '/v1/session/logout',
			fromGen: 'gen-a',
			nextGen: 'gen-b'
		});
		watch.release();
		setTimeout(() => reader.release(), 60);
		await sw.drain();
		expect(sw.fetchMock).toHaveBeenCalledOnce();
	});

	it('aborts when caches contain a pending auth marker', async () => {
		const sw = createSwHarness({
			cacheKeys: async () => ['nntune.auth.pending.v1.other']
		});
		const watch = sw.holdLock('nntune.signout.watch.pending');
		sw.sendMessage({
			type: 'arm',
			id: 'pending',
			lock: 'nntune.signout.watch.pending',
			base: 'https://api.nntune.test',
			path: '/v1/session/logout',
			fromGen: 'gen-a',
			nextGen: 'gen-b'
		});
		watch.release();
		await sw.drain();
		expect(sw.fetchMock).not.toHaveBeenCalled();
	});

	it('status awaits an in-flight sign-out without sending twice and returns cached outcome afterwards', async () => {
		let finishFetch!: (response: Response) => void;
		const fetchMock = vi.fn(() => new Promise<Response>((resolve) => {
			finishFetch = resolve;
		}));
		const sw = createSwHarness({ fetch: fetchMock });
		const watch = sw.holdLock('nntune.signout.watch.status');
		sw.sendMessage({
			type: 'arm',
			id: 'status',
			lock: 'nntune.signout.watch.status',
			base: 'https://api.nntune.test',
			path: '/v1/session/logout',
			fromGen: 'gen-a',
			nextGen: 'gen-b'
		});
		watch.release();
		await vi.waitFor(() => expect(fetchMock).toHaveBeenCalledOnce());

		const check = sw.sendMessage({ type: 'status', id: 'status' });
		expect(check.reply()).toBeUndefined();
		finishFetch(new Response(null, { status: 200 }));
		await sw.drain();

		expect(fetchMock).toHaveBeenCalledOnce();
		expect(check.reply()).toEqual({ ok: true });
		expect(sw.sendMessage({ type: 'status', id: 'status' }).reply()).toEqual({ ok: true });
	});

	it('sends immediately on leave without waiting for watch lock release and works after idle restart without prior arm', async () => {
		const sw = createSwHarness();
		const res = sw.sendMessage({
			type: 'leave',
			id: 'cold-leave',
			base: 'https://api.nntune.test',
			path: '/v1/session/logout',
			fromGen: 'gen-a',
			nextGen: 'gen-b'
		}, 'tab-1');
		await sw.drain();
		expect(res.reply()).toEqual({ ok: true });
		expect(sw.fetchMock).toHaveBeenCalledOnce();
		expect(sw.fetchMock).toHaveBeenCalledWith('https://api.nntune.test/v1/session/logout', expect.objectContaining({ method: 'POST' }));

		// Repeating leave for the same id reuses the cached result and never sends a second POST.
		expect(sw.sendMessage({
			type: 'leave',
			id: 'cold-leave',
			base: 'https://api.nntune.test',
			path: '/v1/session/logout',
			fromGen: 'gen-a',
			nextGen: 'gen-b'
		}, 'tab-1').reply()).toEqual({ ok: true });
		expect(sw.fetchMock).toHaveBeenCalledOnce();
	});

	it('deduplicates leave with an armed watch and treats 401 as signed out', async () => {
		const other = { id: 'tab-2', postMessage: vi.fn() };
		const sw = createSwHarness({
			clients: [other],
			fetch: vi.fn(async () => new Response(null, { status: 401 }))
		});
		const watch = sw.holdLock('nntune.signout.watch.dup');
		sw.sendMessage({
			type: 'arm',
			id: 'dup',
			lock: 'nntune.signout.watch.dup',
			base: 'https://api.nntune.test',
			path: '/v1/session/revoke-all',
			fromGen: 'gen-a',
			nextGen: 'gen-b'
		}, 'tab-1');
		const leave = sw.sendMessage({
			type: 'leave',
			id: 'dup',
			base: 'https://api.nntune.test',
			path: '/v1/session/revoke-all',
			fromGen: 'gen-a',
			nextGen: 'gen-c'
		}, 'tab-1');
		watch.release();
		await sw.drain();
		expect(leave.reply()).toEqual({ ok: true });
		expect(sw.fetchMock).toHaveBeenCalledOnce();
		expect(other.postMessage).toHaveBeenCalledExactlyOnceWith({
			type: 'signed-out',
			id: 'dup',
			fromGen: 'gen-a',
			nextGen: 'gen-c'
		});
	});

	it('leave respects auth-mutation and exclusive AUTH_LOCK and status distinguishes handled vs unknown ids', async () => {
		const sw = createSwHarness();
		sw.sendMessage({
			type: 'arm',
			id: 'muted',
			lock: 'nntune.signout.watch.muted',
			base: 'https://api.nntune.test',
			path: '/v1/session/logout',
			fromGen: 'gen-a',
			nextGen: 'gen-b'
		});
		sw.sendMessage({ type: 'auth-mutation' });
		expect(sw.sendMessage({
			type: 'leave',
			id: 'muted',
			base: 'https://api.nntune.test',
			path: '/v1/session/logout',
			fromGen: 'gen-a',
			nextGen: 'gen-b'
		}).reply()).toEqual({ ok: false });
		expect(sw.sendMessage({ type: 'status', id: 'muted' }).reply()).toEqual({ ok: false });
		expect(sw.sendMessage({ type: 'status', id: 'never-seen' }).reply()).toEqual({ ok: false });
		expect(sw.fetchMock).not.toHaveBeenCalled();

		const auth = sw.holdLock(AUTH_LOCK, 'exclusive');
		const blocked = sw.sendMessage({
			type: 'leave',
			id: 'blocked',
			base: 'https://api.nntune.test',
			path: '/v1/session/logout',
			fromGen: 'gen-a',
			nextGen: 'gen-b'
		});
		await sw.drain();
		auth.release();
		expect(blocked.reply()).toEqual({ ok: false });
		expect(sw.sendMessage({ type: 'status', id: 'blocked' }).reply()).toEqual({ ok: false, handled: true });
		expect(sw.fetchMock).not.toHaveBeenCalled();
	});

	it.each([
		['disallowed path', { path: '/v1/other', base: 'https://api.nntune.test', lock: 'nntune.signout.watch.bad' }],
		['bad protocol', { path: '/v1/session/logout', base: 'javascript:alert(1)', lock: 'nntune.signout.watch.bad' }],
		['query in base', { path: '/v1/session/logout', base: 'https://api.nntune.test?x=1', lock: 'nntune.signout.watch.bad' }],
		['bad lock prefix', { path: '/v1/session/logout', base: 'https://api.nntune.test', lock: 'other.lock' }]
	])('rejects %s and never fetches', async (_, fields) => {
		const sw = createSwHarness();
		const res = sw.sendMessage({
			type: 'arm',
			id: 'bad',
			fromGen: 'gen-a',
			nextGen: 'gen-b',
			...fields
		});
		expect(res.reply()).toEqual({ armed: false });
		await sw.drain();
		expect(sw.fetchMock).not.toHaveBeenCalled();
	});

	const BINDING_A = `${'A'.repeat(42)}A`;
	const BINDING_B = `${'B'.repeat(42)}A`;

	it('keeps a binding-tagged armed watch across auth-mutation, verifies under exclusive AUTH_LOCK, and acts on match/401/403/switch/500', async () => {
		for (const scenario of ['match', '401', '403', 'switch', '500', 'invalid'] as const) {
			const calls: string[] = [];
			const fetchMock = vi.fn(async (url: string, init?: RequestInit) => {
				calls.push(`${init?.method ?? 'GET'} ${url}`);
				if (url.endsWith('/v1/me/likes/session')) {
					if (scenario === '401') return new Response(null, { status: 401 });
					if (scenario === '403') return new Response(null, { status: 403 });
					if (scenario === '500') return new Response(null, { status: 500 });
					if (scenario === 'invalid') return Response.json({ session_binding: 'bad' });
					return Response.json({ session_binding: scenario === 'switch' ? BINDING_B : BINDING_A });
				}
				return new Response(null, { status: 204 });
			});
			const sw = createSwHarness({ fetch: fetchMock });
			const watch = sw.holdLock(`nntune.signout.watch.${scenario}`);
			const arm = sw.sendMessage({
				type: 'arm',
				id: scenario,
				lock: `nntune.signout.watch.${scenario}`,
				base: 'https://api.nntune.test',
				path: '/v1/session/logout',
				fromGen: 'gen-a',
				nextGen: 'gen-b',
				binding: BINDING_A
			});
			await vi.waitFor(() => expect(arm.reply()).toEqual({ armed: true, hasOther: false }));
			sw.sendMessage({ type: 'auth-mutation' });
			watch.release();
			await sw.drain();
			const status = sw.sendMessage({ type: 'status', id: scenario }).reply();
			if (scenario === 'match') {
				expect(calls).toEqual([
					'GET https://api.nntune.test/v1/me/likes/session',
					'POST https://api.nntune.test/v1/session/logout'
				]);
				expect(status).toEqual({ ok: true });
			} else if (scenario === '401' || scenario === '403') {
				expect(calls).toEqual(['GET https://api.nntune.test/v1/me/likes/session']);
				expect(status).toEqual({ ok: true });
			} else if (scenario === 'switch') {
				expect(calls).toEqual(['GET https://api.nntune.test/v1/me/likes/session']);
				expect(status).toEqual({ ok: false, handled: true, switched: true });
			} else {
				expect(calls).toEqual(['GET https://api.nntune.test/v1/me/likes/session']);
				expect(status).toEqual({ ok: false, handled: true });
			}
		}
	});

	it('waits for exclusive AUTH_LOCK and verifies binding on leave (armed, cold, and upgraded via bind)', async () => {
		let currentBinding = BINDING_A;
		const calls: string[] = [];
		const fetchMock = vi.fn(async (url: string, init?: RequestInit) => {
			calls.push(`${init?.method ?? 'GET'} ${url}`);
			if (url.endsWith('/v1/me/likes/session')) return Response.json({ session_binding: currentBinding });
			return new Response(null, { status: 204 });
		});
		const sw = createSwHarness({ fetch: fetchMock });

		// Upgrade an already-armed entry via bind, hold AUTH_LOCK exclusively, then leave with verifyBinding.
		const watch = sw.holdLock('nntune.signout.watch.bind-test');
		const arm = sw.sendMessage({
			type: 'arm',
			id: 'bind-test',
			lock: 'nntune.signout.watch.bind-test',
			base: 'https://api.nntune.test',
			path: '/v1/session/logout',
			fromGen: 'gen-a',
			nextGen: 'gen-b'
		});
		await vi.waitFor(() => expect(arm.reply()).toEqual({ armed: true, hasOther: false }));
		expect(sw.sendMessage({ type: 'bind', id: 'bind-test', base: 'https://api.nntune.test', binding: BINDING_A }).reply()).toEqual({ ok: true });
		sw.sendMessage({ type: 'auth-mutation' });
		const auth = sw.holdLock(AUTH_LOCK, 'exclusive');
		const leave = sw.sendMessage({
			type: 'leave',
			id: 'bind-test',
			base: 'https://api.nntune.test',
			path: '/v1/session/logout',
			fromGen: 'gen-a',
			nextGen: 'gen-c',
			binding: BINDING_A,
			verifyBinding: true
		});
		setTimeout(() => auth.release(), 80);
		await Promise.all(leave.waits);
		watch.release();
		await sw.drain();
		expect(leave.reply()).toEqual({ ok: true });
		expect(calls).toEqual([
			'GET https://api.nntune.test/v1/me/likes/session',
			'POST https://api.nntune.test/v1/session/logout'
		]);

		// Cold restart leave with verifyBinding and switched session refuses logout.
		calls.length = 0;
		currentBinding = BINDING_B;
		const coldLeave = sw.sendMessage({
			type: 'leave',
			id: 'cold-bound',
			base: 'https://api.nntune.test',
			path: '/v1/session/revoke-all',
			fromGen: 'gen-a',
			nextGen: 'gen-c',
			binding: BINDING_A,
			verifyBinding: true
		});
		await sw.drain();
		expect(coldLeave.reply()).toEqual({ ok: false });
		expect(sw.sendMessage({ type: 'status', id: 'cold-bound' }).reply()).toEqual({ ok: false, handled: true, switched: true });
		expect(calls).toEqual(['GET https://api.nntune.test/v1/me/likes/session']);
	});
});
