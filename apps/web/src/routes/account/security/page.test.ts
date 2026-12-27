import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import * as authFence from '#lib/auth-fence.js';
import { readSignedInEmail } from '#lib/signed-in-email.js';
import SecurityPage from './+page.svelte';
import { load } from './+page';
import {
	LIBRARY_AUTH_CONTEXT_KEY,
	LIBRARY_AUTH_TRANSITION_KEY,
	LIBRARY_SNAPSHOT_KEY,
	type SnapshotStorage
} from '#lib/library/cache.js';

function memoryStorage(seed: Record<string, string> = {}): SnapshotStorage & {
	map: Map<string, string>;
} {
	const map = new Map(Object.entries(seed));
	return {
		map,
		getItem: (key) => map.get(key) ?? null,
		setItem: (key, value) => {
			map.set(key, value);
		},
		removeItem: (key) => {
			map.delete(key);
		}
	};
}

function sessionFetch(status: number): typeof fetch {
	return (async () => new Response(status === 200 ? '{}' : '{"error":"request failed"}', { status })) as typeof fetch;
}

describe('account security page', () => {
	it('renders separate controls for signing out locally and everywhere', () => {
		const { body } = render(SecurityPage);

		expect(body).toMatch(/<h1[^>]*>Account security<\/h1>/i);
		expect(body).toMatch(/<button[^>]*>[\s\S]*?Sign out everywhere[\s\S]*?<\/button>/i);
		expect(body).toMatch(/<button[^>]*>[\s\S]*?Sign out[\s\S]*?<\/button>/i);
	});

	it.each(['active', 'no_subscription', 'lapsed'] as const)(
		'verifies a %s session without reading an oversized credential history',
		async (state) => {
			const credentialHistory = JSON.stringify({
				credentials: Array.from({ length: 5_000 }, (_, id) => ({
					id: String(id),
					label: 'Historical credential',
					scopes: ['catalogue:read'],
					created_at: '2025-01-01T00:00:00Z',
					expires_at: '2025-02-01T00:00:00Z',
					revoked_at: '2025-01-02T00:00:00Z',
					last_used_at: '2025-01-01T00:00:00Z'
				}))
			});
			expect(new TextEncoder().encode(credentialHistory).byteLength).toBeGreaterThan(1_048_576);
			const requests: Array<{ url: string; method: string; credentials?: RequestCredentials }> = [];
			const fetchFn = (async (input: RequestInfo | URL, init?: RequestInit) => {
				const url = String(input);
				requests.push({ url, method: init?.method ?? 'GET', credentials: init?.credentials });
				if (url.endsWith('/v1/credentials')) return new Response(credentialHistory);
				expect(url).toMatch(/\/v1\/me\/subscription$/);
				return Response.json({
					state,
					planId: state === 'no_subscription' ? null : 'solo',
					status: state === 'no_subscription' ? null : state === 'active' ? 'active' : 'canceled',
					currentPeriodEnd: null,
					graceUntil: null,
					cancelAtPeriodEnd: false
				});
			}) as typeof fetch;

			const data = await load({ fetch: fetchFn } as never);

			expect(data?.sessionCheckFailed).toBe(false);
			expect(requests).toEqual([
				{ url: expect.stringMatching(/\/v1\/me\/subscription$/), method: 'GET', credentials: 'include' }
			]);
		}
	);

	it('redirects a 401 to login, clears the stale label and library snapshots, and does not rotate the session', async () => {
		const snapshot = JSON.stringify({
			savedAt: new Date(1_000).toISOString(),
			items: [{ id: 'track-1', title: 'Track 1' }]
		});
		const session = memoryStorage({
			'nntune:signed-in-email': 'stale@example.com',
			[LIBRARY_AUTH_CONTEXT_KEY]: 'ctx-1',
			[`${LIBRARY_SNAPSHOT_KEY}.ctx-1`]: snapshot,
			[LIBRARY_SNAPSHOT_KEY]: snapshot
		});
		const local = memoryStorage({
			[LIBRARY_AUTH_CONTEXT_KEY]: 'ctx-1',
			[`${LIBRARY_SNAPSHOT_KEY}.ctx-1`]: snapshot,
			[LIBRARY_SNAPSHOT_KEY]: snapshot
		});
		const broadcasts: string[] = [];
		const watchedLocal: SnapshotStorage = {
			getItem: (key) => local.getItem(key),
			setItem: (key, value) => {
				if (key === LIBRARY_AUTH_TRANSITION_KEY) broadcasts.push(value);
				local.setItem(key, value);
			},
			removeItem: (key) => local.removeItem(key)
		};
		vi.stubGlobal('sessionStorage', session);
		vi.stubGlobal('window', { sessionStorage: session, localStorage: watchedLocal });
		vi.stubGlobal('navigator', {});
		const requests: string[] = [];
		const fetchFn = (async (input: RequestInfo | URL) => {
			requests.push(String(input));
			return new Response('{"error":"unauthorized"}', { status: 401 });
		}) as typeof fetch;

		try {
			await expect(load({ fetch: fetchFn } as never)).rejects.toMatchObject({
				status: 307,
				location: '/login'
			});

			expect(session.map.has('nntune:signed-in-email')).toBe(false);
			expect(session.getItem(LIBRARY_AUTH_CONTEXT_KEY)).toBeNull();
			expect(session.getItem(`${LIBRARY_SNAPSHOT_KEY}.ctx-1`)).toBeNull();
			expect(session.getItem(LIBRARY_SNAPSHOT_KEY)).toBeNull();
			expect(local.getItem(LIBRARY_AUTH_CONTEXT_KEY)).toBeNull();
			expect(local.getItem(`${LIBRARY_SNAPSHOT_KEY}.ctx-1`)).toBeNull();
			expect(local.getItem(LIBRARY_SNAPSHOT_KEY)).toBeNull();
			expect(broadcasts).toHaveLength(1);
			expect(requests).toHaveLength(1);
			expect(requests[0]).toMatch(/\/v1\/me\/subscription$/);
			expect(requests.some((url) => /refresh|rotate/i.test(url))).toBe(false);
		} finally {
			vi.unstubAllGlobals();
		}
	});

	it('keeps the page available and announces a non-401 verification failure', async () => {
		const data = await load({ fetch: sessionFetch(503) } as never);
		expect(data).toEqual({ sessionCheckFailed: true });
		const { body } = render(SecurityPage, { props: { data } });

		expect(body).toContain('role="status"');
		expect(body).toContain('Could not verify your sign-in status.');
		expect(body).toContain('Sign out everywhere');
		expect(body).toContain('Sign out');
	});

	it('keeps sign-out controls available when the shared auth lock is busy', async () => {
		vi.stubGlobal('window', {});
		vi.stubGlobal('navigator', { locks: { request: async (_name: string, _options: LockOptions, run: LockGrantedCallback<unknown>) => run(null) } });
		const fetch = vi.fn<typeof globalThis.fetch>();
		try {
			await expect(load({ fetch } as never)).resolves.toEqual({ sessionCheckFailed: true });
			expect(fetch).not.toHaveBeenCalled();
		} finally {
			vi.unstubAllGlobals();
		}
	});

	it.each(['lock release', 'timeout'])('clears the email on 401 but waits for favorites before redirecting (%s)', async (until) => {
		const favoritesKey = 'nntune.library.favorites.v1.ctx-1';
		const session = memoryStorage({
			'nntune:signed-in-email': 'stale@example.com',
			[LIBRARY_AUTH_CONTEXT_KEY]: 'ctx-1'
		});
		const local = memoryStorage({
			[LIBRARY_AUTH_CONTEXT_KEY]: 'ctx-1',
			[favoritesKey]: JSON.stringify(['track-1'])
		});
		const lockRequested = Promise.withResolvers<void>();
		const lockHeld = Promise.withResolvers<void>();
		const locks = {
			request: async (name: string, _options: LockOptions, run: LockGrantedCallback<unknown>) => {
				if (name === favoritesKey) {
					lockRequested.resolve();
					await lockHeld.promise;
				}
				return run({ name, mode: 'exclusive' } as Lock);
			}
		};
		const controller = new AbortController();
		let ownerRunInFlight = 0;
		const capture = vi.spyOn(authFence, 'captureAuthFence').mockResolvedValue({
			generation: 'test-session',
			signal: controller.signal,
			isCurrent: () => !controller.signal.aborted,
			run: async (work) => {
				ownerRunInFlight += 1;
				try {
					return await work();
				} finally {
					ownerRunInFlight -= 1;
				}
			}
		});
		vi.stubGlobal('sessionStorage', session);
		vi.stubGlobal('window', { sessionStorage: session, localStorage: local });
		vi.stubGlobal('navigator', { locks });
		vi.useFakeTimers();
		try {
			let settled = false;
			const pending = load({ fetch: sessionFetch(401) } as never).finally(() => {
				settled = true;
			});
			const redirect = expect(pending).rejects.toMatchObject({ status: 307, location: '/login' });
			await lockRequested.promise;
			expect.soft(readSignedInEmail()).toBeNull();
			await vi.advanceTimersByTimeAsync(499);
			expect(settled).toBe(false);
			expect(ownerRunInFlight).toBe(1);
			expect(local.getItem(favoritesKey)).not.toBeNull();
			if (until === 'timeout') {
				await vi.advanceTimersByTimeAsync(1);
				expect(settled).toBe(true);
				expect(local.getItem(favoritesKey)).not.toBeNull();
			}
			lockHeld.resolve();
			await redirect;
			expect(ownerRunInFlight).toBe(0);
			expect(local.getItem(favoritesKey)).toBeNull();
			expect(session.map.has('nntune:signed-in-email')).toBe(false);
		} finally {
			lockHeld.resolve();
			vi.useRealTimers();
			capture.mockRestore();
			vi.unstubAllGlobals();
		}
	});

	it('never redirects on a 401 from a retired scoped probe', async () => {
		const controller = new AbortController();
		const { signal } = controller;
		const capture = vi.spyOn(authFence, 'captureAuthFence').mockResolvedValue({
			generation: 'test-session', signal, isCurrent: () => !signal.aborted,
			run: async (work) => signal.aborted ? undefined : work()
		});
		const fetch = vi.fn(async () => { controller.abort(); return new Response(null, { status: 401 }); });
		try {
			await expect(load({ fetch } as never)).resolves.toEqual({ sessionCheckFailed: true });
			expect(fetch).toHaveBeenCalledOnce();
		} finally { capture.mockRestore(); }
	});
});
