import { describe, expect, it } from 'vitest';

import {
	LIBRARY_AUTH_TRANSITION_KEY,
	loadSnapshot,
	type SnapshotStorage
} from '#lib/library/cache.js';
import {
	createLibraryRefresher,
	type LibraryRefreshState,
	type LibraryRefresher
} from '#lib/library/refresh.js';

const FAST_TIMEOUT_MS = 25;
const SLOW_TIMEOUT_MS = 5_000;

function requiresSignIn(state: LibraryRefreshState): boolean | undefined {
	return (state as Partial<{ requiresSignIn: boolean }>).requiresSignIn;
}

function memoryStorage(): SnapshotStorage {
	const map = new Map<string, string>();
	return {
		getItem: (key) => map.get(key) ?? null,
		setItem: (key, value) => {
			map.set(key, value);
		},
		removeItem: (key) => {
			map.delete(key);
		}
	};
}

function makeRefresher(
	timeoutMs: number = FAST_TIMEOUT_MS,
	onStateChange?: (state: LibraryRefreshState) => void
): { refresher: LibraryRefresher; storage: SnapshotStorage; invalidations: () => number } {
	const storage = memoryStorage();
	let invalidateCount = 0;
	const refresher = createLibraryRefresher({
		sessionStorage: () => storage,
		invalidateLibraryCache: () => {
			invalidateCount += 1;
		},
		onStateChange,
		timeoutMs
	});
	return { refresher, storage, invalidations: () => invalidateCount };
}

interface Deferred<T> {
	promise: Promise<T>;
	resolve: (value: T) => void;
}

function deferred<T>(): Deferred<T> {
	let resolve!: (value: T) => void;
	const promise = new Promise<T>((res) => {
		resolve = res;
	});
	return { promise, resolve };
}

function jsonResponse(body: string, status = 200): Response {
	return new Response(body, { status, headers: { 'content-type': 'application/json' } });
}

function okFetch(payload: unknown = [{ id: 'mine', title: 'My track' }]): typeof fetch {
	return (async () => jsonResponse(JSON.stringify(payload))) as typeof fetch;
}

function statusFetch(status: number): typeof fetch {
	return (async () => jsonResponse('{"error":"denied"}', status)) as typeof fetch;
}

describe('typed sign-in recovery state', () => {

	it('a 401 after a successful load requires sign-in and drops the prior tracks', async () => {
		const { refresher, invalidations } = makeRefresher();
		await refresher.refresh(okFetch());
		expect(refresher.state.items.map((i) => i.id)).toEqual(['mine']);
		expect(requiresSignIn(refresher.state)).toBe(false);

		await refresher.refresh(statusFetch(401));

		expect(requiresSignIn(refresher.state)).toBe(true);
		expect(refresher.state.items).toEqual([]);
		expect(refresher.state.staleAt).toBeNull();
		expect(invalidations()).toBe(1);
	});

	it('prior tracks never reappear when a refresh after a 401 fails on the network', async () => {
		const { refresher } = makeRefresher();
		await refresher.refresh(okFetch());
		await refresher.refresh(statusFetch(401));
		expect(refresher.state.items).toEqual([]);

		await refresher.refresh((async () => {
			throw new Error('network down');
		}) as typeof fetch);

		expect(refresher.state.items).toEqual([]);
		expect(refresher.state.staleAt).toBeNull();
	});

	it('a cross-tab auth transition requires sign-in and clears items and snapshot', async () => {
		const { refresher, storage } = makeRefresher();
		await refresher.refresh(okFetch());
		expect(loadSnapshot(storage)?.items.map((i) => i.id)).toEqual(['mine']);

		refresher.handleAuthTransition({ key: LIBRARY_AUTH_TRANSITION_KEY });

		expect(requiresSignIn(refresher.state)).toBe(true);
		expect(refresher.state.loadError).toBe(
			'Your session changed. Sign in again to see this library.'
		);
		expect(refresher.state.items).toEqual([]);
		expect(refresher.state.staleAt).toBeNull();
		expect(refresher.state.loading).toBe(false);
		expect(loadSnapshot(storage)).toBeNull();
	});

	it('a late success superseded by an auth transition cannot resurrect prior tracks', async () => {
		const { refresher } = makeRefresher(SLOW_TIMEOUT_MS);
		await refresher.refresh(okFetch());

		const late = deferred<Response>();
		const refreshPromise = refresher.refresh((() => late.promise) as unknown as typeof fetch);
		refresher.handleAuthTransition({ key: LIBRARY_AUTH_TRANSITION_KEY });
		late.resolve(jsonResponse('[{"id":"mine","title":"My track"}]'));
		await refreshPromise;

		expect(refresher.state.items).toEqual([]);
		expect(requiresSignIn(refresher.state)).toBe(true);
		expect(refresher.state.loadError).toBe(
			'Your session changed. Sign in again to see this library.'
		);
	});

	it('resets to false when a new refresh starts and stays false after it succeeds', async () => {
		const { refresher } = makeRefresher(SLOW_TIMEOUT_MS);
		await refresher.refresh(statusFetch(401));
		expect(requiresSignIn(refresher.state)).toBe(true);

		const late = deferred<Response>();
		const refreshPromise = refresher.refresh((() => late.promise) as unknown as typeof fetch);
		expect(requiresSignIn(refresher.state)).toBe(false);
		expect(refresher.state.loading).toBe(true);

		late.resolve(jsonResponse('[{"id":"fresh","title":"Fresh track"}]'));
		await refreshPromise;
		expect(requiresSignIn(refresher.state)).toBe(false);
		expect(refresher.state.loadError).toBeNull();
		expect(refresher.state.items.map((i) => i.id)).toEqual(['fresh']);
	});
});

describe('failures that must not offer sign-in recovery', () => {
	it('403 clears private state with session-neutral wording and no sign-in flag', async () => {
		const { refresher, invalidations } = makeRefresher();
		await refresher.refresh(okFetch());

		await refresher.refresh(statusFetch(403));

		expect(requiresSignIn(refresher.state)).toBe(false);
		expect(refresher.state.items).toEqual([]);
		expect(refresher.state.staleAt).toBeNull();
		expect(refresher.state.loading).toBe(false);
		expect(invalidations()).toBe(1);
		const message = refresher.state.loadError;
		expect(message).not.toBeNull();
		expect(message!).not.toMatch(/signed out|sign in|expired/i);
	});

	it('the snapshot fallback after an authenticated success carries no sign-in flag', async () => {
		const { refresher } = makeRefresher();
		await refresher.refresh(okFetch());

		await refresher.refresh((async () => {
			throw new Error('network down');
		}) as typeof fetch);

		expect(requiresSignIn(refresher.state)).toBe(false);
		expect(refresher.state.items.map((i) => i.id)).toEqual(['mine']);
		expect(refresher.state.staleAt).not.toBeNull();
		expect(refresher.state.loadError).toBeNull();
	});
});
