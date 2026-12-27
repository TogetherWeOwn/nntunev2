import { afterEach, beforeEach, expect, it, vi } from 'vitest';
vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: 'https://api.example.test' }));
vi.mock('../auth-fence.js', () => ({
	observeAccountSession: () => {
		const owner = { generation: 'g', signal: new AbortController().signal, isCurrent: () => true, run: async (work: () => unknown) => work() };
		return { prepare() {}, capture: async () => owner, dispose() {} };
	}
}));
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

it.each(['create', 'duplicate', 'createFolder'] as const)('keeps %s visible when the initial list arrives after the save', async (operation) => {
	let release!: (response: Response) => void;
	fetchMock.mockImplementationOnce(() => new Promise<Response>((resolve) => { release = resolve; }));
	const { memberPlaylists: store } = await import('./member-playlists.svelte.js');
	const loading = store.load();
	await vi.waitFor(() => expect(calls()).toEqual(['GET /v1/me/playlists']));
	const created = operation === 'createFolder' ? { id: 'new', name: 'New folder' } : row('new', 'New playlist');
	fetchMock.mockResolvedValueOnce(Response.json(created, { status: 201 }));
	const result = operation === 'createFolder' ? await store.createFolder('New folder')
		: operation === 'duplicate' ? await store.duplicate('existing') : await store.create({ name: 'New playlist' });
	expect(result).toEqual(created);
	const visible = () => operation === 'createFolder' ? store.folders : store.playlists;
	expect(visible()).toContainEqual(created);
	release(Response.json({ playlists: [row('existing', 'Existing playlist')], folders: [{ id: 'existing-folder', name: 'Existing folder' }] }));
	await loading;
	expect(store.status).toBe('ready');
	expect(visible()).toContainEqual(created);
	expect(store.playlists).toContainEqual(row('existing', 'Existing playlist'));
	expect(store.folders).toContainEqual({ id: 'existing-folder', name: 'Existing folder' });
	expect(calls()).toHaveLength(2);
});

it.each([{ name: 'New name' }, { folder_id: 'folder' }])('confirms a stored patch after a lost reply: %j', async (patch) => {
	const store = await loaded([row('a', 'Old name')]);
	fetchMock.mockRejectedValueOnce(new TypeError('Lost reply'))
		.mockResolvedValueOnce(Response.json(row('a', 'New name', { ...patch, track_mbids: [] })))
		.mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('a', 'New name', patch)] }));
	expect(await store.update('a', patch)).toBe(true);
	expect(await toasts()).toEqual([]);
});

it('confirms a removed song after a lost reply', async () => {
	const store = await loaded([row('a', 'Mix')]);
	fetchMock.mockRejectedValueOnce(new TypeError('Lost reply'))
		.mockResolvedValueOnce(Response.json(row('a', 'Mix', { track_mbids: [MBID(2)] })))
		.mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
	expect(await store.removeTrack('a', MBID(1))).toBe(true);
	expect(store.tracksOf('a')).toEqual([MBID(2)]);
	expect(await toasts()).toEqual([]);
});

it.each(['patch', 'remove', 'cover', 'duplicate'])('reports uncertainty without retrying an ambiguous %s', async (edit) => {
	const store = await loaded([row('a', 'Mix')]);
	fetchMock.mockRejectedValueOnce(new TypeError('Lost reply'));
	if (edit === 'patch' || edit === 'remove') fetchMock.mockRejectedValueOnce(new TypeError('Read unavailable'));
	fetchMock.mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
	if (edit === 'patch') expect(await store.update('a', { name: 'New' })).toBe(false);
	if (edit === 'remove') expect(await store.removeTrack('a', MBID(1))).toBe(false);
	if (edit === 'cover') expect(await store.setCover('a', new Blob(['cover']))).toBe(false);
	if (edit === 'duplicate') expect(await store.duplicate('a')).toBeUndefined();
	expect((await toasts()).at(-1)?.message).toContain('We couldn’t confirm whether');
	expect(calls().filter((call) => !call.startsWith('GET '))).toHaveLength(1);
});

it('shows the failure message and reference when a server error is confirmed unsaved', async () => {
	const store = await loaded([row('a', 'Mix')]);
	fetchMock.mockResolvedValueOnce(Response.json({ code: 'internal', message: 'Boom', retryable: true }, { status: 500, headers: { 'x-request-id': '0123456789abcdef' } }))
		.mockResolvedValueOnce(Response.json(row('a', 'Mix', { is_public: false, track_mbids: [] })))
		.mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('a', 'Mix', { is_public: false })] }));
	expect(await store.update('a', { is_public: true })).toBe(false);
	expect((await toasts()).at(-1)?.message).toBe('We couldn’t save that change.');
});

it.each(['remove', 'cover', 'duplicate'])('keeps a server refusal as a failure for %s', async (edit) => {
	const store = await loaded([row('a', 'Mix')]);
	fetchMock.mockResolvedValueOnce(Response.json({ code: 'forbidden' }, { status: 403 }))
		.mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
	if (edit === 'remove') await store.removeTrack('a', MBID(1));
	if (edit === 'cover') await store.setCover('a', null);
	if (edit === 'duplicate') await store.duplicate('a');
	expect((await toasts()).at(-1)?.message).not.toContain('confirm');
	expect(calls()).toHaveLength(3);
});

it('keeps a later visibility change when a lost duplicate reply brings in the copy', async () => {
	const original = row('a', 'Mix');
	const store = await loaded([original]);
	const list = Promise.withResolvers<Response>();
	fetchMock.mockRejectedValueOnce(new TypeError('Lost reply'))
		.mockReturnValueOnce(list.promise)
		.mockResolvedValueOnce(Response.json({ ...original, is_public: true }));
	const copying = store.duplicate('a');
	await vi.waitFor(() => expect(calls().slice(1)).toContain('GET /v1/me/playlists'));
	expect(await store.update('a', { is_public: true })).toBe(true);
	list.resolve(Response.json({ folders: [], playlists: [row('b', 'Mix (copy)'), original] }));
	await copying;
	expect(store.get('b')?.name).toBe('Mix (copy)');
	expect(store.get('a')?.is_public).toBe(true);
});

it('keeps both songs removed when confirmation of the first removal arrives last', async () => {
	const mix = row('a', 'Mix', { track_count: 3 });
	const store = await loaded([mix]);
	fetchMock.mockResolvedValueOnce(Response.json({ ...mix, track_mbids: [MBID(1), MBID(2), MBID(3)] }));
	await store.read('a');
	const detail = Promise.withResolvers<Response>();
	fetchMock.mockRejectedValueOnce(new TypeError('Lost reply'))
		.mockReturnValueOnce(detail.promise)
		.mockResolvedValueOnce(new Response(null, { status: 204 }))
		.mockResolvedValueOnce(Response.json({ folders: [], playlists: [{ ...mix, track_count: 1 }] }));
	const first = store.removeTrack('a', MBID(1));
	await vi.waitFor(() => expect(calls().slice(2)).toContain('GET /v1/me/playlists/a'));
	expect(await store.removeTrack('a', MBID(2))).toBe(true);
	detail.resolve(Response.json({ ...mix, track_count: 2, track_mbids: [MBID(2), MBID(3)] }));
	expect(await first).toBe(true);
	expect(store.tracksOf('a')).toEqual([MBID(3)]);
});

it('keeps the playlist readable when the detail confirms a rejected removal', async () => {
	const mix = row('a', 'Mix', { track_count: 2 });
	const store = await loaded([mix]);
	const detail = { ...mix, track_mbids: [MBID(1), MBID(2)] };
	fetchMock.mockResolvedValueOnce(Response.json(detail));
	await store.read('a');
	fetchMock.mockResolvedValueOnce(Response.json({ code: 'internal' }, { status: 500 }))
		.mockResolvedValueOnce(Response.json(detail))
		.mockResolvedValueOnce(Response.json({ folders: [], playlists: [mix] }))
		.mockRejectedValue(new TypeError('Offline'));
	expect(await store.removeTrack('a', MBID(1))).toBe(false);
	expect((await toasts()).at(-1)?.message).toBe('We couldn’t remove that song.');
	expect(store.tracksOf('a')).toEqual([MBID(1), MBID(2)]);
});
