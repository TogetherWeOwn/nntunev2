import { afterEach, describe, expect, it, vi } from 'vitest';

import {
	
	
	clearSnapshot,
	decodeSnapshot,
	
	evictToCap,
	invalidateLibraryCache,
	loadSnapshot,
	MAX_SNAPSHOT_BYTES,
	MAX_SNAPSHOT_ITEMS,
	saveSnapshot,
	snapshotByteSize,
	
	toLibraryItems,
	LIBRARY_AUTH_CONTEXT_KEY,
	LIBRARY_AUTH_TRANSITION_KEY,
	LIBRARY_SNAPSHOT_KEY,
	type LibraryItem,
	type SnapshotStorage
} from './cache.js';

function item(id: string, extra: Record<string, unknown> = {}): LibraryItem {
	return { id, title: `Track ${id}`, ...extra };
}

function memoryStorage(seed: Record<string, string> = {}): SnapshotStorage {
	const map = new Map(Object.entries(seed));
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

describe('toLibraryItems', () => {

	it('accepts an { items } envelope', () => {
		expect(toLibraryItems({ items: [item('a')] })?.map((i) => i.id)).toEqual(['a']);
	});

	it('distinguishes valid empty lists from foreign response shapes', () => {
		expect(toLibraryItems([])).toEqual([]);
		expect(toLibraryItems({ items: [] })).toEqual([]);
		expect(toLibraryItems(null)).toBeNull();
		expect(toLibraryItems({})).toBeNull();
		expect(toLibraryItems({ error: 'not authorized' })).toBeNull();
		expect(toLibraryItems([{ track_id: 'foreign-row' }])).toBeNull();
		expect(toLibraryItems([item('a'), { track_id: 'ignored-row' }])).toEqual([item('a')]);
		expect(toLibraryItems('nope')).toBeNull();
	});
});

describe('evictToCap', () => {

	it('enforces the count cap keeping the head', () => {
		const items = Array.from({ length: MAX_SNAPSHOT_ITEMS + 50 }, (_, i) => item(`t${i}`));
		const kept = evictToCap(items);
		expect(kept).toHaveLength(MAX_SNAPSHOT_ITEMS);
		expect(kept[0]?.id).toBe('t0');
		expect(kept[MAX_SNAPSHOT_ITEMS - 1]?.id).toBe(`t${MAX_SNAPSHOT_ITEMS - 1}`);
	});

	it('enforces the byte cap by dropping the tail', () => {
		const big = Array.from({ length: 20 }, (_, i) =>
			item(`t${i}`, { blob: 'x'.repeat(20_000) })
		);
		const kept = evictToCap(big, 10_000, 30_000);
		expect(kept.length).toBeGreaterThan(0);
		expect(snapshotByteSize(kept, new Date().toISOString())).toBeLessThanOrEqual(30_000);
		expect(kept[0]?.id).toBe('t0');
	});

	it('drops a single item that exceeds the byte cap', () => {
		const kept = evictToCap([item('oversized', { blob: 'x'.repeat(250_000) })]);
		expect(kept).toEqual([]);
		expect(snapshotByteSize(kept, new Date().toISOString())).toBeLessThanOrEqual(
			MAX_SNAPSHOT_BYTES
		);
	});
});

describe('snapshot round-trip', () => {
	it('saves and loads a fresh snapshot', () => {
		const storage = memoryStorage();
		const saved = saveSnapshot(storage, [item('a'), item('b')], Date.parse('2026-10-15T12:00:00Z'));
		expect(saved.savedAt).toBe('2026-10-15T12:00:00.000Z');
		expect(loadSnapshot(storage)).toEqual(saved);
	});

	it('scopes snapshots to an auth context and clears the prior account on transition', () => {
		const storage = memoryStorage();
		saveSnapshot(storage, [item('account-a')], 1_000);
		const accountAContext = storage.getItem(LIBRARY_AUTH_CONTEXT_KEY);
		expect(accountAContext).toBeTruthy();
		expect(storage.getItem(`${LIBRARY_SNAPSHOT_KEY}.${accountAContext}`)).not.toBeNull();

		clearSnapshot(storage);
		expect(loadSnapshot(storage)).toBeNull();
		expect(storage.getItem(LIBRARY_AUTH_CONTEXT_KEY)).toBeNull();

		saveSnapshot(storage, [item('account-b')], 2_000);
		const accountBContext = storage.getItem(LIBRARY_AUTH_CONTEXT_KEY);
		expect(accountBContext).not.toBe(accountAContext);
		expect(loadSnapshot(storage)?.items.map((i) => i.id)).toEqual(['account-b']);
	});

	it('never reads snapshot bytes left behind once their auth context is gone', () => {
		const storage = memoryStorage({
			[LIBRARY_SNAPSHOT_KEY]: JSON.stringify({ savedAt: '2026-10-15T12:00:00.000Z', items: [item('legacy')] })
		});
		const undeletable: SnapshotStorage = {
			...storage,
			removeItem: (key) => {
				if (key.startsWith(LIBRARY_SNAPSHOT_KEY)) throw new Error('denied');
				storage.removeItem(key);
			}
		};
		saveSnapshot(undeletable, [item('account-a')], 1_000);
		clearSnapshot(undeletable);
		expect(loadSnapshot(undeletable)).toBeNull();
	});

	it('returns null for missing, corrupt, or foreign payloads', () => {
		expect(loadSnapshot(memoryStorage())).toBeNull();
		expect(
			loadSnapshot(memoryStorage({ [LIBRARY_SNAPSHOT_KEY]: 'not-json{' }))
		).toBeNull();
		expect(
			loadSnapshot(memoryStorage({ [LIBRARY_SNAPSHOT_KEY]: JSON.stringify({ nope: 1 }) }))
		).toBeNull();
		expect(decodeSnapshot(JSON.stringify({ savedAt: 'not-a-date', items: [] }))).toBeNull();
	});

	it('tolerates a throwing storage backend', () => {
		const failing: SnapshotStorage = {
			getItem: () => {
				throw new Error('denied');
			},
			setItem: () => {
				throw new Error('denied');
			},
			removeItem: () => {
				throw new Error('denied');
			}
		};
		expect(loadSnapshot(failing)).toBeNull();
		expect(() => saveSnapshot(failing, [item('a')])).not.toThrow();
	});
});

function blockedWindow(): Record<string, unknown> {
	const win: Record<string, unknown> = {};
	for (const name of ['sessionStorage', 'localStorage']) {
		Object.defineProperty(win, name, {
			get() {
				throw new DOMException('The operation is insecure.', 'SecurityError');
			}
		});
	}
	return win;
}

describe('storage access that itself throws', () => {
	afterEach(() => {
		vi.unstubAllGlobals();
	});

	it('invalidateLibraryCache never throws, so a finished sign-in cannot be undone by cleanup', () => {
		vi.stubGlobal('window', blockedWindow());
		expect(() => invalidateLibraryCache()).not.toThrow();
	});

	it('invalidateLibraryCache clears both areas and broadcasts when storage works', () => {
		const session = memoryStorage();
		saveSnapshot(session, [item('account-a')], 1_000);
		const local = memoryStorage({ [LIBRARY_SNAPSHOT_KEY]: 'legacy' });
		const broadcasts: string[] = [];
		const watchedLocal: SnapshotStorage = {
			getItem: (key) => local.getItem(key),
			setItem: (key, value) => {
				if (key === LIBRARY_AUTH_TRANSITION_KEY) broadcasts.push(value);
				local.setItem(key, value);
			},
			removeItem: (key) => local.removeItem(key)
		};
		vi.stubGlobal('window', { sessionStorage: session, localStorage: watchedLocal });

		invalidateLibraryCache();

		expect(loadSnapshot(session)).toBeNull();
		expect(session.getItem(LIBRARY_AUTH_CONTEXT_KEY)).toBeNull();
		expect(local.getItem(LIBRARY_SNAPSHOT_KEY)).toBeNull();
		expect(broadcasts).toHaveLength(1);
	});

	it('invalidateLibraryCache forgets the playlists the last account opened in any tab, or left with an uncertain visibility', () => {
		const opened = ['this', 'another', 'closed'].map((tab) => `nntune.library.opened.v1.${tab}`);
		const seed: Record<string, string> = {
			...Object.fromEntries([...opened, 'unrelated'].map((key) => [key, 'private-list'])),
			'nntune.playlist.access.v1': JSON.stringify([['private-list', [false, ['change', true]]]]), 'nntune.playlist.access.v1.change': JSON.stringify(['private-list', 0, 1, 'sign-in', 0])
		};
		const local = Object.assign(memoryStorage(seed), seed);
		vi.stubGlobal('window', { sessionStorage: memoryStorage({ [LIBRARY_AUTH_CONTEXT_KEY]: 'this' }), localStorage: local });
		invalidateLibraryCache();
		expect(Object.keys(local).filter((key) => local.getItem(key)?.includes('private-list'))).toEqual(['unrelated']);
	});

	it('invalidateLibraryCache clears usage-warning flags for the next account', () => {
		const map = new Map<string, string>([
			['nntune:usage-warning:2026-11:80', '1'],
			['nntune:usage-warning:2026-11:95', '1'],
			['unrelated', 'keep-me']
		]);
		const local = {
			getItem: (key: string) => map.get(key) ?? null,
			setItem: (key: string, value: string) => {
				map.set(key, value);
			},
			removeItem: (key: string) => {
				map.delete(key);
			},
			key: (index: number) => [...map.keys()][index] ?? null,
			get length() {
				return map.size;
			}
		};
		vi.stubGlobal('window', { sessionStorage: memoryStorage(), localStorage: local });
		vi.stubGlobal('localStorage', local);

		invalidateLibraryCache();

		expect(map.has('nntune:usage-warning:2026-11:80')).toBe(false);
		expect(map.has('nntune:usage-warning:2026-11:95')).toBe(false);
		expect(map.get('unrelated')).toBe('keep-me');
	});
});
