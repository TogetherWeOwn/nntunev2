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
import { confirmSignIn, ensureLibraryScope } from './scope.js';

const owner = vi.hoisted(() => ({ generation: 'g', signal: new AbortController().signal, isCurrent: () => true, run: async <T,>(work: () => T) => work() }));
vi.mock('./scope.js', () => ({ ensureLibraryScope: vi.fn(async () => undefined), confirmSignIn: vi.fn<() => Promise<string | null | undefined>>(async () => undefined) }));
const signInCheck = vi.hoisted(() => ({ slow: false }));
vi.mock('../auth-fence.js', async (original) => ({
	...(await original<typeof import('../auth-fence.js')>()),
	observeAccountSession: () => ({
		prepare() {},
		capture: async () => signInCheck.slow ? undefined : owner,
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
		accountServer([]);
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
			const [, , , , kind, id, pin] = path.split('/');
			const row = { kind, id, title: 'Saved', subtitle: '', art_path: null, saved_at: 5, pinned_at: null };
			if (init.method === 'PUT' && !pin && !rows.some((entry) => entry.id === id)) rows.push({ ...row, ...body });
			return json(init.method === 'DELETE' ? {} : row);
		}
		return json({ items: rows, session_binding });
	});
	return { calls, down: () => (up = false), up: () => (up = true) };
}
const wire = (n: number, title: string, savedAt: number) => ({ kind: 'album' as const, id: uuid(n), title, subtitle: 'Artist', art_path: null, saved_at: savedAt, pinned_at: null });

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
	it('puts back what the account holds when every save of an item is refused', async () => {
		session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'refused-twice');
		accountServer([wire(1, 'Account copy', 10)]);
		saved.reload();
		await vi.waitFor(() => expect(saved.has('album', uuid(1))).toBe(true));
		const { calls } = accountServer([wire(1, 'Account copy', 10)], { status: 503, code: 'service_unavailable' });
		saved.toggle(album(uuid(1)));
		saved.toggle(album(uuid(1)));
		await vi.waitFor(() => expect(calls.filter(({ method }) => method !== 'GET')).toHaveLength(2));
		await settle();
		expect(saved.items).toMatchObject([{ id: uuid(1), title: 'Account copy', savedAt: 10 }]);
	});
	it('corrects an account read for the saves it overlapped, and trusts the next one', async () => {
		session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'overlap');
		const held = [wire(1, 'Account copy', 10), wire(2, 'Elsewhere', 5)];
		accountServer(held);
		saved.reload();
		await vi.waitFor(() => expect(saved.items).toHaveLength(2));
		const ids = (list: SavedItem[]) => list.map((item) => item.id);

		saved.toggle(album(uuid(1)));
		const during = await saved.accountItems(owner, Promise.resolve({ items: held }));
		expect(ids(during())).toEqual([uuid(2)]);
		saved.toggle(album(uuid(1)));
		expect(ids(during())).toEqual([uuid(1), uuid(2)]);
		expect(ids((await saved.accountItems({ ...owner }, Promise.resolve({ items: [] })))())).toEqual([]);
		await settle();
		await settle();
		expect(ids((await saved.accountItems(owner, Promise.resolve({ items: [] })))())).toEqual([]);
	});
	it('takes no account read that another sign-in answered', async () => {
		prove('answered-by');
		accountServer([], undefined, MINE);
		saved.reload();
		await saved.settled();
		const items = [wire(1, 'Theirs', 10)];
		await expect(saved.accountItems(owner, Promise.resolve({ items, signIn: `${'b'.repeat(42)}A` }))).rejects.toThrow('another sign-in');
		expect((await saved.accountItems(owner, Promise.resolve({ items, signIn: MINE })))()).toHaveLength(1);
	});
	it('gives its own list for a failed account read only to the sign-in that the server names', async () => {
		const stored = (context: string) => local.setItem(`${LIBRARY_SAVED_KEY}.${context}`, JSON.stringify([{ ...album(uuid(1)), savedAt: 1 }]));
		prove('outage');
		stored('outage');
		accountServer([]).down();
		saved.reload();
		expect(await saved.keptItems()).toBeUndefined();
		for (const named of [null, `${'b'.repeat(42)}A`]) {
			vi.mocked(confirmSignIn).mockResolvedValueOnce(named);
			expect((await saved.keptItems())!()).toEqual([]);
		}
		vi.mocked(confirmSignIn).mockResolvedValueOnce(MINE);
		const kept = (await saved.keptItems())!;
		expect(kept()).toHaveLength(1);
		saved.toggle(album(uuid(1)));
		expect(kept()).toEqual([]);
		saved.toggle(album(uuid(1)));
		expect(kept()).toHaveLength(1);
		prove('next');
		stored('next');
		saved.reload();
		expect(saved.items).toHaveLength(1);
		expect(kept()).toEqual([]);
	});
	it('sends a save during the new listener’s first read once, outside the device import', async () => {
		prove('new-listener');
		const server = accountServer([], undefined, MINE);
		saved.reload();
		saved.toggle(album(uuid(1)));
		await vi.waitFor(() => expect(server.calls.some(({ method }) => method === 'PUT')).toBe(true));
		expect(server.calls.filter(({ method }) => method !== 'GET').map(({ method }) => method)).toEqual(['PUT']);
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
			{ name: 'the same member', next: 'A', sent: ['PUT'], shown: [uuid(1)] },
			{ name: 'another member, who signed in from another tab', next: 'B', sent: [], shown: [uuid(2)] }
		])('a save left before the first library read is sent only for $name', async ({ name, next, sent, shown }) => {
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
			const rows: Record<string, unknown>[] = [];
			const server = accountServer(rows);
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

			if (next === 'B') rows.length = 0;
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
			accountServer([]);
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
	it('hides what is stored after a sign-in with no result until it is known to be this account\'s', async () => {
		prove('account-a');
		saved.upsert(album(uuid(1)));
		local.setItem(AUTH_GENERATION_KEY, 'second');
		vi.mocked(ensureLibraryScope).mockClear().mockRejectedValueOnce(new Error('offline'));
		saved.sync();
		expect(saved.items).toEqual([]);
		await vi.waitFor(() => expect(ensureLibraryScope).toHaveBeenCalledOnce());
		await settle();
		vi.mocked(ensureLibraryScope).mockImplementationOnce(async () => (local.setItem(LIBRARY_OWNER_KEY, `second ${MINE}`), 'second'));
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

describe('choices a page has not sent when it is left or another tab chooses', () => {
	type Page = typeof saved;
	type Tab = { session: ReturnType<typeof memoryStorage>; events: EventTarget };
	type Write = { method: string; path: string; body: { title?: string; pinned?: boolean } };

	/** An account that keeps what it is sent. `meet` decides what happens to the next requests, until it returns undefined. */
	function memberAccount(...held: number[]) {
		const rows = new Map(held.map((n) => [uuid(n), wire(n, `Album ${n}`, n) as Record<string, unknown>]));
		const sent: string[] = [];
		const state = { rows, sent, meet: undefined as ((write: Write, answer: () => Response) => Promise<Response> | undefined) | undefined };
		vi.stubGlobal('fetch', async (url: string, init: RequestInit = {}) => {
			const [, , , , kind = '', id = '', pin] = new URL(url, 'https://nntune.test').pathname.split('/');
			const method = init.method ?? 'GET', body = init.body ? JSON.parse(init.body as string) : {};
			const answer = () => {
				if (method === 'DELETE') rows.delete(id);
				if (method === 'PUT' && pin && rows.has(id)) rows.set(id, { ...rows.get(id), pinned_at: body.pinned ? 9 : null });
				if (method === 'PUT' && !pin) rows.set(id, { saved_at: 5, pinned_at: null, ...rows.get(id), kind, id, ...body });
				if (method === 'POST') for (const item of body.items) if (!rows.has(item.id)) rows.set(item.id, { pinned_at: null, ...item });
				if (method !== 'GET') sent.push(`${method}${pin ? ' pin' : ''}`);
				return new Response(JSON.stringify(id && method !== 'DELETE' ? rows.get(id) : { items: [...rows.values()] }), { headers: { 'content-type': 'application/json' } });
			};
			return state.meet?.({ method, path: id, body }, answer) ?? answer();
		});
		return state;
	}

	const newTab = (context?: string): Tab => {
		const tab = { session: memoryStorage(), events: new EventTarget() };
		if (context) tab.session.setItem(LIBRARY_AUTH_CONTEXT_KEY, context);
		return tab;
	};
	/** The next page of a tab: the tab's storage and a store that starts over. */
	async function load(tab: Tab): Promise<Page> {
		vi.resetModules();
		vi.doMock('./cache.js', async (original) => ({
			...(await original<typeof import('./cache.js')>()),
			browserStorage: (kind: 'local' | 'session') => (kind === 'local' ? local : tab.session)
		}));
		vi.stubGlobal('window', Object.assign(tab.events, { sessionStorage: tab.session, localStorage: local }));
		const page: Page = (await import('./saved.svelte.js')).saved;
		said.set(page, (await import('../shell/toasts.js')).readToasts);
		return page;
	}
	const said = new WeakMap<Page, typeof readToasts>();
	/** The heart. True when it saves. */
	function pressHeart(page: Page) {
		return page.toggle(one);
	}
	const never = () => new Promise<Response>(() => {});
	const quiet = async (page: Page) => {
		for (let n = 0; n < 5; n++) await settle();
		await page.settled();
	};
	const refusal = (status: number) => new Response(JSON.stringify({ code: 'unavailable', message: 'refused', retryable: true }), { status, headers: { 'content-type': 'application/json' } });
	/** The time a page may take to go is over. */
	const stayed = () => vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 60_000);
	const messages = (page: Page) => said.get(page)!().map((toast) => toast.message);
	const one = album(uuid(1));

	beforeEach(() => local.setItem(AUTH_GENERATION_KEY, 'A'));
	afterEach(() => {
		signInCheck.slow = false;
		vi.doUnmock('./cache.js');
		vi.restoreAllMocks();
	});

	it('retries a pending removal after another album exceeds storage quota', async () => {
		const account = memberAccount(1), tab = newTab('tab');
		const page = await load(tab);
		await page.settled();
		account.meet = never;
		expect(pressHeart(page)).toBe(false);
		await settle();

		const full = () => { throw new DOMException('Full', 'QuotaExceededError'); };
		const choices = vi.spyOn(local, 'setItem').mockImplementation(full);
		const owed = vi.spyOn(tab.session, 'setItem').mockImplementation(full);
		expect(page.toggle(album(uuid(2)))).toBe(true);
		await settle();
		choices.mockRestore();
		owed.mockRestore();

		account.meet = undefined;
		const next = await load(tab);
		await quiet(next);
		expect(account.sent).toEqual(['DELETE']);
		expect(account.rows.has(one.id)).toBe(false);
		expect(next.has('album', one.id)).toBe(false);
	});

	it.each([
		{ name: 'a save', held: [], change: (page: Page) => void pressHeart(page), pinned: [null] },
		{ name: 'a removal', held: [1], change: (page: Page) => void pressHeart(page), pinned: [] },
		{ name: 'a pin', held: [1], change: (page: Page) => page.pin('album', one.id, true), pinned: [9] },
		{ name: 'a save that was then pinned', held: [], change: (page: Page) => { pressHeart(page); page.pin('album', one.id, true); }, pinned: [9] },
		{ name: 'a save that was then removed', held: [], change: (page: Page) => { pressHeart(page); pressHeart(page); }, pinned: [] },
		{ name: 'a removal that was then saved again', held: [1], change: (page: Page) => { pressHeart(page); pressHeart(page); }, pinned: [null] }
	])('the next page sends $name, once', async ({ held, change, pinned }) => {
		const account = memberAccount(...held), tab = newTab('tab');
		const page = await load(tab);
		await page.settled();
		account.meet = never;
		change(page);
		await settle();

		account.meet = undefined;
		const next = await load(tab);
		await quiet(next);
		expect([...account.rows.values()].map((row) => row.pinned_at)).toEqual(pinned);
		expect(next.items.map((item) => item.pinnedAt ?? null)).toEqual(pinned);

		account.sent.length = 0;
		await quiet(await load(tab));
		expect(account.sent).toEqual([]);
	});

	it.each([
		{ name: 'a new tab', context: undefined, leaves: false },
		{ name: 'a new tab that is left at once', context: undefined, leaves: true },
		{ name: 'a tab that has not read the library', context: 'tab', leaves: false },
		{ name: 'a tab that is left before it has read the library', context: 'tab', leaves: true }
	])('an album that is already pinned stays pinned when it is saved again from $name', async ({ context, leaves }) => {
		const account = memberAccount(1), tab = newTab(context);
		account.rows.get(one.id)!.pinned_at = 7;
		vi.mocked(ensureLibraryScope).mockImplementation(async () => (tab.session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'tab'), undefined));
		const read = Promise.withResolvers<void>();
		account.meet = leaves ? never : (_, answer) => read.promise.then(answer);
		let page = await load(tab);
		expect(page.has('album', one.id)).toBe(false);
		pressHeart(page);
		await settle();
		account.meet = undefined;
		read.resolve();
		if (leaves) page = await load(tab);
		await vi.waitFor(() => expect(account.sent).toContain('PUT'));
		await quiet(page);
		vi.mocked(ensureLibraryScope).mockReset().mockResolvedValue(undefined);
		expect(account.rows.get(one.id)?.pinned_at).toBe(7);
	});

	it('the rest of the library shows after a save that did not wait for it', async () => {
		const account = memberAccount(2), read = Promise.withResolvers<void>();
		account.meet = (_, answer) => read.promise.then(answer);
		const page = await load(newTab('tab'));
		pressHeart(page);
		await settle();
		read.resolve();
		await quiet(page);
		expect([...account.rows.keys()].sort()).toEqual([one.id, uuid(2)]);
		expect(page.items.map((item) => item.id).sort()).toEqual([one.id, uuid(2)]);
	});

	it('an unpin is still sent by the next page', async () => {
		const account = memberAccount(1), tab = newTab('tab');
		account.rows.get(one.id)!.pinned_at = 7;
		const page = await load(tab);
		await page.settled();
		account.meet = never;
		page.pin('album', one.id, false);
		await settle();
		account.meet = undefined;
		await quiet(await load(tab));
		expect(account.rows.get(one.id)?.pinned_at).toBeNull();
	});

	it('the same save in two tabs is sent by the first when the second is closed before it could send its own', async () => {
		const account = memberAccount(), tab = newTab('tab'), read = Promise.withResolvers<void>();
		await (await load(tab)).settled();
		account.meet = (_, answer) => read.promise.then(answer);
		const page = await load(tab);
		pressHeart(page);
		await settle();
		account.meet = undefined;
		const second = await load(newTab('other tab'));
		await second.settled();
		account.meet = never;
		pressHeart(second);
		await settle();
		account.meet = undefined;
		read.resolve();
		await quiet(page);
		expect([...account.rows.keys()]).toEqual([one.id]);
		expect(page.has('album', one.id)).toBe(true);
	});

	it('the first save of a new tab is kept when the page is left before the tab knows its library', async () => {
		const account = memberAccount(), tab = newTab();
		vi.mocked(ensureLibraryScope).mockReturnValueOnce(new Promise(() => {}));
		pressHeart(await load(tab));
		await settle();
		expect(account.sent).toEqual([]);

		tab.session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'tab');
		const next = await load(tab);
		await quiet(next);
		expect([...account.rows.keys()]).toEqual([one.id]);
		expect(next.has('album', one.id)).toBe(true);
	});

	it.each([
		{ name: 'is sent all the same', status: 200 },
		{ name: 'is taken back with a notice when the account refuses it', status: 503 }
	])('a save of a page that was left $name when the next page never learns its library', async ({ status }) => {
		const account = memberAccount(), tab = newTab();
		vi.mocked(ensureLibraryScope).mockReturnValueOnce(new Promise(() => {}));
		pressHeart(await load(tab));
		await settle();
		if (status !== 200) account.meet = () => Promise.resolve(refusal(status));
		const next = await load(tab);
		await quiet(next);
		const kept = status === 200;
		expect([...account.rows.keys()]).toEqual(kept ? [one.id] : []);
		expect(next.has('album', one.id)).toBe(kept);
		expect(messages(next)).toHaveLength(kept ? 0 : 1);
		next.sync();
		await quiet(next);
		expect(account.sent).toEqual(kept ? ['PUT'] : []);
	});

	describe.each([
		{ older: 'save', later: 'removal', held: [] as number[] },
		{ older: 'removal', later: 'save', held: [1] }
	])('an older $older never undoes a later $later in another tab', ({ held }) => {
		const kept = held.length === 1;
		/** The other tab does what the first one meant, and then takes it back. */
		async function chooseElsewhere(account: ReturnType<typeof memberAccount>) {
			account.meet = undefined;
			const page = await load(newTab('other tab'));
			await page.settled();
			const press = async () => {
				const saves = pressHeart(page);
				await vi.waitFor(() => expect(account.sent.at(-1)).toBe(saves ? 'PUT' : 'DELETE'));
				await quiet(page);
			};
			account.sent.length = 0;
			if (page.has('album', one.id) === kept) await press();
			await press();
			expect([...account.rows.keys()]).toEqual(kept ? [one.id] : []);
			account.sent.length = 0;
		}
		const agrees = (account: ReturnType<typeof memberAccount>, page: Page) => {
			expect([...account.rows.keys()]).toEqual(kept ? [one.id] : []);
			expect(page.has('album', one.id)).toBe(kept);
		};

		it.each([{ name: 'before', read: false }, { name: 'after', read: true }])('when the first tab was left $name its first library read', async ({ read }) => {
			const account = memberAccount(...held), tab = newTab('tab');
			let page = await load(tab);
			await page.settled();
			if (!read) {
				account.meet = never;
				tab.session.map.delete('nntune.library.saved-imported.v1.nntune.library.saved.v1.tab');
				page = await load(tab);
			}
			account.meet = never;
			pressHeart(page);
			await settle();
			await chooseElsewhere(account);

			const next = await load(tab);
			await quiet(next);
			agrees(account, next);
			// What was sent may still have arrived last, so the later choice goes again.
			expect(account.sent).toEqual(read ? [kept ? 'PUT' : 'DELETE'] : []);
		});

		it('when it still waits in an open page', async () => {
			const account = memberAccount(...held), tab = newTab('tab');
			await (await load(tab)).settled();
			const read = Promise.withResolvers<void>();
			account.meet = (_, answer) => read.promise.then(answer);
			const page = await load(tab);
			pressHeart(page);
			await settle();
			await chooseElsewhere(account);

			read.resolve();
			await quiet(page);
			agrees(account, page);
			expect(account.sent).toEqual([]);
		});

		it.each([{ name: 'stays', leaves: false }, { name: 'is left while it repeats the later one', leaves: true }])('when the account handles it last and its page $name', async ({ leaves }) => {
			const account = memberAccount(...held), tab = newTab('tab');
			let page = await load(tab);
			await page.settled();
			const slow = Promise.withResolvers<void>();
			account.meet = (_, answer) => slow.promise.then(answer);
			pressHeart(page);
			await settle();
			await chooseElsewhere(account);

			if (leaves) account.meet = never;
			slow.resolve();
			await settle();
			await settle();
			if (leaves) {
				expect([...account.rows.keys()]).toEqual(kept ? [] : [one.id]);
				account.meet = undefined;
				page = await load(tab);
			}
			await quiet(page);
			agrees(account, page);
		});

		const unclear = {
			'its page is left': never,
			'its page is told 503': async () => refusal(503),
			'its connection breaks': () => Promise.reject(new TypeError('Failed to fetch'))
		};
		it.each(Object.entries(unclear))('when the account handles it last and %s', async (how, reply) => {
			const account = memberAccount(...held), tab = newTab('tab');
			let page = await load(tab);
			await page.settled();
			const slow = Promise.withResolvers<void>();
			account.meet = ({ method }, answer) => (method === 'GET' ? undefined : slow.promise.then(() => (answer(), reply())));
			pressHeart(page);
			await settle();
			await chooseElsewhere(account);
			slow.resolve();
			await settle();
			expect([...account.rows.keys()]).toEqual(how.includes('left') || how.includes('breaks') ? (kept ? [] : [one.id]) : kept ? [one.id] : []);
			if (how.includes('left')) page = await load(tab);
			await new Promise((resolve) => setTimeout(resolve, 300));
			await quiet(page);
			agrees(account, page);
			expect(messages(page)).toEqual([]);
		});

		it('when the account handles it last and the network stays away for a while', async () => {
			const account = memberAccount(...held), tab = newTab('tab'), slow = Promise.withResolvers<void>();
			const page = await load(tab);
			await page.settled();
			const gone = () => Promise.reject(new TypeError('Failed to fetch'));
			account.meet = (_, answer) => slow.promise.then(() => (answer(), gone()));
			pressHeart(page);
			await settle();
			await chooseElsewhere(account);
			account.meet = gone;
			slow.resolve();
			await vi.waitFor(() => expect(page.has('album', one.id)).toBe(kept), 3000);
			expect(messages(page)).toEqual([]);

			account.meet = undefined;
			tab.events.dispatchEvent(new Event('online'));
			await quiet(page);
			agrees(account, page);
		});
	});

	it('nothing is said when the newest removal lands between the two requests of a repeated save', async () => {
		const account = memberAccount(1), tab = newTab('tab'), slow = Promise.withResolvers<void>(), pin = Promise.withResolvers<void>();
		const page = await load(tab);
		await page.settled();
		account.meet = (_, answer) => slow.promise.then(answer);
		pressHeart(page);
		await settle();
		account.meet = undefined;
		const second = await load(newTab('other tab'));
		await second.settled();
		second.pin('album', one.id, true);
		await quiet(second);

		let asked = false;
		account.meet = ({ method, body }, answer) => {
			if (method !== 'PUT' || body.pinned === undefined) return;
			asked = true;
			return pin.promise.then(() => (account.rows.has(one.id) ? answer() : refusal(404)));
		};
		slow.resolve();
		await vi.waitFor(() => expect(asked).toBe(true));
		pressHeart(second);
		await quiet(second);
		pin.resolve();
		await quiet(page);
		expect([...account.rows.keys()]).toEqual([]);
		expect(page.has('album', one.id)).toBe(false);
		expect(messages(page)).toEqual([]);
	});

	describe('a request that got no answer', () => {
		const lost = () => Promise.reject(new TypeError('Failed to fetch'));
		const waited = () => new Promise((resolve) => setTimeout(resolve, 600));
		async function pressed(meet: () => Promise<Response> | undefined, event?: string) {
			const account = memberAccount(), tab = newTab('tab');
			const page = await load(tab);
			await page.settled();
			account.meet = ({ method }) => (method === 'GET' ? undefined : meet());
			pressHeart(page);
			if (event) tab.events.dispatchEvent(new Event(event));
			await waited();
			return { account, tab, page };
		}

		it('is sent once more', async () => {
			let calls = 0;
			const { account, page } = await pressed(() => (calls++ ? undefined : lost()));
			expect([...account.rows.keys()]).toEqual([one.id]);
			expect(page.has('album', one.id)).toBe(true);
			expect(messages(page)).toEqual([]);
		});

		it.each([{ times: 'once', kept: true }, { times: 'twice', kept: false }])('because the sign-in check was too slow $times is sent again once', async ({ kept }) => {
			signInCheck.slow = true;
			const account = memberAccount(), page = await load(newTab('tab'));
			page.upsert(one);
			await quiet(page);
			signInCheck.slow = !kept;
			await waited();
			expect([...account.rows.keys()]).toEqual(kept ? [one.id] : []);
			expect(page.has('album', one.id)).toBe(kept);
			expect(messages(page)).toHaveLength(kept ? 0 : 1);
		});

		it.each([undefined, 'beforeunload'])('twice is taken back with a notice while the page stays (after %s)', async (event) => {
			const { account, tab, page } = await pressed(lost, event);
			if (event) {
				expect(messages(page)).toEqual([]);
				stayed();
				await waited();
			}
			expect(page.has('album', one.id)).toBe(false);
			expect(messages(page)).toEqual(['Could not update your library. Try again.']);
			account.meet = undefined;
			await quiet(await load(tab));
			expect(account.sent).toEqual([]);
		});

		it.each([
			{ name: 'the page goes in time', event: 'beforeunload', takenBack: false },
			{ name: 'the page goes long after it said so', event: 'beforeunload', takenBack: true },
			{ name: 'the page goes without saying so, as on an iPhone', event: undefined, takenBack: false }
		])('and none after it, is left to the next page when $name', async ({ event, takenBack }) => {
			const { account, tab, page } = await pressed(lost, event);
			if (takenBack) stayed();
			await waited();
			expect(page.has('album', one.id)).toBe(!!event && !takenBack);
			tab.events.dispatchEvent(new Event('pagehide'));
			await waited();
			account.meet = undefined;
			const next = await load(tab);
			await quiet(next);
			expect([...account.rows.keys()]).toEqual([one.id]);
			expect(next.has('album', one.id)).toBe(true);
			expect(messages(next)).toEqual([]);
		});

		it('twice, and then a newer choice as well: the next page sends the newer one', async () => {
			const account = memberAccount(1), tab = newTab('tab'), page = await load(tab);
			await page.settled();
			account.meet = ({ method }) => (method === 'GET' ? undefined : lost());
			pressHeart(page);
			await waited();
			page.pin('album', one.id, true);
			await waited();
			expect(messages(page)).toHaveLength(2);
			tab.events.dispatchEvent(new Event('pagehide'));
			account.meet = undefined;
			await quiet(await load(tab));
			expect(account.rows.get(one.id)?.pinned_at).toBe(9);
		});

		it.each([
			{ name: 'the page is left later', then: (tab: Tab) => void tab.events.dispatchEvent(new Event('beforeunload')) },
			{ name: 'an iPhone page goes away a minute later', then: () => void stayed() },
			{ name: 'the member chose again', then: async (_: Tab, page: Page) => { pressHeart(page); await quiet(page); pressHeart(page); await quiet(page); } }
		])('and was taken back stays that way when $name', async ({ then }) => {
			const { account, tab, page } = await pressed(lost);
			expect(messages(page)).toHaveLength(1);
			account.meet = undefined;
			await then(tab, page);
			account.sent.length = 0;
			tab.events.dispatchEvent(new Event('pagehide'));
			await quiet(await load(tab));
			expect(account.sent).toEqual([]);
			expect([...account.rows.keys()]).toEqual([]);
		});

		it('is left to the next page when the page goes away', async () => {
			const { account, tab, page } = await pressed(lost, 'pagehide');
			expect(messages(page)).toEqual([]);
			account.meet = undefined;
			await quiet(await load(tab));
			expect([...account.rows.keys()]).toEqual([one.id]);
		});

		it('is sent when the browser brings the page back', async () => {
			const { account, tab, page } = await pressed(lost, 'pagehide');
			account.meet = undefined;
			tab.events.dispatchEvent(new Event('pageshow'));
			await quiet(page);
			expect([...account.rows.keys()]).toEqual([one.id]);
			expect(page.has('album', one.id)).toBe(true);
		});
	});

	it('a removal is kept when the account refuses the pin before it and the page is then left', async () => {
		const account = memberAccount(1), tab = newTab('tab');
		await quiet(await load(tab));
		const read = Promise.withResolvers<void>();
		account.meet = ({ method }, answer) => (method === 'GET' ? read.promise.then(answer) : undefined);
		const page = await load(tab);
		page.pin('album', one.id, true);
		pressHeart(page);
		account.meet = ({ method, body }) => (body.pinned ? Promise.resolve(refusal(503)) : method === 'DELETE' ? never() : undefined);
		read.resolve();
		await vi.waitFor(() => expect(messages(page)).toHaveLength(1));
		await settle();
		account.meet = undefined;
		tab.events.dispatchEvent(new Event('pagehide'));
		const next = await load(tab);
		await quiet(next);
		expect(next.has('album', one.id)).toBe(false);
		expect([...account.rows.keys()]).toEqual([]);
	});

	it('loads on an http address, where browsers have no crypto.randomUUID', async () => {
		vi.stubGlobal('crypto', { subtle: crypto.subtle });
		await expect(load(newTab('tab'))).resolves.toBeTruthy();
	});

	it.each([true, false])('a refusal that arrives while the page is being left is told once, on the page the member sees (left: %s)', async (goes) => {
		const account = memberAccount(), tab = newTab('tab');
		const page = await load(tab);
		await page.settled();
		account.meet = ({ method }) => (method === 'GET' ? undefined : Promise.resolve(refusal(503)));
		tab.events.dispatchEvent(new Event('beforeunload'));
		pressHeart(page);
		await quiet(page);
		expect(messages(page)).toEqual([]);
		if (goes) tab.events.dispatchEvent(new Event('pagehide'));
		else stayed();
		await new Promise((resolve) => setTimeout(resolve, 300));
		expect(messages(page)).toHaveLength(goes ? 0 : 1);
		if (!goes) return expect(page.has('album', one.id)).toBe(false);
		const next = await load(tab);
		await quiet(next);
		expect(next.has('album', one.id)).toBe(false);
		expect(messages(next)).toEqual(['Could not update your library. Try again.']);
	});

	it.each([
		{ name: 'save', held: [] as number[] },
		{ name: 'removal', held: [1] }
	])('a $name the account refuses from the next page is taken back with a notice, once', async ({ held }) => {
		const account = memberAccount(...held), tab = newTab('tab');
		const page = await load(tab);
		await page.settled();
		account.meet = never;
		pressHeart(page);
		await settle();

		const refused = async () => new Response(JSON.stringify({ code: 'conflict', message: 'refused', retryable: false }), { status: 409, headers: { 'content-type': 'application/json' } });
		account.meet = ({ method }) => (method === 'GET' ? undefined : refused());
		const next = await load(tab);
		await quiet(next);
		expect(next.has('album', one.id)).toBe(held.length === 1);
		expect(messages(next)).toEqual(['Could not update your library. Try again.']);
		account.meet = undefined;
		await quiet(await load(tab));
		expect(account.sent).toEqual([]);
	});

	it('another member never receives them', async () => {
		const account = memberAccount(), tab = newTab('tab');
		const page = await load(tab);
		await page.settled();
		account.meet = never;
		pressHeart(page);
		await settle();
		local.setItem(AUTH_GENERATION_KEY, 'B');
		account.meet = undefined;
		const next = await load(tab);
		await quiet(next);
		expect(account.sent).toEqual([]);
		expect(next.items).toEqual([]);
	});
});
