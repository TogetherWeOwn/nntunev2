import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { AUTH_GENERATION_KEY } from '../auth-fence.js';
import { clearToasts, readToasts } from '../shell/toasts.js';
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
vi.mock('../auth-fence.js', async (original) => {
	const owner = { generation: 'g', signal: new AbortController().signal, isCurrent: () => true, run: async <T,>(work: () => T) => work() };
	return {
		...(await original<typeof import('../auth-fence.js')>()),
		signInSettled: async () => {},
		captureAuthFence: async () => owner
	};
});

function memoryStorage(): SnapshotStorage & { map: Map<string, string> } {
	const map = new Map<string, string>();
	return {
		map,
		getItem: (key) => map.get(key) ?? null,
		setItem: (key, value) => void map.set(key, value),
		removeItem: (key) => void map.delete(key)
	};
}

const uuid = (n: number) => `${String(n).padStart(8, '0')}-0000-4000-8000-000000000000`;
const album = (id: string): Omit<SavedItem, 'savedAt'> => ({
	kind: 'album',
	id,
	title: `Album ${id}`,
	subtitle: 'Artist',
	artPath: `/v1/releases/${id}/art`
});

let session: ReturnType<typeof memoryStorage>;
let local: ReturnType<typeof memoryStorage>;

const settle = () => new Promise((resolve) => setTimeout(resolve));

beforeEach(async () => {
	session = memoryStorage();
	local = memoryStorage();
	vi.stubGlobal('window', { sessionStorage: session, localStorage: local });
	accountServer([]).down();
	session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'account-a');
	saved.reload();
	await settle();
	await saved.settled();
});

afterEach(async () => {
	await settle();
	await saved.settled();
	vi.unstubAllGlobals();
	clearToasts();
});

describe('saved items', () => {
	it('toggles, lists newest first by kind, and persists under the context key', () => {
		expect(saved.toggle(album('1'))).toBe(true);
		saved.toggle({ kind: 'artist', id: 'p', title: 'Mix', subtitle: '', artPath: null });
		saved.toggle(album('2'));
		expect(saved.items.map((item) => item.id)).toEqual(['2', 'p', '1']);
		expect(saved.list('album').map((item) => item.id)).toEqual(['2', '1']);
		expect(saved.has('album', '1')).toBe(true);
		expect(saved.toggle(album('1'))).toBe(false);
		expect(saved.has('album', '1')).toBe(false);
		expect(JSON.parse(local.getItem(`${LIBRARY_SAVED_KEY}.account-a`) ?? '[]')).toHaveLength(2);
	});

	it('keeps device-local playlists out of the list until the account has them, then drops them', () => {
		const key = `${LIBRARY_SAVED_KEY}.account-a`;
		local.setItem(key, JSON.stringify([
			{ kind: 'playlist', id: 'p1', title: 'Mix', subtitle: 'Playlist', artPath: null, savedAt: 1, trackIds: ['t1'] },
			{ kind: 'album', id: 'a1', title: 'Album', subtitle: '', artPath: null, savedAt: 2 }
		]));
		saved.reload();
		expect(saved.items.map((item) => item.id)).toEqual(['a1']);
		expect(saved.legacyPlaylists).toEqual([{ id: 'p1', title: 'Mix', trackIds: ['t1'] }]);
		saved.upsert(album('2'));
		expect(JSON.parse(local.getItem(key) ?? '[]').map((entry: { id: string }) => entry.id)).toContain('p1');
		saved.dropLegacy(['p1']);
		expect(saved.legacyPlaylists).toEqual([]);
		expect(JSON.parse(local.getItem(key) ?? '[]').map((entry: { id: string }) => entry.id)).not.toContain('p1');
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

	it('clears saved albums and purges tab storage on cross-tab sign-out even when sessionStorage held an older context', () => {
		saved.upsert(album('1'));
		expect(saved.items).toHaveLength(1);
		expect(local.getItem(`${LIBRARY_SAVED_KEY}.account-a`)).toContain('"1"');
		notifyLocalAuthTransition();
		expect(saved.items).toEqual([]);
		expect(local.getItem(`${LIBRARY_SAVED_KEY}.account-a`)).toBeNull();
		expect(session.getItem(LIBRARY_AUTH_CONTEXT_KEY)).toBeNull();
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

function accountServer(rows: Record<string, unknown>[], refuse?: { status: number; code: string }) {
	const calls: { method: string; path: string; body: unknown }[] = [];
	let up = true;
	vi.stubGlobal('fetch', async (url: string, init: RequestInit = {}) => {
		const path = new URL(url, 'https://nntune.test').pathname;
		const body = init.body ? JSON.parse(init.body as string) : undefined;
		calls.push({ method: init.method ?? 'GET', path, body });
		const json = (value: unknown, status = 200) => new Response(JSON.stringify(value), { status, headers: { 'content-type': 'application/json' } });
		if (!up) return json({ code: 'service_unavailable', message: 'down', retryable: true }, 503);
		if (init.method === 'POST') {
			for (const item of body.items) if (!rows.some((row) => row.id === item.id)) rows.push({ pinned_at: null, ...item });
			return json({ items: rows });
		}
		if (init.method === 'PUT' || init.method === 'DELETE') {
			if (refuse) return json({ code: refuse.code, message: 'refused', retryable: false }, refuse.status);
			return json(init.method === 'DELETE' ? {} : { kind: path.split('/')[4], id: path.split('/')[5], title: 'Saved', subtitle: '', art_path: null, saved_at: 5, pinned_at: null });
		}
		return json({ items: rows });
	});
	return { calls, down: () => (up = false), up: () => (up = true) };
}
const wire = (n: number, title: string, savedAt: number) => ({ kind: 'album', id: uuid(n), title, subtitle: 'Artist', art_path: null, saved_at: savedAt, pinned_at: null });

describe('saved items on the account', () => {
	it('shows the account copy and sends up only what this device alone held, once', async () => {
		session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'import');
		local.setItem(`${LIBRARY_SAVED_KEY}.import`, JSON.stringify([
			{ ...album(uuid(1)), title: 'Local copy', savedAt: 1 },
			{ ...album(uuid(2)), savedAt: 2 },
			{ ...album('not-a-uuid'), savedAt: 3 }
		]));
		const server = accountServer([wire(1, 'Account copy', 10), wire(3, 'Elsewhere', 11)]);
		saved.reload();
		await vi.waitFor(() => expect(saved.items.map((item) => item.id).sort()).toEqual([uuid(1), uuid(2), uuid(3)].sort()));
		expect(saved.items.find((item) => item.id === uuid(1))?.title).toBe('Account copy');
		const imports = server.calls.filter((call) => call.method === 'POST');
		expect(imports).toHaveLength(1);
		expect((imports[0]!.body as { items: { id: string }[] }).items.map((item) => item.id)).toEqual([uuid(2)]);
		expect(local.getItem(`${LIBRARY_SAVED_KEY}.import`)).toContain('Elsewhere');

		saved.sync();
		await new Promise((resolve) => setTimeout(resolve));
		expect(server.calls.filter((call) => call.method === 'POST')).toHaveLength(1);
	});

	it('treats playlists as legacy: never sent up, kept out of the list, and deleted from the account once dropped', async () => {
		session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'legacy');
		local.setItem(`${LIBRARY_SAVED_KEY}.legacy`, JSON.stringify([
			{ kind: 'playlist', id: uuid(7), title: 'Device mix', subtitle: 'Playlist', artPath: null, savedAt: 1, trackIds: ['t1'] },
			{ ...album(uuid(2)), savedAt: 2 }
		]));
		const server = accountServer([{ kind: 'playlist', id: uuid(8), title: 'Synced mix', subtitle: 'Playlist', art_path: null, saved_at: 4, pinned_at: null, track_ids: ['t2'] }, wire(3, 'Elsewhere', 11)]);
		saved.reload();
		await vi.waitFor(() => expect(saved.legacyPlaylists.map((entry) => entry.id).sort()).toEqual([uuid(7), uuid(8)].sort()));
		await saved.settled();
		expect(saved.items.map((item) => item.id).sort()).toEqual([uuid(2), uuid(3)].sort());
		expect((server.calls.find((call) => call.method === 'POST')!.body as { items: { kind: string }[] }).items.map((item) => item.kind)).toEqual(['album']);

		saved.dropLegacy([uuid(7), uuid(8), 'local-only']);
		expect(saved.legacyPlaylists).toEqual([]);
		expect(JSON.parse(local.getItem(`${LIBRARY_SAVED_KEY}.legacy`) ?? '[]').map((entry: { kind: string }) => entry.kind)).not.toContain('playlist');
		await vi.waitFor(() => expect(server.calls.filter((call) => call.method === 'DELETE').map((call) => call.path)).toEqual([
			`/v1/me/library/playlist/${uuid(7)}`, `/v1/me/library/playlist/${uuid(8)}`
		]));
	});

	it('keeps the device copy when the account cannot be read and reads it on the next sync', async () => {
		session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'retry');
		local.setItem(`${LIBRARY_SAVED_KEY}.retry`, JSON.stringify([{ ...album(uuid(1)), savedAt: 1 }]));
		const server = accountServer([wire(2, 'Account copy', 10)]);
		server.down();
		saved.reload();
		await vi.waitFor(() => expect(server.calls).toHaveLength(1));
		await new Promise((resolve) => setTimeout(resolve));
		expect(saved.items.map((item) => item.id)).toEqual([uuid(1)]);

		server.up();
		saved.sync();
		await vi.waitFor(() => expect(saved.items.map((item) => item.id).sort()).toEqual([uuid(1), uuid(2)].sort()));
	});

	it('sends saves, pins and removals, and puts an item back with a notice when the account refuses it', async () => {
		session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'writes');
		const server = accountServer([]);
		saved.reload();
		await vi.waitFor(() => expect(server.calls).toHaveLength(1));
		saved.toggle(album(uuid(1)));
		saved.pin('album', uuid(1), true);
		saved.toggle(album(uuid(1)));
		await vi.waitFor(() => expect(server.calls.map((call) => `${call.method} ${call.path.split('/').slice(4).join('/')}`)).toEqual([
			'GET ', `PUT album/${uuid(1)}`, `PUT album/${uuid(1)}/pin`, `DELETE album/${uuid(1)}`
		]));
		expect(saved.has('album', uuid(1))).toBe(false);

		accountServer([], { status: 409, code: 'library_full' });
		saved.toggle(album(uuid(2)));
		expect(saved.has('album', uuid(2))).toBe(true);
		await vi.waitFor(() => expect(saved.has('album', uuid(2))).toBe(false));
		expect(readToasts().map((toast) => toast.message)).toEqual(['Your library is full. Remove something to save more.']);
	});
	it('sends a save only after the account copy has been read', async () => {
		session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'queued');
		const server = accountServer([]);
		const respond = globalThis.fetch, read = Promise.withResolvers<void>();
		vi.stubGlobal('fetch', async (url: string, init: RequestInit = {}) => {
			if (!init.method || init.method === 'GET') await read.promise;
			return respond(url, init);
		});
		saved.reload();
		saved.toggle(album(uuid(1)));
		try {
			await settle();
			expect(server.calls).toEqual([]);
		} finally {
			read.resolve();
		}
		await vi.waitFor(() => expect(server.calls.map((call) => call.method)).toContain('PUT'));
		expect(server.calls[0]?.method).toBe('GET');
	});
	it('keeps a save made after a failed write, even though the account is read again first', async () => {
		session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'after-failure');
		const server = accountServer([]);
		saved.reload();
		await vi.waitFor(() => expect(server.calls).toHaveLength(1));
		server.down();
		saved.toggle(album(uuid(1)));
		await vi.waitFor(() => expect(saved.has('album', uuid(1))).toBe(false));
		server.up();
		saved.toggle(album(uuid(2)));
		await vi.waitFor(() => expect(server.calls.filter((call) => call.method === 'PUT').length).toBeGreaterThan(0));
		await settle();
		expect(saved.has('album', uuid(2))).toBe(true);
	});

	it('refuses a new save at the cap without dropping the oldest item', async () => {
		session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'full');
		const server = accountServer([]);
		saved.reload();
		await vi.waitFor(() => expect(server.calls).toHaveLength(1));
		for (let n = 1; n <= MAX_SAVED_ITEMS; n++) saved.upsert(album(uuid(n)));
		saved.upsert(album(uuid(MAX_SAVED_ITEMS + 1)));
		expect(saved.items).toHaveLength(MAX_SAVED_ITEMS);
		expect(saved.has('album', uuid(1))).toBe(true);
		expect(readToasts().map((toast) => toast.message)).toEqual(['Your library is full. Remove something to save more.']);
	});
	it('loads the account copy in a browser that has no device scope yet', async () => {
		session.map.delete(LIBRARY_AUTH_CONTEXT_KEY);
		saved.reload();
		const server = accountServer([wire(1, 'Account copy', 10)]);
		vi.mocked(ensureLibraryScope).mockImplementationOnce(async () => (session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'fresh'), undefined));
		saved.acquire();
		await vi.waitFor(() => expect(saved.has('album', uuid(1))).toBe(true));
		expect(server.calls[0]).toMatchObject({ method: 'GET' });
	});
	describe('a change belongs to the member who made it', () => {
		const writes = (server: ReturnType<typeof accountServer>) => server.calls.filter((call) => call.method !== 'GET').map((call) => call.method);
		const signIn = (name: string) => local.setItem(AUTH_GENERATION_KEY, name);
		/** The tab's next page: the same browser storage and a store that starts over. */
		async function nextPage(rows: Record<string, unknown>[] = []) {
			vi.resetModules();
			const server = accountServer(rows);
			const page: typeof saved = (await import('./saved.svelte.js')).saved;
			await page.settled();
			return { page, server };
		}

		it.each([
			{ name: 'the same member', next: 'A', sent: ['POST'], shown: [uuid(1)] },
			{ name: 'another member, who signed in from another tab', next: 'B', sent: [], shown: [uuid(2)] }
		])('a save left before the first library read is imported only for $name', async ({ name, next, sent, shown }) => {
			session.setItem(LIBRARY_AUTH_CONTEXT_KEY, `left for ${name}`);
			signIn('A');
			vi.resetModules();
			vi.stubGlobal('fetch', () => new Promise(() => {}));
			(await import('./saved.svelte.js')).saved.toggle(album(uuid(1)));
			await settle();

			signIn(next);
			const { page, server } = await nextPage(next === 'B' ? [wire(2, 'B’s own', 5)] : []);
			expect(writes(server)).toEqual(sent);
			expect(page.items.map((item) => item.id)).toEqual(shown);
			expect(local.getItem(`${LIBRARY_SAVED_KEY}.left for ${name}`)).not.toContain(next === 'B' ? uuid(1) : uuid(2));
		});

		it.each([
			{ name: 'the same member', next: 'A', sent: ['PUT', 'PUT'], shown: [uuid(2), uuid(1)] },
			{ name: 'another member, who signed in from another tab', next: 'B', sent: ['PUT'], shown: [] }
		])('a save that waits behind another in an open page is sent only for $name', async ({ name, next, sent, shown }) => {
			session.setItem(LIBRARY_AUTH_CONTEXT_KEY, `open for ${name}`);
			signIn('A');
			const server = accountServer([]);
			const respond = globalThis.fetch, first = Promise.withResolvers<void>();
			vi.stubGlobal('fetch', async (url: string, init: RequestInit = {}) => {
				const answer = await respond(url, init);
				if (init.method === 'PUT') await first.promise;
				return answer;
			});
			saved.reload();
			await saved.settled();
			saved.toggle(album(uuid(1)));
			saved.toggle(album(uuid(2)));
			await vi.waitFor(() => expect(writes(server)).toEqual(['PUT']));

			signIn(next);
			first.resolve();
			await settle();
			saved.sync();
			await settle();
			expect(writes(server)).toEqual(sent);
			expect(saved.items.map((item) => item.id)).toEqual(shown);
			expect(readToasts()).toEqual([]);
		});

		it.each([{ next: 'A', shown: 1 }, { next: 'B', shown: 0 }])('a save A made before the tab knew its library is there $shown times when $next is signed in', async ({ next, shown }) => {
			session.map.delete(LIBRARY_AUTH_CONTEXT_KEY);
			signIn('A');
			saved.reload();
			saved.toggle(album(uuid(1)));
			await settle();
			signIn(next);
			session.setItem(LIBRARY_AUTH_CONTEXT_KEY, `new tab for ${next}`);
			saved.sync();
			expect(saved.items).toHaveLength(shown);
		});
	});

	it('asks for a device scope only from the Library page, never on a plain sync', async () => {
		session.map.delete(LIBRARY_AUTH_CONTEXT_KEY);
		saved.reload();
		vi.mocked(ensureLibraryScope).mockClear();
		saved.sync();
		await settle();
		expect(ensureLibraryScope).not.toHaveBeenCalled();
	});
	it('asks for a device scope again on the next sync after a failed attempt', async () => {
		session.map.delete(LIBRARY_AUTH_CONTEXT_KEY);
		saved.reload();
		vi.mocked(ensureLibraryScope).mockClear().mockRejectedValueOnce(new Error('offline'));
		saved.acquire();
		await vi.waitFor(() => expect(ensureLibraryScope).toHaveBeenCalledOnce());
		await new Promise((resolve) => setTimeout(resolve));
		saved.acquire();
		await vi.waitFor(() => expect(ensureLibraryScope).toHaveBeenCalledTimes(2));
	});
});
