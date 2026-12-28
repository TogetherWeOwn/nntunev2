import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import {
	clearSnapshot,
	invalidateLibraryCache,
	LIBRARY_AUTH_TRANSITION_KEY,
	loadSnapshot,
	saveSnapshot,
	type SnapshotStorage
} from './cache.js';
import { createLibraryRefresher, type LibraryRefresher, type LibraryRefreshUpdate } from './refresh.js';

const STATUSES = [404, 401, 403, 503] as const;
const CANCEL_MODES = ['resolve', 'reject', 'throw', 'pending'] as const;
type CancelMode = (typeof CANCEL_MODES)[number];

const refreshers: LibraryRefresher[] = [];
const bodies: ReadableStream<Uint8Array>[] = [];

beforeEach(() => vi.useFakeTimers());
afterEach(async () => {
	for (const refresher of refreshers.splice(0)) refresher.dispose();
	for (const body of bodies.splice(0)) {
		if (!body.locked) void body.cancel().catch(() => {});
	}
	vi.restoreAllMocks();
	vi.useRealTimers();
	// Let Vitest observe any unhandled cleanup rejection, without installing
	// a listener that could accidentally hide one from the runner.
	await new Promise((resolve) => setTimeout(resolve, 0));
});

function memoryStorage(): SnapshotStorage {
	const values = new Map<string, string>();
	return {
		getItem: (key) => values.get(key) ?? null,
		setItem: (key, value) => {
			values.set(key, value);
		},
		removeItem: (key) => {
			values.delete(key);
		}
	};
}

function fixture() {
	const storage = memoryStorage();
	let invalidations = 0;
	let update: LibraryRefreshUpdate | undefined;
	const refresher = createLibraryRefresher({
		onStateChange: (_state, next) => { update = next; },
		sessionStorage: () => storage,
		invalidateLibraryCache: () => {
			invalidations += 1;
			clearSnapshot(storage);
		},
		timeoutMs: 60_000
	});
	refreshers.push(refresher);
	return { refresher, storage, invalidations: () => invalidations, receipt: () => update?.runIfCurrent };
}

function refusal(status: number, mode: CancelMode = 'resolve') {
	let pulls = 0;
	const cancelSource = vi.fn(() => {
		if (mode === 'throw') throw new Error('synthetic cancel throw');
		if (mode === 'reject') return Promise.reject(new Error('synthetic cancel rejection'));
		if (mode === 'pending') return new Promise<void>(() => {});
	});
	const stream = new ReadableStream<Uint8Array>({
		pull(controller) {
			pulls += 1;
			controller.enqueue(new TextEncoder().encode('[{"id":"forbidden","title":"Private"}]'));
		},
		cancel: cancelSource
	}, { highWaterMark: 0 });
	bodies.push(stream);
	const response = new Response(stream, {
		status,
		headers: { 'content-type': 'application/json' }
	});
	const cancelBody = vi.spyOn(stream, 'cancel');
	const observed: { signal: AbortSignal | null } = { signal: null };
	const fetchFn = (async (_input: RequestInfo | URL, init?: RequestInit) => {
		observed.signal = init?.signal ?? null;
		return response;
	}) as typeof fetch;
	return { fetchFn, response, cancelSource, cancelBody, observed, pulls: () => pulls };
}

function okFetch(id = 'fresh'): typeof fetch {
	return (async () => new Response(JSON.stringify([{ id, title: `Track ${id}` }]), {
		headers: { 'content-type': 'application/json' }
	})) as typeof fetch;
}

async function flushMicrotasks(): Promise<void> {
	for (let i = 0; i < 40; i++) await Promise.resolve();
}

async function expectSettled(refresh: Promise<void>): Promise<void> {
	let outcome = 'pending';
	void refresh.then(() => { outcome = 'resolved'; }, () => { outcome = 'rejected'; });
	await flushMicrotasks();
	expect(outcome, 'refresh must settle without body EOF, cleanup completion, or a timeout').toBe(
		'resolved'
	);
}

function expectRefusalState(refresher: LibraryRefresher, status: number): void {
	expect(refresher.state.loading).toBe(false);
	expect(refresher.state.items).toEqual([]);
	expect(refresher.state.staleAt).toBeNull();
	expect(refresher.state.libraryUnavailable).toBe(status === 404);
	expect(refresher.state.loadError).toBe(status === 404 ? null : status === 503
		? 'Library is not reachable right now.'
		: status === 403
			? 'You do not have access to this library.'
			: 'You are signed out or do not have access to this library.');
}

async function expectRecovery(refresher: LibraryRefresher, storage: SnapshotStorage): Promise<void> {
	await expectSettled(refresher.refresh(okFetch()));
	expect(refresher.state.items).toEqual([{ id: 'fresh', title: 'Track fresh' }]);
	expect(refresher.state.loading).toBe(false);
	expect(refresher.state.loadError).toBeNull();
	expect(refresher.state.libraryUnavailable).toBe(false);
	expect(refresher.state.staleAt).toBeNull();
	expect(loadSnapshot(storage)?.items).toEqual([{ id: 'fresh', title: 'Track fresh' }]);
}

describe.each(CANCEL_MODES)('ordinary HTTP refusal with %s cancellation', (mode) => {
	it.each(STATUSES)('releases an unread %s body exactly once and permits another refresh', async (status) => {
		const { refresher, storage, invalidations } = fixture();
		const body = refusal(status, mode);

		await expectSettled(refresher.refresh(body.fetchFn));

		expectRefusalState(refresher, status);
		expect(invalidations()).toBe(status === 401 || status === 403 ? 1 : 0);
		expect(body.observed.signal).not.toBeNull();
		expect(body.observed.signal?.aborted).toBe(false);
		expect(body.pulls(), 'refusal content must not be read').toBe(0);
		expect(vi.getTimerCount(), 'the request deadline must be cleared').toBe(0);
		expect.soft(body.cancelSource, 'cancel before recovery or disposal').toHaveBeenCalledTimes(1);
		await expectRecovery(refresher, storage);
		refresher.dispose();
		await flushMicrotasks();
		expect(refresher.state.items.map((item) => item.id)).toEqual(['fresh']);
		expect(body.cancelSource, 'the refusal producer must be cancelled').toHaveBeenCalledTimes(1);
		expect(body.cancelBody.mock.calls.length).toBeLessThanOrEqual(1);
	});
});

it.each(STATUSES)('withholds listing receipts during refresh and after %s', async (status) => {
	const { refresher, receipt } = fixture();
	const work = vi.fn(() => 'ran');
	await expectSettled(refresher.refresh(okFetch('prior')));
	const original = receipt();
	await expect(original?.(work)).resolves.toBe('ran');

	const refresh = refresher.refresh(refusal(status).fetchFn);
	expect(receipt()).toBeUndefined();
	await expect(original?.(work)).resolves.toBeUndefined();
	await expectSettled(refresh);
	expect(receipt()).toBeUndefined();
	expect(refresher.state.staleAt !== null).toBe(status === 503);

	await expectSettled(refresher.refresh(okFetch()));
	const replacement = receipt();
	await expect(replacement?.(work)).resolves.toBe('ran');
	refresher.dispose();
	await expect(replacement?.(work)).resolves.toBeUndefined();
	expect(work).toHaveBeenCalledTimes(2);
});

describe('HTTP refusal preserves cache and state semantics', () => {

	it('503 keeps an authenticated stale snapshot even when cancellation never settles', async () => {
		const { refresher, storage, invalidations } = fixture();
		await expectSettled(refresher.refresh(okFetch('prior')));
		const snapshot = loadSnapshot(storage);
		expect(snapshot).not.toBeNull();
		const body = refusal(503, 'pending');

		await expectSettled(refresher.refresh(body.fetchFn));

		expect(refresher.state.items).toEqual([{ id: 'prior', title: 'Track prior' }]);
		expect(refresher.state.staleAt).toBe(snapshot?.savedAt);
		expect(refresher.state.loadError).toBeNull();
		expect(refresher.state.loading).toBe(false);
		expect(refresher.state.libraryUnavailable).toBe(false);
		expect(invalidations()).toBe(0);
		await expectRecovery(refresher, storage);
		expect(body.observed.signal?.aborted).toBe(false);
		expect(body.pulls()).toBe(0);
		expect(body.cancelSource).toHaveBeenCalledTimes(1);
	});

	it.each([[401, 'forgets'], [403, 'keeps']])('%i %s which playlists were opened, because only a 401 ends the sign-in, and keeps which changes have no answer', async (status, how) => {
		const kept = { 'nntune.playlist.access.v1.change': '["hash",0,1,"mark"]', 'nntune.library.opened.v1.tab': '{"playlist:mine":1}' };
		const local = Object.assign(memoryStorage(), kept);
		for (const [key, value] of Object.entries(kept)) local.setItem(key, value);
		const tab = memoryStorage();
		tab.setItem('nntune.library.auth-context.v1', 'tab');
		tab.setItem('nntune.library.session-binding.v1', '["tab","login"]');
		vi.stubGlobal('window', { localStorage: local, sessionStorage: tab });
		vi.stubGlobal('navigator', {});
		const refresher = createLibraryRefresher({ sessionStorage: () => null, invalidateLibraryCache: (status) => void invalidateLibraryCache(status), timeoutMs: 60_000 });
		refreshers.push(refresher);
		await expectSettled(refresher.refresh(refusal(status).fetchFn));
		expect(Object.keys(kept).map((key) => local.getItem(key))).toEqual(how === 'keeps' ? Object.values(kept) : [Object.values(kept)[0], null]);
		vi.unstubAllGlobals();
	});

	it('503 does not authenticate a snapshot loaded from storage alone', async () => {
		const { refresher, storage } = fixture();
		saveSnapshot(storage, [{ id: 'other-session', title: 'Other session' }], 1_000);
		const body = refusal(503);

		await expectSettled(refresher.refresh(body.fetchFn));

		expectRefusalState(refresher, 503);
		await expectRecovery(refresher, storage);
		expect(body.cancelSource).toHaveBeenCalledTimes(1);
	});

	it('consumes a successful streamed JSON payload without cancelling its producer', async () => {
		const { refresher, storage } = fixture();
		const bytes = new TextEncoder().encode('[{"id":"utf8","title":"Café ♪"}]');
		const split = bytes.indexOf(0xe2) + 1;
		const chunks = [bytes.slice(0, split), bytes.slice(split)];
		const cancel = vi.fn();
		const stream = new ReadableStream<Uint8Array>({
			pull(controller) {
				const chunk = chunks.shift();
				if (chunk) controller.enqueue(chunk);
				else controller.close();
			},
			cancel
		}, { highWaterMark: 0 });
		bodies.push(stream);

		await expectSettled(refresher.refresh((async () => new Response(stream)) as typeof fetch));

		expect(refresher.state.items).toEqual([{ id: 'utf8', title: 'Café ♪' }]);
		expect(loadSnapshot(storage)?.items).toEqual([{ id: 'utf8', title: 'Café ♪' }]);
		expect(refresher.state.loadError).toBeNull();
		expect(refresher.state.loading).toBe(false);
		expect(cancel).not.toHaveBeenCalled();
	});

	it('a refusal after an auth transition cannot restore the invalidated snapshot', async () => {
		const { refresher, storage } = fixture();
		await expectSettled(refresher.refresh(okFetch('prior')));
		refresher.handleAuthTransition({ key: LIBRARY_AUTH_TRANSITION_KEY });
		const body = refusal(503);

		await expectSettled(refresher.refresh(body.fetchFn));

		expectRefusalState(refresher, 503);
		expect(loadSnapshot(storage)).toBeNull();
		await expectRecovery(refresher, storage);
		expect(body.cancelSource).toHaveBeenCalledTimes(1);
	});
});
