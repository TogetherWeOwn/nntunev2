import { afterEach, beforeEach, expect, it, vi } from 'vitest';
vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: 'https://api.example.test' }));
const gotoMock = vi.hoisted(() => vi.fn(async () => {}));
vi.mock('$app/navigation', () => ({ goto: gotoMock }));
vi.mock('../auth-fence.js', () => {
	const owner = { generation: 'g', signal: new AbortController().signal, isCurrent: () => true, run: async (work: () => unknown) => work() };
	return {
		signInSettled: async () => {},
		captureAuthFence: async () => owner,
		subscribeAuthFenceInvalidation: () => {}
	};
});
const legacy = vi.hoisted(() => ({ list: [] as { id: string; title: string; trackIds: string[] }[], dropped: [] as string[][] }));
vi.mock('./saved.svelte.js', () => ({
	saved: { sync() {}, settled: async () => {}, get legacyPlaylists() { return legacy.list; }, dropLegacy: (ids: string[]) => void legacy.dropped.push(ids) }
}));

const MBID = (n: number) => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const row = (id: string, name: string, extra: object = {}) => ({
	id, name, description: '', is_public: false, folder_id: null, track_count: 0, cover_url: null, updated_at: 1, ...extra
});
const fetchMock = vi.fn();
const calls = () => fetchMock.mock.calls.map(([url, init]) => `${init.method} ${String(url).replace('https://api.example.test', '')}`);
const toasts = async () => (await import('../shell/toasts.js')).readToasts();
const bodyOf = (index: number) => JSON.parse(fetchMock.mock.calls[index]![1].body as string);

beforeEach(() => {
	vi.resetModules();
	fetchMock.mockReset();
	gotoMock.mockReset();
	legacy.list = [];
	legacy.dropped = [];
	vi.stubGlobal('fetch', fetchMock);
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

it('closes open playlist dialogs and refuses update/remove when no current listener owns the playlist', async () => {
	const store = await loaded([row('a', 'Private A')]);
	const { playlistDialogs } = await import('./playlist-dialogs.svelte.js');
	const { listener } = await import('../listener/index.svelte.js');

	playlistDialogs.edit('a');
	expect(playlistDialogs.request?.kind).toBe('edit');
	listener.reset();
	expect(playlistDialogs.request).toBeNull();

	expect(await store.update('a', { name: 'Renamed by B' })).toBe(false);
	expect(await store.remove('a')).toBe(false);
	expect(calls()).toEqual(['GET /v1/me/playlists']);
});

it('preserves folder dialog initial name with empty fallback and enforces owner checks', async () => {
	await loaded([], [{ id: 'f1', name: 'Road trips' }]);
	const { playlistDialogs } = await import('./playlist-dialogs.svelte.js');
	const { listener } = await import('../listener/index.svelte.js');
	const owner = listener.current;
	expect(owner).toBeTruthy();

	const submit = vi.fn();
	playlistDialogs.folder({ title: 'Create folder', label: 'Name', initial: 'New folder', owner, submit });
	expect(playlistDialogs.request).toMatchObject({ kind: 'folder', title: 'Create folder', label: 'Name', initial: 'New folder', owner });

	playlistDialogs.folder({ title: 'Rename folder', label: 'Name', initial: 'Road trips', owner, submit });
	expect(playlistDialogs.request).toMatchObject({ kind: 'folder', title: 'Rename folder', initial: 'Road trips', owner });

	playlistDialogs.folder({ title: 'Create folder', label: 'Name', owner, submit });
	expect(playlistDialogs.request).toMatchObject({ kind: 'folder', initial: '', owner });

	listener.reset();
	expect(playlistDialogs.request).toBeNull();

	playlistDialogs.folder({ title: 'Create folder', label: 'Name', initial: 'New folder', owner, submit });
	expect(playlistDialogs.request).toBeNull();
	expect(submit).not.toHaveBeenCalled();
});

it('createPlaylistAndOpen refuses a stale explicit owner and creates for a fresh top-level press', async () => {
	vi.stubGlobal('window', { location: { pathname: '/library' } });
	await loaded([row('a', 'A Secret Mix')]);
	const { createPlaylistAndOpen } = await import('./playlist-menu.js');
	const { listener } = await import('../listener/index.svelte.js');
	const staleOwner = listener.current;
	expect(staleOwner).toBeTruthy();

	listener.reset();
	await createPlaylistAndOpen(undefined, staleOwner);
	expect(calls()).toEqual(['GET /v1/me/playlists']);
	expect(gotoMock).not.toHaveBeenCalled();

	fetchMock
		.mockResolvedValueOnce(Response.json({ folders: [], playlists: [] }))
		.mockResolvedValueOnce(Response.json(row('b1', 'My playlist #1'), { status: 201 }));
	await createPlaylistAndOpen(undefined, null);
	expect(calls()).toEqual(['GET /v1/me/playlists', 'GET /v1/me/playlists', 'POST /v1/me/playlists']);
	expect(bodyOf(2)).toEqual({ name: 'My playlist #1' });
	expect(gotoMock).toHaveBeenCalledWith('/playlist/b1');
});
