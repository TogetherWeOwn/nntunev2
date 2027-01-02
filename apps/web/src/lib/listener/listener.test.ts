import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { AUTH_GENERATION_KEY, AUTH_LOCK } from '../auth-fence.js';
import { LIBRARY_AUTH_TRANSITION_KEY } from '../library/storage-keys.js';
import { deriveOwned, ownerOf, ownerOfItem } from './ownership.js';
import { createTestListener } from './testing.js';

vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: 'https://api.example.test' }));

function setupBrowser() {
	const entries: Record<string, string> = Object.create(null);
	const storage = Object.assign(entries, {
		getItem: (key: string) => entries[key] ?? null,
		setItem: (key: string, value: string) => void Reflect.set(entries, key, value),
		removeItem: (key: string) => void Reflect.deleteProperty(entries, key)
	});
	const win = Object.assign(new EventTarget(), { localStorage: storage });
	vi.stubGlobal('window', win);
	vi.stubGlobal('caches', { keys: async () => [], open: async () => {}, delete: async () => true });
	return {
		writeGen: (value: string) => storage.setItem(AUTH_GENERATION_KEY, value),
		dispatchStorage: (key: string, extra?: { oldValue?: string | null; newValue?: string | null }) =>
			win.dispatchEvent(Object.assign(new Event('storage'), { key, oldValue: null, newValue: null, ...extra }))
	};
}

describe('listener ownership', () => {
	it('attaches an unforgeable owner, preserves it across spread/derive, and refuses cross-listener transfer', () => {
		const a = createTestListener({ generation: 'A' });
		const b = createTestListener({ generation: 'B' });

		const raw = { mbid: '1', title: 'Song A' };
		const ownedA = a.owner.own(raw);
		expect(ownerOfItem(ownedA)).toBe(a.owner);
		expect(ownerOf([ownedA])).toBe(a.owner);

		const copied = { ...ownedA };
		expect(ownerOfItem(copied)).toBe(a.owner);
		expect(Object.keys(ownedA)).toEqual(['mbid', 'title']);
		expect(JSON.parse(JSON.stringify(ownedA))).toEqual(raw);

		const derived = deriveOwned(ownedA, { key: 'row-1' });
		expect(ownerOfItem(derived)).toBe(a.owner);

		expect(a.owner.own(ownedA)).toBe(ownedA);
		expect(() => b.owner.own(ownedA)).toThrow('Cannot transfer listener ownership across accounts');

		const ownedB = b.owner.own({ mbid: '2', title: 'Song B' });
		expect(ownerOf([ownedA, ownedB])).toBeUndefined();
		expect(ownerOf([])).toBeUndefined();
	});

	it('triggers onStale once retired and runs onRetire hooks', () => {
		const stale = vi.fn();
		const retired = vi.fn();
		const a = createTestListener({ onStale: stale });
		a.owner.onRetire(retired);

		expect(a.owner.ensureCurrent()).toBe(true);
		expect(stale).not.toHaveBeenCalled();

		a.leave();
		expect(retired).toHaveBeenCalledTimes(1);
		expect(a.owner.signal.aborted).toBe(true);
		expect(a.owner.ensureCurrent()).toBe(false);
		expect(stale).toHaveBeenCalledTimes(1);
	});
});

describe('listener host whole-owner replacement', () => {
	beforeEach(() => {
		vi.resetModules();
	});
	afterEach(() => {
		vi.restoreAllMocks();
		vi.unstubAllGlobals();
	});

	it('replaces the whole owner and all defineListenerStore instances on heard and missed switches', async () => {
		const browser = setupBrowser();
		browser.writeGen('gen-A');
		const { defineListenerStore, listener } = await import('./index.svelte.js');
		const { notifyLocalAuthTransition } = await import('../auth-transition.js');

		const counter = defineListenerStore(
			(owner) => ({ id: owner.session.generation, value: 'empty' }),
			() => ({ id: 'idle', value: 'idle' })
		);
		const switches: string[] = [];
		const off = listener.onSwitch((reason) => switches.push(reason));

		const ownerA = await listener.acquire();
		expect(ownerA).toBeDefined();
		expect(listener.current).toBe(ownerA);
		const rev0 = listener.revision;
		counter.current.value = 'from-A';
		expect(counter.current).toEqual({ id: 'gen-A', value: 'from-A' });

		browser.writeGen('gen-B');
		expect(ownerA!.isCurrent()).toBe(false);
		expect(ownerA!.ensureCurrent()).toBe(false);
		expect(listener.current).toBeNull();
		expect(listener.revision).toBe(rev0 + 1);
		expect(switches).toEqual(['stale']);
		expect(counter.current).toEqual({ id: 'idle', value: 'idle' });

		const ownerB = await listener.acquire();
		expect(ownerB).toBeDefined();
		expect(ownerB).not.toBe(ownerA);
		expect(counter.current).toEqual({ id: 'gen-B', value: 'empty' });

		const revB = listener.revision;
		expect(ownerA!.ensureCurrent()).toBe(false);
		expect(listener.current).toBe(ownerB);
		expect(listener.revision).toBe(revB);

		browser.writeGen('gen-C');
		browser.dispatchStorage(LIBRARY_AUTH_TRANSITION_KEY);
		expect(listener.current).toBeNull();
		expect(listener.revision).toBe(revB + 1);
		expect(switches).toEqual(['stale', 'transition']);

		const ownerC = await listener.acquire();
		expect(ownerC?.session.generation).toBe('gen-C');
		browser.writeGen('gen-D');
		browser.dispatchStorage(AUTH_GENERATION_KEY);
		expect(listener.current).toBeNull();
		expect(switches).toEqual(['stale', 'transition', 'fence']);

		const ownerD = await listener.acquire();
		expect(ownerD?.session.generation).toBe('gen-D');
		browser.dispatchStorage(LIBRARY_AUTH_TRANSITION_KEY, { oldValue: 'tx-1', newValue: null });
		expect(listener.current).toBe(ownerD);
		expect(switches).toEqual(['stale', 'transition', 'fence']);

		browser.writeGen('gen-E');
		browser.dispatchStorage(LIBRARY_AUTH_TRANSITION_KEY, { oldValue: null, newValue: 'signin:tx-2' });
		expect(listener.current).toBeNull();
		expect(switches).toEqual(['stale', 'transition', 'fence', 'signin']);

		notifyLocalAuthTransition();
		expect(listener.current).toBeNull();
		expect(switches).toEqual(['stale', 'transition', 'fence', 'signin', 'local']);
		off();
	});

	it('keeps a listener and their open dialog when another tab only tells that the library was refused', async () => {
		const browser = setupBrowser();
		browser.writeGen('gen-A');
		const { listener } = await import('./index.svelte.js');
		const { playlistDialogs } = await import('../library/playlist-dialogs.svelte.js');
		const owner = await listener.acquire();
		playlistDialogs.edit('picks', owner);
		const told = vi.fn();
		listener.onSwitch(told);

		browser.dispatchStorage(LIBRARY_AUTH_TRANSITION_KEY, { newValue: 'tx' });
		expect(told).toHaveBeenCalledExactlyOnceWith('transition', owner);
		expect(listener.current).toBe(owner);
		expect(owner!.ensureCurrent()).toBe(true);
		expect(playlistDialogs.request).toMatchObject({ kind: 'edit', id: 'picks', owner });

		browser.writeGen('gen-B');
		browser.dispatchStorage(LIBRARY_AUTH_TRANSITION_KEY, { newValue: 'tx-2' });
		expect(listener.current).toBeNull();
		expect(playlistDialogs.request).toBeNull();
	});

	it('waits for an in-flight sign-in lock before installing the new listener owner', async () => {
		const browser = setupBrowser();
		browser.writeGen('gen-A');
		const { listener } = await import('./index.svelte.js');

		const held = Promise.withResolvers<void>();
		const release = Promise.withResolvers<void>();
		const signIn = navigator.locks.request(AUTH_LOCK, async () => {
			held.resolve();
			await release.promise;
			browser.writeGen('gen-B');
		});
		await held.promise;

		const acquiring = listener.acquire();
		release.resolve();
		await signIn;

		const owner = await acquiring;
		expect(owner?.session.generation).toBe('gen-B');
	});

	it('pre-instantiates defineListenerStore factories outside reactive reads so Svelte $derived tracks later writes', async () => {
		const browser = setupBrowser();
		browser.writeGen('gen-A');
		const { defineListenerStore, listener } = await import('./index.svelte.js');

		const ownerA = await listener.acquire();
		expect(ownerA).toBeDefined();
		let creations = 0;
		const store = defineListenerStore(
			() => {
				creations += 1;
				return { count: 0 };
			},
			() => ({ count: -1 })
		);
		expect(creations).toBe(1);
		expect(store.current.count).toBe(0);
		expect(creations).toBe(1);

		browser.writeGen('gen-B');
		listener.reset();
		const ownerB = await listener.acquire();
		expect(ownerB).toBeDefined();
		expect(creations).toBe(2);
		expect(store.forOwner(ownerB!).count).toBe(0);
		expect(creations).toBe(2);
	});

	it('emits expired with the retired owner on acquire() and notifies onStalePress even after replacement', async () => {
		const browser = setupBrowser();
		browser.writeGen('gen-A');
		const { listener } = await import('./index.svelte.js');

		const ownerA = await listener.acquire();
		expect(ownerA).toBeDefined();

		const events: { reason: string; retired: unknown }[] = [];
		const staleClicks: unknown[] = [];
		const offSwitch = listener.onSwitch((reason, retired) => events.push({ reason, retired }));
		const offStale = listener.onStalePress((owner) => staleClicks.push(owner));

		browser.writeGen('gen-B');
		const freshAbort = new AbortController();
		const ownerB = await listener.acquire(freshAbort.signal);
		expect(freshAbort.signal.aborted).toBe(false);
		expect(ownerB).toBeDefined();
		expect(ownerB).not.toBe(ownerA);
		expect(events).toEqual([{ reason: 'expired', retired: ownerA }]);

		const revB = listener.revision;
		expect(ownerA!.ensureCurrent()).toBe(false);
		expect(listener.current).toBe(ownerB);
		expect(listener.revision).toBe(revB);
		expect(staleClicks).toEqual([ownerA]);

		offSwitch();
		offStale();
	});

	it('re-checks navigator.locks on acquire() instead of returning a cached owner when locks are denied', async () => {
		const browser = setupBrowser();
		browser.writeGen('gen-A');
		const { listener } = await import('./index.svelte.js');

		const ownerA = await listener.acquire();
		expect(ownerA).toBeDefined();

		const originalLocks = navigator.locks;
		Object.defineProperty(navigator, 'locks', {
			configurable: true,
			get() {
				throw new DOMException('Locks denied', 'SecurityError');
			}
		});
		try {
			expect(await listener.acquire()).toBeUndefined();
		} finally {
			Object.defineProperty(navigator, 'locks', { configurable: true, value: originalLocks });
		}

		const ownerA2 = await listener.acquire();
		expect(ownerA2).toBe(ownerA);
	});
});
