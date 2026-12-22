import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { AUTH_GENERATION_KEY } from '../auth-fence.js';
import type { memberPlaylists } from './member-playlists.svelte.js';
vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: 'https://api.example.test' }));
const legacy = vi.hoisted(() => ({ list: [] as { id: string; title: string; trackIds: string[] }[], dropped: [] as string[][], settled: Promise.resolve() }));
vi.mock('./saved.svelte.js', () => ({
	saved: { sync() {}, settled: () => legacy.settled, get legacyPlaylists() { return legacy.list; }, dropLegacy: (ids: string[]) => void legacy.dropped.push(ids) }
}));

const MBID = (n: number) => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const row = (id: string, name: string, extra: object = {}) => ({
	id, name, description: '', is_public: false, folder_id: null, track_count: 0, cover_url: null, updated_at: 1, ...extra
});
const fetchMock = vi.fn();
const calls = () => fetchMock.mock.calls.map(([url, init]) => `${init.method} ${String(url).replace('https://api.example.test', '')}`);
const toasts = async () => (await import('../shell/toasts.js')).readToasts();
const bodyOf = (index: number) => JSON.parse(fetchMock.mock.calls[index]![1].body as string);

const turn = () => new Promise((resolve) => setTimeout(resolve));
let switchAccount: (heard?: boolean) => void;

beforeEach(() => {
	vi.resetModules();
	fetchMock.mockReset();
	legacy.list = [];
	legacy.dropped = [];
	legacy.settled = Promise.resolve();
	vi.stubGlobal('fetch', fetchMock);
	let generation = 'first';
	const tab = Object.assign(new EventTarget(), { localStorage: { getItem: (key: string) => (key === AUTH_GENERATION_KEY ? generation : null) } });
	vi.stubGlobal('window', tab);
	vi.stubGlobal('caches', { keys: async () => [] });
	vi.stubGlobal('navigator', { locks: { request: async (name: string, _: LockOptions, work: LockGrantedCallback<unknown>) => work({ name, mode: 'shared' }) } });
	switchAccount = (heard = true) => {
		generation = 'second';
		if (heard) tab.dispatchEvent(Object.assign(new Event('storage'), { key: AUTH_GENERATION_KEY }));
	};
});
afterEach(() => vi.unstubAllGlobals());

const loaded = async (playlists: object[] = [], folders: object[] = []) => {
	fetchMock.mockResolvedValueOnce(Response.json({ folders, playlists }));
	const { memberPlaylists } = await import('./member-playlists.svelte.js');
	await memberPlaylists.load();
	return memberPlaylists;
};

it('reads the list once and numbers a new playlist after the ones the member has', async () => {
	const store = await loaded([row('a', 'My playlist #2'), row('b', 'Road')]);
	await store.load();
	expect(calls()).toEqual(['GET /v1/me/playlists']);
	fetchMock.mockResolvedValueOnce(Response.json(row('c', 'My playlist #3'), { status: 201 }));
	expect((await store.create())?.id).toBe('c');
	expect(bodyOf(1)).toEqual({ name: 'My playlist #3' });
	expect(store.playlists.map(({ id }) => id)).toContain('c');
});

it('shows a change at once and reads the list again when the server refuses it', async () => {
	const store = await loaded([row('a', 'Old name')]);
	fetchMock.mockImplementationOnce(async () => {
		expect(store.get('a')?.name).toBe('New name');
		return Response.json({ code: 'validation_failed', message: 'no' }, { status: 422, headers: { 'x-request-id': '0123456789abcdef' } });
	}).mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('a', 'Old name')] }));
	expect(await store.update('a', { name: ' New name ' })).toBe(false);
	expect(bodyOf(1)).toEqual({ name: 'New name' });
	expect(store.get('a')?.name).toBe('Old name');
	expect((await toasts())[0]).toMatchObject({ message: 'We couldn’t save that change.', requestId: '0123456789abcdef' });
});

it('adds a song once and says when it is already there', async () => {
	const store = await loaded([row('a', 'Mix', { track_count: 1 })]);
	fetchMock.mockResolvedValueOnce(Response.json({ id: 'a', name: 'Mix', is_public: false, track_mbids: [MBID(1)] }));
	await store.read('a');
	expect(store.tracksOf('a')).toEqual([MBID(1)]);
	expect(await store.add('a', [MBID(1), 'not-a-recording'])).toBe(true);
	expect((await toasts()).at(-1)?.message).toBe('Already in Mix');
	fetchMock.mockResolvedValueOnce(new Response(null, { status: 204 })).mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('a', 'Mix', { track_count: 2 })] }));
	await store.add('a', [MBID(1), MBID(2)]);
	expect(bodyOf(2)).toEqual({ track_mbids: [MBID(2)] });
	expect(store.tracksOf('a')).toEqual([MBID(1), MBID(2)]);
	expect(store.holds('a', MBID(2))).toBe(true);
});

it('sends writes to one playlist one after another', async () => {
	const store = await loaded([row('a', 'Mix')]);
	fetchMock.mockResolvedValueOnce(Response.json({ id: 'a', name: 'Mix', is_public: false, track_mbids: [MBID(1), MBID(2)] }));
	await store.read('a');
	let release = () => {};
	fetchMock.mockImplementationOnce(() => new Promise((resolve) => { release = () => resolve(new Response(null, { status: 204 })); }))
		.mockResolvedValueOnce(new Response(null, { status: 204 }));
	const removed = store.removeTrack('a', MBID(1));
	const order = store.reorderTracks('a', [MBID(2)]);
	await new Promise((resolve) => setTimeout(resolve));
	expect(calls().slice(2)).toEqual([`DELETE /v1/me/playlists/a/tracks/${MBID(1)}`]);
	release();
	await Promise.all([removed, order]);
	expect(calls().slice(2)).toEqual([`DELETE /v1/me/playlists/a/tracks/${MBID(1)}`, 'PUT /v1/me/playlists/a/tracks/order']);
});

it('reads a playlist again after the edits queued behind a failed one, not before', async () => {
	const store = await loaded([row('a', 'Mix')]);
	let songs = [MBID(1), MBID(2), MBID(3)], release = () => {};
	fetchMock.mockImplementation(async (url: string, { method }: RequestInit) => {
		if (method === 'POST') return new Response(null, { status: 503 });
		if (method === 'GET') return Response.json(url.endsWith('/a') ? { ...row('a', 'Mix'), track_mbids: songs } : { folders: [], playlists: [row('a', 'Mix')] });
		await new Promise<void>((resolve) => (release = resolve));
		songs = songs.filter((id) => !url.endsWith(id));
		return new Response(null, { status: 204 });
	});
	await store.read('a');
	const edits = [store.add('a', [MBID(4)]), store.removeTrack('a', MBID(2))];
	await vi.waitFor(() => expect(store.tracksOf('a')).toBeUndefined());
	const reading = store.read('a');
	await new Promise((resolve) => setTimeout(resolve));
	release();
	await reading;
	expect(await Promise.all(edits)).toEqual([false, true]);
	expect(store.tracksOf('a')).toEqual([MBID(1), MBID(3)]);
});

it('keeps a deleted playlist off the list when an older read of the list arrives late', async () => {
	const store = await loaded([row('a', 'Mix'), row('b', 'Road')]);
	let playlists = [row('a', 'Mix'), row('b', 'Road')], arrive = () => {};
	fetchMock.mockImplementation(async (url: string, { method }: RequestInit) => {
		if (method === 'DELETE') playlists = playlists.filter(({ id }) => !url.endsWith(`/${id}`));
		if (method !== 'GET') return new Response(null, { status: 204 });
		const reply = Response.json({ folders: [], playlists });
		await new Promise<void>((resolve) => (arrive = resolve));
		return reply;
	});
	await store.add('a', [MBID(1)]);
	await vi.waitFor(() => expect(calls().at(-1)).toBe('GET /v1/me/playlists'));
	expect(await store.remove('b')).toBe(true);
	for (let turn = 0; turn < 3; turn++) {
		arrive();
		await new Promise((resolve) => setTimeout(resolve));
	}
	expect(store.playlists.map(({ id }) => id)).toEqual(['a']);
});

it('shows a playlist the server made when only its reply was lost', async () => {
	const store = await loaded();
	fetchMock.mockRejectedValueOnce(new TypeError('Failed to fetch')).mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('a', 'My playlist #1')] }));
	expect(await store.create()).toBeUndefined();
	expect(store.playlists.map(({ name }) => name)).toEqual(['My playlist #1']);
});

it('moves device-local playlists to the account once the list has loaded, and drops them only after it says yes', async () => {
	legacy.list = [{ id: 'local-1', title: 'Old mix', trackIds: [MBID(1), MBID(1), 'queue-id'] }];
	fetchMock.mockResolvedValueOnce(Response.json({ folders: [], playlists: [] })).mockResolvedValueOnce(new Response(null, { status: 500 }));
	const { memberPlaylists } = await import('./member-playlists.svelte.js');
	await memberPlaylists.load();
	await vi.waitFor(() => expect(calls()).toHaveLength(2));
	expect(bodyOf(1)).toEqual({ playlists: [{ local_id: 'local-1', name: 'Old mix', track_mbids: [MBID(1)] }] });
	await new Promise((resolve) => setTimeout(resolve));
	expect(legacy.dropped).toEqual([]);
});

it('drops the device-local playlists after the account confirms them', async () => {
	legacy.list = [{ id: 'local-1', title: 'Old mix', trackIds: [] }];
	fetchMock.mockResolvedValueOnce(Response.json({ folders: [], playlists: [] }))
		.mockResolvedValueOnce(new Response(null, { status: 204 }))
		.mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('p', 'Old mix')] }));
	const { memberPlaylists } = await import('./member-playlists.svelte.js');
	await memberPlaylists.load();
	await vi.waitFor(() => expect(legacy.dropped).toEqual([['local-1']]));
	await vi.waitFor(() => expect(memberPlaylists.playlists.map(({ name }) => name)).toEqual(['Old mix']));
});

it('makes a playlist from liked songs in one call, naming it after the ones already taken', async () => {
	const store = await loaded([row('a', 'Liked Songs'), row('b', 'Liked Songs 2')]);
	expect(store.freeName('Liked Songs')).toBe('Liked Songs 3');
	fetchMock.mockResolvedValueOnce(Response.json(row('c', 'Liked Songs 3'), { status: 201 }));
	await store.create({ name: store.freeName('Liked Songs'), tracks: [MBID(2), MBID(1)] });
	expect(bodyOf(1)).toEqual({ name: 'Liked Songs 3', track_mbids: [MBID(2), MBID(1)] });
	expect(calls()).toEqual(['GET /v1/me/playlists', 'POST /v1/me/playlists']);
});

const lost = async () => { throw new TypeError('Failed to fetch'); };
const hanging = () => new Promise<Response>(() => {});
it.each<[string, (() => Promise<Response>)[], (store: typeof memberPlaylists) => Promise<unknown>]>([
	['a new playlist', [hanging], (store) => store.create()],
	['a new folder', [hanging], (store) => store.createFolder('Folder')],
	['a copy queued behind another edit', [hanging], (store) => Promise.all([store.update('a', { name: 'Mix 2' }), store.duplicate('a')])],
	['a lost edit that waits for another one to finish', [lost, hanging], (store) => Promise.all([store.create(), store.update('a', { name: 'Mix 2' })])]
])('stops recovering %s when another account signs in', async (_, replies, edit) => {
	const store = await loaded([row('a', 'Mix')]);
	for (const reply of replies) fetchMock.mockImplementationOnce(reply);
	const edited = edit(store);
	await turn();
	expect(calls()).toHaveLength(1 + replies.length);
	const said = (await toasts()).length;
	fetchMock.mockImplementation(async () => Response.json({ folders: [], playlists: [row('b', 'Theirs')] }));
	switchAccount();
	await edited;
	await turn();
	expect(calls()).toHaveLength(1 + replies.length);
	expect(await toasts()).toHaveLength(said);
	expect(store).toMatchObject({ status: 'idle', playlists: [], folders: [] });
	await store.load();
	expect(store.playlists.map(({ name }) => name)).toEqual(['Theirs']);
});

it.each<[string, boolean]>([
	['before its session is ready', true],
	['first and this tab has not heard of it', false]
])('sends nothing for an edit when another account signs in %s', async (_, heard) => {
	const store = await loaded([row('a', 'Mix')]);
	if (!heard) switchAccount(false);
	const made = store.create({ name: 'Liked Songs', tracks: [MBID(1)] });
	if (heard) switchAccount();
	expect(await made).toBeUndefined();
	expect(calls()).toEqual(['GET /v1/me/playlists']);
	expect(await toasts()).toEqual([]);
});

it.each<[string, () => Promise<Response>, (store: typeof memberPlaylists) => Promise<unknown>]>([
	['fails', lost, (store) => store.create()],
	['succeeds', async () => new Response(null, { status: 204 }), (store) => store.deleteFolder('f')]
])('reads nothing when an edit %s before this tab hears of the new account', async (_, reply, edit) => {
	const store = await loaded([row('a', 'Mix')], [{ id: 'f', name: 'Folder' }]);
	fetchMock.mockImplementationOnce(() => {
		switchAccount(false);
		return reply();
	});
	await edit(store);
	expect(calls()).toHaveLength(2);
	expect(await toasts()).toEqual([]);
	expect(store.status).toBe('idle');
});

it('keeps one account’s device-local playlists out of the next account', async () => {
	legacy.list = [{ id: 'local-1', title: 'Old mix', trackIds: [MBID(1)] }];
	let settle = () => {};
	legacy.settled = new Promise((resolve) => (settle = resolve));
	await loaded();
	switchAccount();
	settle();
	await turn();
	expect(calls()).toEqual(['GET /v1/me/playlists']);
	expect(legacy.dropped).toEqual([]);
});
