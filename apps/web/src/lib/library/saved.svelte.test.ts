import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { AUTH_GENERATION_KEY } from '../auth-fence.js';
import { notifyLocalAuthTransition } from '../auth-transition.js';
import {
	invalidateLibraryCache,
	LIBRARY_AUTH_CONTEXT_KEY,
	LIBRARY_SAVED_KEY,
	type SnapshotStorage
} from './cache.js';
import { MAX_SAVED_ITEMS, saved, type SavedItem } from './saved.svelte.js';
import { ensureLibraryScope } from './scope.js';

vi.mock('./scope.js', () => ({ ensureLibraryScope: vi.fn(async () => undefined) }));

function memoryStorage(): SnapshotStorage & { map: Map<string, string> } {
	const map = new Map<string, string>();
	return {
		map,
		getItem: (key) => map.get(key) ?? null,
		setItem: (key, value) => void map.set(key, value),
		removeItem: (key) => void map.delete(key)
	};
}

const album = (id: string): Omit<SavedItem, 'savedAt'> => ({
	kind: 'album',
	id,
	title: `Album ${id}`,
	subtitle: 'Artist',
	artPath: `/v1/releases/${id}/art`
});

let session: ReturnType<typeof memoryStorage>;
let local: ReturnType<typeof memoryStorage>;

beforeEach(() => {
	session = memoryStorage();
	local = memoryStorage();
	vi.stubGlobal('window', { sessionStorage: session, localStorage: local });
	session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'account-a');
	saved.reload();
});

afterEach(() => {
	vi.unstubAllGlobals();
});

describe('saved items', () => {
	it('toggles, lists newest first by kind, and persists under the context key', () => {
		expect(saved.toggle(album('1'))).toBe(true);
		saved.toggle({ kind: 'playlist', id: 'p', title: 'Mix', subtitle: '', artPath: null, trackIds: ['t1'] });
		saved.toggle(album('2'));
		expect(saved.items.map((item) => item.id)).toEqual(['2', 'p', '1']);
		expect(saved.list('album').map((item) => item.id)).toEqual(['2', '1']);
		expect(saved.has('album', '1')).toBe(true);
		expect(saved.toggle(album('1'))).toBe(false);
		expect(saved.has('album', '1')).toBe(false);
		expect(JSON.parse(local.getItem(`${LIBRARY_SAVED_KEY}.account-a`) ?? '[]')).toHaveLength(2);
	});

	it('upsert updates metadata in place and keeps savedAt', () => {
		saved.upsert(album('1'));
		const first = saved.items[0];
		saved.upsert({ ...album('1'), title: 'Renamed' });
		expect(saved.items).toHaveLength(1);
		expect(saved.items[0]).toMatchObject({ title: 'Renamed', savedAt: first.savedAt });
	});

	it('never shows one account the saved items of another', () => {
		saved.upsert(album('1'));
		session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'account-b');
		saved.reload();
		expect(saved.items).toEqual([]);
		saved.upsert(album('2'));
		session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'account-a');
		saved.reload();
		expect(saved.items.map((item) => item.id)).toEqual(['1']);
	});

	it('writes to the new context, not the old one, when the context changed without a reload', () => {
		saved.upsert(album('1'));
		session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'account-b');
		saved.upsert(album('2'));
		expect(saved.items.map((item) => item.id)).toEqual(['2']);
		expect(local.getItem(`${LIBRARY_SAVED_KEY}.account-a`)).toContain('"1"');
		expect(local.getItem(`${LIBRARY_SAVED_KEY}.account-a`)).not.toContain('"2"');
	});

	it('keeps changes made before the tab has a context once the context appears, but not across a transition', () => {
		session.map.delete(LIBRARY_AUTH_CONTEXT_KEY);
		saved.reload();
		saved.upsert(album('1'));
		local.setItem(`${LIBRARY_SAVED_KEY}.account-a`, JSON.stringify([{ ...album('old'), savedAt: 1 }]));
		session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'account-a');
		saved.sync();
		expect(saved.items.map((item) => item.id)).toEqual(['1', 'old']);
		expect(JSON.parse(local.getItem(`${LIBRARY_SAVED_KEY}.account-a`) ?? '[]')).toHaveLength(2);

		session.map.delete(LIBRARY_AUTH_CONTEXT_KEY);
		notifyLocalAuthTransition();
		saved.upsert(album('2'));
		notifyLocalAuthTransition();
		session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'account-b');
		saved.sync();
		expect(saved.items).toEqual([]);
	});

	it('does not carry unsaved changes into a context made under another auth generation', async () => {
		session.map.delete(LIBRARY_AUTH_CONTEXT_KEY);
		saved.reload();
		local.setItem(AUTH_GENERATION_KEY, 'generation-a');
		vi.mocked(ensureLibraryScope).mockClear().mockResolvedValueOnce('generation-a');
		saved.upsert(album('1'));
		await vi.waitFor(() => expect(ensureLibraryScope).toHaveBeenCalledOnce());
		await new Promise((resolve) => setTimeout(resolve));

		local.setItem(AUTH_GENERATION_KEY, 'generation-b');
		session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'account-b');
		saved.sync();
		expect(saved.items).toEqual([]);
		expect(local.getItem(`${LIBRARY_SAVED_KEY}.account-b`)).toBeNull();
	});

	it('is purged at the auth boundary and on a local auth transition', async () => {
		saved.upsert(album('1'));
		local.setItem(LIBRARY_SAVED_KEY, '[]');
		await invalidateLibraryCache();
		expect(local.getItem(`${LIBRARY_SAVED_KEY}.account-a`)).toBeNull();
		expect(local.getItem(LIBRARY_SAVED_KEY)).toBeNull();
		notifyLocalAuthTransition();
		expect(saved.items).toEqual([]);
		session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'account-a');
		saved.reload();
		expect(saved.items).toEqual([]);
	});

	it('reads corrupt, oversized and malformed storage as empty without throwing', () => {
		const key = `${LIBRARY_SAVED_KEY}.account-a`;
		for (const raw of ['{nope', '{"a":1}', JSON.stringify(Array.from({ length: MAX_SAVED_ITEMS + 1 }, (_, i) => ({ ...album(`${i}`), savedAt: 1 }))), 'x'.repeat(3 * 1024 * 1024)]) {
			local.setItem(key, raw);
			saved.reload();
			expect(saved.items).toEqual([]);
		}
		local.setItem(key, JSON.stringify([{ ...album('ok'), savedAt: 1 }, { ...album('bad'), savedAt: 'x' }, { ...album('ext'), artPath: 'https://evil.test/a', savedAt: 1 }]));
		saved.reload();
		expect(saved.items.map((item) => item.id)).toEqual(['ok']);
	});

	it('caps the list at the newest 500 items', () => {
		for (let i = 0; i < MAX_SAVED_ITEMS + 3; i++) saved.upsert(album(`${i}`));
		expect(saved.items).toHaveLength(MAX_SAVED_ITEMS);
		expect(saved.has('album', '0')).toBe(false);
		expect(saved.has('album', `${MAX_SAVED_ITEMS + 2}`)).toBe(true);
	});

	it('keeps in-memory state when storage fails, and holds nothing without a context', () => {
		local.setItem = () => {
			throw new Error('quota');
		};
		expect(saved.toggle(album('1'))).toBe(true);
		expect(saved.has('album', '1')).toBe(true);
		session.map.delete(LIBRARY_AUTH_CONTEXT_KEY);
		saved.reload();
		expect(saved.items).toEqual([]);
	});
});
