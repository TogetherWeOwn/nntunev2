import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { saveId, saveIds } from '../catalogue/artist-view.svelte.js';
import { parseArtist } from '../catalogue/client.js';
import { AUTH_GENERATION_KEY } from '../auth-fence.js';
import { clearToasts, readToasts } from '../shell/toasts.js';
import { notifyLocalAuthTransition } from '../auth-transition.js';
import {
	invalidateLibraryCache,
	LIBRARY_AUTH_CONTEXT_KEY,
	LIBRARY_OWNER_KEY,
	LIBRARY_SAVED_KEY,
	LIBRARY_SESSION_BINDING_KEY,
	type SnapshotStorage
} from './cache.js';
import { MAX_SAVED_ITEMS, saved, type SavedItem } from './saved.svelte.js';
import { ensureLibraryScope } from './scope.js';

vi.mock('./scope.js', () => ({ ensureLibraryScope: vi.fn(async () => undefined) }));
vi.mock('../auth-fence.js', async (original) => ({
	...(await original<typeof import('../auth-fence.js')>()),
	observeAccountSession: () => ({
		prepare() {},
		capture: async () => ({ generation: 'g', signal: new AbortController().signal, isCurrent: () => true, run: async <T,>(work: () => T) => work() }),
		dispose() {}
	})
}));

/** Its keys are its own properties, as in a browser. */
function memoryStorage(): SnapshotStorage & { map: Map<string, string> } {
	const map = new Map<string, string>();
	return new Proxy({
		map,
		getItem: (key: string) => map.get(key) ?? null,
		setItem: (key: string, value: string) => void map.set(key, value),
		removeItem: (key: string) => void map.delete(key)
	}, {
		ownKeys: () => [...map.keys()],
		getOwnPropertyDescriptor: (_, key) => map.has(String(key)) ? { value: map.get(String(key)), enumerable: true, configurable: true } : undefined
	});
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

	it('names the sign-in of a device-local playlist once it is loaded, and only in a tab that can prove it', () => {
		const key = `${LIBRARY_SAVED_KEY}.account-a`, entry = { kind: 'playlist', id: 'p1', title: 'Mix', trackIds: ['t1'] };
		const named = () => JSON.parse(local.getItem(key)!).map(({ signIn }: { signIn?: string }) => signIn);
		local.setItem(key, JSON.stringify([entry]));
		saved.reload();
		expect(named()).toEqual([undefined]);
		session.setItem(LIBRARY_SESSION_BINDING_KEY, JSON.stringify(['account-a', 'mine']));
		local.setItem(LIBRARY_OWNER_KEY, 'g1 mine');
		local.setItem(AUTH_GENERATION_KEY, 'g2');
		saved.reload();
		expect(named()).toEqual([undefined]);
		local.setItem(AUTH_GENERATION_KEY, 'g1');
		saved.reload();
		expect(named()).toEqual(['mine']);
	});

	it('offers its own playlists, and none of another sign-in, that wait to be locked or that another tab holds', () => {
		const list = (id: string, signIn: string, kind = 'waiting') => ({ kind, id, title: id, trackIds: [], signIn });
		session.setItem(LIBRARY_SESSION_BINDING_KEY, JSON.stringify(['account-a', 'mine']));
		local.setItem(LIBRARY_OWNER_KEY, 'g1 mine');
		local.setItem(AUTH_GENERATION_KEY, 'g1');
		local.setItem(`${LIBRARY_SAVED_KEY}.account-a`, JSON.stringify([list('own', 'mine', 'playlist'), list('stray', 'theirs')]));
		local.setItem(`${LIBRARY_SAVED_KEY}.closed-tab`, JSON.stringify([list('own', 'mine'), list('waited', 'mine'), list('foreign', 'theirs')]));
		local.setItem(`${LIBRARY_SAVED_KEY}.open-tab`, JSON.stringify([list('elsewhere', 'mine', 'playlist')]));
		saved.reload();
		const ids = () => saved.legacyPlaylists.map(({ id }) => id);
		expect(ids()).toEqual(['own']);
		const others = () => ['closed-tab', 'open-tab'].map((tab) => local.getItem(`${LIBRARY_SAVED_KEY}.${tab}`)), before = others();
		saved.dropLegacy(['own', 'waited', 'foreign', 'elsewhere']);
		expect([ids(), others()]).toEqual([[], before]);
	});

	it.each([['has', true], ['does not have', false]])('names the sign-in of a playlist in a full storage by giving up albums that the server %s', async (_, has) => {
		const key = `${LIBRARY_SAVED_KEY}.account-a`, mix = { kind: 'playlist', id: 'p1', title: 'Mix', trackIds: ['t2', 't1', 't2'] }, before = JSON.stringify([{ ...album(uuid(1)), savedAt: 1 }, mix]);
		session.setItem(LIBRARY_SESSION_BINDING_KEY, JSON.stringify(['account-a', 'mine']));
		local.setItem(LIBRARY_OWNER_KEY, 'g1 mine');
		local.setItem(AUTH_GENERATION_KEY, 'g1');
		local.setItem(key, before);
		vi.stubGlobal('window', { sessionStorage: session, localStorage: new Proxy(local, { get: (_, name) => name !== 'setItem' ? Reflect.get(local, name) : (at: string, value: string) => {
			if (value.length > (local.getItem(at)?.length ?? 0)) throw new DOMException('Full', 'QuotaExceededError');
			local.setItem(at, value);
		} }) });
		if (has) accountServer([wire(1, 'Album 1'.padEnd(99), 1)]);
		saved.reload();
		await saved.settled();
		expect(saved.items.map(({ id }) => id)).toEqual([uuid(1)]);
		if (has) expect(JSON.parse(local.getItem(key)!)).toEqual([{ ...mix, signIn: 'mine' }]);
		else expect(local.getItem(key)).toBe(before);
	});

	it('takes a playlist of its own back that waited after a refusal, when the sign-in turns out to be the same', () => {
		const key = `${LIBRARY_SAVED_KEY}.account-a`;
		session.setItem(LIBRARY_SESSION_BINDING_KEY, JSON.stringify(['account-a', 'mine']));
		local.setItem(LIBRARY_OWNER_KEY, 'g1 mine');
		local.setItem(AUTH_GENERATION_KEY, 'g1');
		local.setItem(key, JSON.stringify([{ kind: 'waiting', id: 'p1', title: 'Mix', trackIds: ['t2', 't1', 't2'], signIn: 'mine' }]));
		saved.reload();
		saved.upsert(album('2'));
		expect(saved.legacyPlaylists).toEqual([{ id: 'p1', title: 'Mix', trackIds: ['t2', 't1', 't2'], signIn: 'mine' }]);
		expect(JSON.parse(local.getItem(key)!)).toContainEqual({ kind: 'playlist', id: 'p1', title: 'Mix', trackIds: ['t2', 't1', 't2'], signIn: 'mine' });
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

	it.each([['someone else signs in', 'generation-b', []], ['nobody else signs in', 'generation-a', ['1']]])('gives a change made before the tab knows its account only to the listener who made it when %s first', async (_, then, kept) => {
		session.map.delete(LIBRARY_AUTH_CONTEXT_KEY);
		saved.reload();
		local.setItem(AUTH_GENERATION_KEY, 'generation-a');
		const answer = Promise.withResolvers<string>();
		vi.mocked(ensureLibraryScope).mockClear().mockReturnValueOnce(answer.promise);
		saved.upsert(album('1'));
		await vi.waitFor(() => expect(ensureLibraryScope).toHaveBeenCalledOnce());

		local.setItem(AUTH_GENERATION_KEY, then);
		session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'account-next');
		answer.resolve(then);
		await settle();
		saved.sync();
		expect(saved.items.map((item) => item.id)).toEqual(kept);
		expect(local.getItem(`${LIBRARY_SAVED_KEY}.account-next`)?.includes('"1"') ?? false).toBe(kept.length > 0);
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

	it('clears saved albums and purges tab storage on cross-tab sign-out even when sessionStorage held an older context', async () => {
		saved.upsert(album('1'));
		expect(saved.items).toHaveLength(1);
		expect(local.getItem(`${LIBRARY_SAVED_KEY}.account-a`)).toContain('"1"');
		await invalidateLibraryCache();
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

function accountServer(rows: Record<string, unknown>[], refuse?: { status: number; code: string }, session_binding?: string) {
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
			return json({ items: rows, session_binding });
		}
		if (init.method === 'PUT' || init.method === 'DELETE') {
			if (refuse) return json({ code: refuse.code, message: 'refused', retryable: false }, refuse.status);
			return json(init.method === 'DELETE' ? {} : { kind: path.split('/')[4], id: path.split('/')[5], title: 'Saved', subtitle: '', art_path: null, saved_at: 5, pinned_at: null });
		}
		return json({ items: rows, session_binding });
	});
	return { calls, down: () => (up = false), up: () => (up = true) };
}
const wire = (n: number, title: string, savedAt: number) => ({ kind: 'album', id: uuid(n), title, subtitle: 'Artist', art_path: null, saved_at: savedAt, pinned_at: null });

const MINE = `${'a'.repeat(42)}A`;
/** This tab has proved whose it is. */
function prove(context: string) {
	session.setItem(LIBRARY_AUTH_CONTEXT_KEY, context);
	session.setItem(LIBRARY_SESSION_BINDING_KEY, JSON.stringify([context, MINE]));
	local.setItem(LIBRARY_OWNER_KEY, `g1 ${MINE}`);
	local.setItem(AUTH_GENERATION_KEY, 'g1');
}

describe('saved items on the account', () => {
	it('keeps an existing album save on the original card and toggles the deluxe independently', async () => {
		const { albums } = parseArtist({
			artist: { mbid: uuid(4), name: 'Aurora' },
			albums: [
				{ mbid: uuid(1), release_mbid: uuid(2), title: 'Glass', original: true },
				{ mbid: uuid(1), release_mbid: uuid(3), title: 'Glass (Deluxe)' }
			]
		});
		const original = saveId(albums[0]!);
		const deluxe = saveId(albums[1]!);
		session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'editions');
		const server = accountServer([wire(1, 'Glass', 1)]);
		saved.reload();
		await vi.waitFor(() => expect(saved.has('album', uuid(1))).toBe(true));
		expect(saved.has('album', original)).toBe(true);
		expect(saved.has('album', deluxe)).toBe(false);
		expect(saved.toggle(album(deluxe))).toBe(true);
		expect(saved.toggle(album(original))).toBe(false);
		expect(saved.list('album').map(item => item.id)).toEqual([uuid(3)]);
		await vi.waitFor(() => expect(server.calls.filter(call => call.method !== 'GET').map(call => `${call.method} ${call.path}`)).toEqual([
			`PUT /v1/me/library/album/${uuid(3)}`, `DELETE /v1/me/library/album/${uuid(1)}`
		]));
	});

	it('keeps an existing pressing save on a lone original and unsaves both ids when double-saved', async () => {
		const { albums } = parseArtist({
			artist: { mbid: uuid(4), name: 'Aurora' },
			albums: [{ mbid: uuid(1), release_mbid: uuid(2), title: 'Glass', original: true }]
		});
		const lone = albums[0]!;
		session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'lone-original');
		const server = accountServer([wire(2, 'Glass', 1)]);
		saved.reload();
		await vi.waitFor(() => expect(saved.has('album', uuid(2))).toBe(true));
		expect(saveId(lone)).toBe(uuid(2));
		expect(saveIds(lone)).toEqual({ id: uuid(2), alias: uuid(1) });
		expect(saved.toggle({ ...album(uuid(2)), ...saveIds(lone) })).toBe(false);
		expect(saved.list('album')).toEqual([]);
		await vi.waitFor(() => expect(server.calls.filter(call => call.method !== 'GET').map(call => `${call.method} ${call.path}`)).toEqual([
			`DELETE /v1/me/library/album/${uuid(2)}`
		]));
	});

	it('shows the account copy and sends up only what this device alone held, once', async () => {
		prove('import');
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
		expect(imports[0]!.body).toMatchObject({ session_binding: MINE });
		expect(local.getItem(`${LIBRARY_SAVED_KEY}.import`)).toContain('Elsewhere');

		saved.sync();
		await new Promise((resolve) => setTimeout(resolve));
		expect(server.calls.filter((call) => call.method === 'POST')).toHaveLength(1);
	});

	it('treats playlists as legacy: never sent up, kept out of the list, and deleted from the account once dropped', async () => {
		prove('legacy');
		local.setItem(`${LIBRARY_SAVED_KEY}.legacy`, JSON.stringify([
			{ kind: 'playlist', id: uuid(7), title: 'Device mix', subtitle: 'Playlist', artPath: null, savedAt: 1, trackIds: ['t1'] },
			{ ...album(uuid(2)), savedAt: 2 }
		]));
		const server = accountServer([{ kind: 'playlist', id: uuid(8), title: 'Synced mix', subtitle: 'Playlist', art_path: null, saved_at: 4, pinned_at: null, track_ids: ['t2'] }, wire(3, 'Elsewhere', 11)], undefined, MINE);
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

	it('uploads nothing from a tab that cannot prove whose it is, and keeps it', async () => {
		session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'unproven');
		local.setItem(`${LIBRARY_SAVED_KEY}.unproven`, JSON.stringify([{ ...album(uuid(1)), savedAt: 1 }]));
		const server = accountServer([wire(2, 'Account copy', 10)]);
		saved.reload();
		await saved.settled();
		expect(server.calls.map(({ method }) => method)).toEqual(['GET']);
		expect([saved.items.map((item) => item.id), local.getItem(`${LIBRARY_SAVED_KEY}.unproven`)]).toEqual([[uuid(1)], expect.stringContaining(uuid(1))]);
	});

	it('keeps the device copy when the account cannot be read and reads it on the next sync', async () => {
		prove('retry');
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
	it('sends a save during the new listener’s first read once, outside the device import', async () => {
		prove('new-listener');
		const server = accountServer([], undefined, MINE);
		saved.reload();
		saved.toggle(album(uuid(1)));
		await vi.waitFor(() => expect(server.calls.some(({ method }) => method === 'PUT')).toBe(true));
		expect(server.calls.map(({ method }) => method)).toEqual(['GET', 'PUT']);
		expect(server.calls[1]?.path).toBe(`/v1/me/library/album/${uuid(1)}`);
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
	it('asks for a device scope only from the Library page, never on a plain sync', async () => {
		session.map.delete(LIBRARY_AUTH_CONTEXT_KEY);
		saved.reload();
		vi.mocked(ensureLibraryScope).mockClear();
		saved.sync();
		await settle();
		expect(ensureLibraryScope).not.toHaveBeenCalled();
	});
	it('hides what is stored after a sign-in with no result until it is known to be this account\'s', async () => {
		saved.upsert(album(uuid(1)));
		local.setItem(LIBRARY_OWNER_KEY, 'first binding');
		local.setItem(AUTH_GENERATION_KEY, 'second');
		vi.mocked(ensureLibraryScope).mockClear().mockRejectedValueOnce(new Error('offline'));
		saved.sync();
		expect(saved.items).toEqual([]);
		await vi.waitFor(() => expect(ensureLibraryScope).toHaveBeenCalledOnce());
		await settle();
		vi.mocked(ensureLibraryScope).mockImplementationOnce(async () => (local.setItem(LIBRARY_OWNER_KEY, 'second binding'), 'second'));
		saved.sync();
		await vi.waitFor(() => expect(saved.has('album', uuid(1))).toBe(true));
	});
	it.each(['another account', 'the same account'])('hides what is stored as soon as another tab sends a sign-in, and once that has ended shows it again only to %s', async (whose) => {
		local.setItem(`${LIBRARY_SAVED_KEY}.account-a`, JSON.stringify([{ ...album(uuid(1)), savedAt: 1 }]));
		local.setItem(AUTH_GENERATION_KEY, 'first');
		local.setItem(LIBRARY_OWNER_KEY, 'first binding');
		const tab = Object.assign(new EventTarget(), { sessionStorage: session, localStorage: local });
		let ends = () => {};
		const ended = new Promise<void>((resolve) => (ends = resolve));
		vi.stubGlobal('window', tab);
		vi.stubGlobal('navigator', { locks: { request: async (_: string, __: LockOptions, work: () => unknown) => (await ended, work()) } });
		vi.resetModules();
		const { saved: open } = await import('./saved.svelte.js'), { ensureLibraryScope: ask } = await import('./scope.js');
		expect(open.has('album', uuid(1))).toBe(true);
		vi.mocked(ask).mockClear().mockImplementation(async () => {
			if (whose === 'another account') session.map.delete(LIBRARY_AUTH_CONTEXT_KEY);
			local.setItem(LIBRARY_OWNER_KEY, `${local.getItem(AUTH_GENERATION_KEY)} binding`);
			return undefined;
		});
		local.setItem(AUTH_GENERATION_KEY, 'second');
		tab.dispatchEvent(Object.assign(new Event('storage'), { key: AUTH_GENERATION_KEY }));
		await settle();
		expect([open.items, vi.mocked(ask).mock.calls.length]).toEqual([[], 0]);
		ends();
		await vi.waitFor(() => expect(ask).toHaveBeenCalledOnce());
		await settle();
		expect(open.has('album', uuid(1))).toBe(whose === 'the same account');
	});
	it('sends a save made while it is in doubt whose the device copy is, once the same account turns out to be signed in', async () => {
		prove('account-a');
		const server = accountServer([wire(1, 'Account copy', 10)], undefined, MINE);
		saved.reload();
		await saved.settled();
		expect(saved.has('album', uuid(1))).toBe(true);

		// A sign-in that came to nothing: another generation, the same account.
		local.setItem(AUTH_GENERATION_KEY, 'g2');
		vi.mocked(ensureLibraryScope).mockImplementation(async () => (local.setItem(LIBRARY_OWNER_KEY, `g2 ${MINE}`), 'g2'));
		saved.upsert(album(uuid(2)));
		const sent = () => server.calls.filter(({ method }) => method !== 'GET').map(({ method, path }) => `${method} ${path.split('/').at(-1)}`);
		await vi.waitFor(() => expect(sent()).toEqual([`PUT ${uuid(2)}`]));
		await settle();
		expect(saved.list('album').map(({ id }) => id).sort()).toEqual([uuid(1), uuid(2)]);
		expect(sent()).toHaveLength(1);
		vi.mocked(ensureLibraryScope).mockImplementation(async () => undefined);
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
