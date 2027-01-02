import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { AUTH_GENERATION_KEY } from '../auth-fence.js';
import type { SavedTarget } from '../library/saved.svelte.js';

vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: 'https://api.example.test' }));

function setupBrowser() {
	const entries: Record<string, string> = Object.create(null);
	const local = Object.assign(entries, {
		getItem: (key: string) => entries[key] ?? null,
		setItem: (key: string, value: string) => void Reflect.set(entries, key, value),
		removeItem: (key: string) => void Reflect.deleteProperty(entries, key)
	});
	const sessionEntries: Record<string, string> = Object.create(null);
	const session = Object.assign(sessionEntries, {
		getItem: (key: string) => sessionEntries[key] ?? null,
		setItem: (key: string, value: string) => void Reflect.set(sessionEntries, key, value),
		removeItem: (key: string) => void Reflect.deleteProperty(sessionEntries, key)
	});
	const win = Object.assign(new EventTarget(), { localStorage: local, sessionStorage: session });
	vi.stubGlobal('window', win);
	vi.stubGlobal('caches', { keys: async () => [], open: async () => {}, delete: async () => true });
	return { local, session, writeGen: (value: string) => local.setItem(AUTH_GENERATION_KEY, value) };
}

const ALBUM_ID = 'cccccccc-0000-4000-8000-000000000001';
const BINDING_B = `${'B'.repeat(42)}A`;
const staleTarget: SavedTarget = { kind: 'album', id: ALBUM_ID, title: 'Stale Title', subtitle: 'A Artist', artPath: null };
const freshTarget: SavedTarget = { kind: 'album', id: ALBUM_ID, title: 'Revalidated Title', subtitle: 'Public Artist', artPath: null };

describe('togglePublicSave across missed switches', () => {
	beforeEach(() => {
		vi.resetModules();
	});
	afterEach(() => {
		vi.restoreAllMocks();
		vi.unstubAllGlobals();
	});

	it('revalidates the public target under the new owner and saves on first press', async () => {
		const browser = setupBrowser();
		browser.writeGen('gen-A');
		const calls: { method: string; path: string; body?: unknown }[] = [];
		vi.stubGlobal('fetch', vi.fn(async (url: string, init: RequestInit = {}) => {
			const path = new URL(url, 'https://api.example.test').pathname;
			const method = init.method ?? 'GET';
			const body = init.body ? JSON.parse(init.body as string) : undefined;
			calls.push({ method, path, body });
			if (path === '/v1/me/likes/session') return Response.json({ session_binding: BINDING_B, items: [] });
			if (path === '/v1/me/library' && method === 'GET') return Response.json({ items: [] });
			if (path === `/v1/me/library/album/${ALBUM_ID}` && method === 'PUT') {
				return Response.json({ kind: 'album', id: ALBUM_ID, title: freshTarget.title, subtitle: freshTarget.subtitle, art_path: null, saved_at: 10, pinned_at: null });
			}
			return Response.json({}, { status: 404 });
		}));

		const { listener } = await import('../listener/index.svelte.js');
		const { saved } = await import('../library/saved.svelte.js');
		const { togglePublicSave } = await import('./public-save.js');

		const ownerA = (await listener.acquire())!;
		browser.writeGen('gen-B');

		const revalidate = vi.fn(async (nextOwner) => {
			expect(nextOwner).not.toBe(ownerA);
			expect(nextOwner.session.generation).toBe('gen-B');
			return freshTarget;
		});

		const ok = await togglePublicSave({ owner: ownerA, wasSaved: false, target: staleTarget, revalidate });
		expect(ok).toBe(true);
		expect(revalidate).toHaveBeenCalledOnce();
		expect(saved.has('album', ALBUM_ID)).toBe(true);
		await vi.waitFor(() => expect(calls.filter((call) => call.method !== 'GET')).toEqual([
			{ method: 'PUT', path: `/v1/me/library/album/${ALBUM_ID}`, body: { title: 'Revalidated Title', subtitle: 'Public Artist', art_path: null } }
		]));
	});

	it('drops the save if another listener arrives during the first library read', async () => {
		const browser = setupBrowser();
		browser.writeGen('gen-A');
		const writes: string[] = [];
		vi.stubGlobal('fetch', vi.fn(async (url: string, init: RequestInit = {}) => {
			const path = new URL(url, 'https://api.example.test').pathname;
			if ((init.method ?? 'GET') !== 'GET') writes.push(path);
			if (path === '/v1/me/likes/session') return Response.json({ session_binding: BINDING_B, items: [] });
			if (path === '/v1/me/library') browser.writeGen('gen-C');
			return Response.json({ items: [] });
		}));
		const { listener } = await import('../listener/index.svelte.js');
		const { togglePublicSave } = await import('./public-save.js');
		const owner = await listener.acquire();
		browser.writeGen('gen-B');
		expect(await togglePublicSave({ owner, wasSaved: false, target: staleTarget, revalidate: async () => freshTarget })).toBe(false);
		expect(browser.local.getItem(AUTH_GENERATION_KEY)).toBe('gen-C');
		expect(writes).toEqual([]);
	});

	it('never replays a stale unsave when the previous listener had saved the item', async () => {
		const browser = setupBrowser();
		browser.writeGen('gen-A');
		const fetchMock = vi.fn();
		vi.stubGlobal('fetch', fetchMock);

		const { listener } = await import('../listener/index.svelte.js');
		const { togglePublicSave } = await import('./public-save.js');

		const ownerA = (await listener.acquire())!;
		browser.writeGen('gen-B');
		const revalidate = vi.fn();

		const ok = await togglePublicSave({ owner: ownerA, wasSaved: true, target: staleTarget, revalidate });
		expect(ok).toBe(false);
		expect(revalidate).not.toHaveBeenCalled();
		expect(fetchMock.mock.calls.filter(([, init]) => (init?.method ?? 'GET') !== 'GET')).toEqual([]);
	});

	it('emits no write when independent revalidation fails or returns null', async () => {
		const browser = setupBrowser();
		browser.writeGen('gen-A');
		const fetchMock = vi.fn();
		vi.stubGlobal('fetch', fetchMock);

		const { listener } = await import('../listener/index.svelte.js');
		const { togglePublicSave } = await import('./public-save.js');

		const ownerA = (await listener.acquire())!;
		browser.writeGen('gen-B');

		const ok = await togglePublicSave({
			owner: ownerA,
			wasSaved: false,
			target: staleTarget,
			revalidate: async () => null
		});
		expect(ok).toBe(false);
		expect(fetchMock.mock.calls.filter(([, init]) => (init?.method ?? 'GET') !== 'GET')).toEqual([]);
	});

	const down = (status: number) => () => Response.json({ code: 'unavailable', message: 'refused', retryable: false }, { status });
	it.each([
		{ name: 'the network is gone', fail: () => { throw new TypeError('Failed to fetch'); }, only: false },
		{ name: 'the server is down', fail: down(503), only: false },
		{ name: 'the session has ended', fail: down(401), only: false },
		{ name: 'only the session read fails', fail: down(503), only: true }
	])('a first save in a new tab is on the account or taken back with a notice when $name', async ({ fail, only }) => {
		setupBrowser().writeGen('gen-A');
		const account: string[] = [];
		vi.stubGlobal('fetch', async (url: string, init: RequestInit = {}) => {
			const path = new URL(url, 'https://api.example.test').pathname;
			if (!only || path === '/v1/me/likes/session') return fail();
			if (init.method === 'PUT') account.push(path.split('/').at(-1)!);
			return Response.json({ kind: 'album', id: ALBUM_ID, title: 'Fresh', subtitle: '', art_path: null, saved_at: 10, pinned_at: null });
		});
		const { listener } = await import('../listener/index.svelte.js');
		const { saved } = await import('../library/saved.svelte.js');
		const { readToasts } = await import('../shell/toasts.js');
		const { togglePublicSave } = await import('./public-save.js');

		const owner = await listener.acquire();
		expect(await togglePublicSave({ owner, wasSaved: false, target: freshTarget, revalidate: async () => freshTarget })).toBe(true);
		await vi.waitFor(() => expect(saved.has('album', ALBUM_ID)).toBe(only));
		await vi.waitFor(() => expect(account).toEqual(only ? [ALBUM_ID] : []));
		expect(readToasts().map((toast) => toast.message)).toEqual(only ? [] : ['Could not update your library. Try again.']);
	});
});
