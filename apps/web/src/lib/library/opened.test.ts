import { afterEach, describe, expect, it, vi } from 'vitest';

const store = new Map<string, string>([['nntune.library.auth-context.v1', 'ctx']]);
const storage = { getItem: (key: string) => store.get(key) ?? null, setItem: (key: string, value: string) => void store.set(key, value), removeItem: (key: string) => void store.delete(key) };

vi.mock('./cache.js', async (original) => ({ ...(await original<typeof import('./cache.js')>()), browserStorage: () => storage }));

const { readOpened, recordOpened } = await import('./opened.js');

afterEach(() => store.delete('nntune.library.opened.v1.ctx'));

describe('opened stamps', () => {
	it('remembers the latest visit per item and keeps the rest', () => {
		recordOpened('album', 'a', 1);
		recordOpened('artist', 'b', 2);
		recordOpened('album', 'a', 3);
		expect(readOpened()).toEqual({ 'album:a': 3, 'artist:b': 2 });
	});

	it('reads junk as nothing', () => {
		store.set('nntune.library.opened.v1.ctx', '[1]');
		expect(readOpened()).toEqual({});
	});
});
