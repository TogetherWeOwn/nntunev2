import { afterEach, beforeEach, expect, it, vi } from 'vitest';
vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: 'https://api.example.test' }));
vi.mock('../auth-fence.js', async (original) => ({
	...(await original<typeof import('../auth-fence.js')>()),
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
	expect(bodyOf(2)).toEqual({ tracks: [{ track_mbid: MBID(2) }] });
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

it('rejects a broken position instead of playing a different copy of the recording', async () => {
	const store = await loaded([row('a', 'Road')]);
	const entry = { id: MBID(1), track_mbid: MBID(1), release_mbid: MBID(9), place: { medium_no: 2 } };
	fetchMock.mockResolvedValueOnce(Response.json({ id: 'a', name: 'Road', is_public: false, track_mbids: [MBID(1)], entries: [entry] }));
	await expect(store.read('a')).rejects.toThrow();
	expect(store.entriesOf('a')).toBeUndefined();
});

it('keeps the repeats and unmatched rows of an imported playlist, and removes one position at a time', async () => {
	const store = await loaded([row('a', 'Road', { track_count: 4 })]);
	const slot = 'aaaaaaaa-0000-4000-8000-000000000001';
	const entries = [
		{ id: MBID(1), track_mbid: MBID(1), release_mbid: MBID(9) },
		{ id: 'bbbbbbbb-0000-4000-8000-000000000002', title: 'Home demo', artist: 'Someone' },
		{ id: slot, track_mbid: MBID(1), release_mbid: MBID(9) },
		{ id: MBID(2), track_mbid: MBID(2) }
	];
	fetchMock.mockResolvedValueOnce(Response.json({ id: 'a', name: 'Road', is_public: false, track_mbids: [MBID(1), MBID(2)], entries: [entries[0], entries[3]], positions: entries }));
	await store.read('a');
	expect(store.entriesOf('a')?.map(({ id }) => id)).toEqual(entries.map(({ id }) => id));
	expect(store.tracksOf('a')).toEqual([MBID(1), MBID(2)]);
	fetchMock.mockResolvedValueOnce(new Response(null, { status: 204 }));
	await store.removeTrack('a', slot);
	expect(calls().at(-1)).toBe(`DELETE /v1/me/playlists/a/tracks/${slot}`);
	expect(store.entriesOf('a')?.map(({ id }) => id)).toEqual([MBID(1), entries[1]!.id, MBID(2)]);
	expect(store.holds('a', MBID(1))).toBe(true);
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
	expect(bodyOf(1)).toEqual({ name: 'Liked Songs 3', tracks: [{ track_mbid: MBID(2) }, { track_mbid: MBID(1) }] });
	expect(calls()).toEqual(['GET /v1/me/playlists', 'POST /v1/me/playlists']);
});

it('chooses the place of one row saved without one, and reads the list again when that row has changed', async () => {
	const store = await loaded([row('a', 'Road', { track_count: 3 })]);
	const [first, repeat] = ['aaaaaaaa-0000-4000-8000-000000000001', 'aaaaaaaa-0000-4000-8000-000000000002'];
	const entries = [
		{ id: MBID(1), track_mbid: MBID(1), release_mbid: MBID(9) },
		{ id: first, track_mbid: MBID(1), release_mbid: MBID(9) },
		{ id: repeat, track_mbid: MBID(1), release_mbid: MBID(9) }
	];
	fetchMock.mockResolvedValueOnce(Response.json({ id: 'a', name: 'Road', is_public: false, track_mbids: [MBID(1)], entries }));
	await store.read('a');
	fetchMock.mockResolvedValueOnce(new Response(null, { status: 204 }));
	expect(await store.placeTrack('a', first, { medium_no: 1, track_no: 3 })).toBe(true);
	expect(calls().at(-1)).toBe(`PUT /v1/me/playlists/a/tracks/${first}`);
	expect(bodyOf(2)).toEqual({ track_mbid: MBID(1), release_mbid: MBID(9), seen: null, place: { medium_no: 1, track_no: 3 } });
	expect(store.entriesOf('a')?.map((entry) => entry.place ?? null)).toEqual([null, { medium_no: 1, track_no: 3 }, null]);
	// A change names the place it replaces, so the server keeps a choice another page made since.
	fetchMock.mockResolvedValueOnce(new Response(null, { status: 204 }));
	expect(await store.placeTrack('a', first, { medium_no: 1, track_no: 1 })).toBe(true);
	expect(bodyOf(3)).toMatchObject({ seen: { medium_no: 1, track_no: 3 }, place: { medium_no: 1, track_no: 1 } });
	// The row went in another tab: nothing is guessed, and the playlist is read again.
	fetchMock.mockResolvedValueOnce(Response.json({ code: 'conflict', message: 'the list has changed' }, { status: 409 }))
		.mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('a', 'Road', { track_count: 2 })] }));
	expect(await store.placeTrack('a', repeat, { medium_no: 1, track_no: 1 })).toBe(false);
	expect((await toasts()).at(-1)?.message).toBe('We couldn’t save that choice.');
	expect(store.entriesOf('a')).toBeUndefined();
});

it('opens every occurrence together and rejects a page from a concurrent edit', async () => {
	const store = await loaded([row('a', 'Road', { track_count: 3 })]);
	const song = { id: MBID(1), track_mbid: MBID(1), release_mbid: MBID(9), place: { medium_no: 2, track_no: 1 } };
	const header = { ...row('a', 'Road', { track_count: 3 }), track_mbids: [song.id], revision: 'original' };
	const first = { ...header, offset: 0, entries: [song, { id: MBID(2), title: 'Episode' }] };
	const last = { ...header, offset: 2, entries: [{ ...song, id: MBID(3), place: { medium_no: 1, track_no: 1 } }] };
	for (const bad of [{ revision: 'edited' }, { offset: 1 }, { entries: [] }]) {
		fetchMock.mockResolvedValueOnce(Response.json(first)).mockResolvedValueOnce(Response.json({ ...last, ...bad }));
		await expect(store.read('a')).rejects.toThrow();
		expect(store.entriesOf('a')).toBeUndefined();
	}
	fetchMock.mockResolvedValueOnce(Response.json(first)).mockResolvedValueOnce(Response.json(last));
	await store.read('a');
	expect(calls().slice(-2)).toEqual(['GET /v1/me/playlists/a?positions=0', 'GET /v1/me/playlists/a?positions=2']);
	expect(store.entriesOf('a')?.map((e) => [e.id, e.title, e.place?.medium_no])).toEqual([
		[MBID(1), null, 2], [MBID(2), 'Episode', undefined], [MBID(3), null, 1]
	]);
});

it.each([
	['keeps an emoji that ends at the limit', `${'a'.repeat(99)}🎧`, `${'a'.repeat(99)}🎧`],
	['drops one just past it', `${'a'.repeat(100)}🎧`, 'a'.repeat(100)],
	['counts each emoji once', '🎧'.repeat(101), '🎧'.repeat(100)]
])('an imported playlist’s name %s', async (_name, name, sent) => {
	const store = await loaded();
	fetchMock.mockResolvedValueOnce(Response.json({ id: 'a', created: true })).mockResolvedValueOnce(Response.json({ folders: [], playlists: [] }));
	await store.importExport('f'.repeat(64), name, [{ title: 'Home demo', artist: '', album: '' }], await store.client(), 'receipt');
	expect(bodyOf(1).name).toBe(sent);
});

/** The API's side of Enhance: it appends songs, and takes an order only when it names every entry once. */
async function enhanced(entries: { id: string; track_mbid?: string; [field: string]: unknown }[], refuse = false) {
	const store = await loaded([row('a', 'Road', { track_count: entries.length })]);
	let stored = entries;
	const suggested = [MBID(11), MBID(12)].map((mbid) => ({ mbid, title: 'New', available: true, track_id: mbid }));
	fetchMock.mockImplementation(async (url: string | URL, init: { method: string; body?: string }) => {
		const path = String(url).replace('https://api.example.test', '');
		if (path.startsWith('/v1/radio?')) return Response.json({ items: suggested });
		if (init.method === 'POST') stored = [...stored, ...JSON.parse(init.body!).tracks.map((song: { track_mbid: string }) => ({ id: song.track_mbid, ...song }))];
		if (init.method === 'DELETE') stored = stored.filter(({ id }) => id !== path.split('/').at(-1));
		if (init.method === 'PUT') {
			const order: string[] = JSON.parse(init.body!).track_mbids;
			if (refuse || order.length !== stored.length || !stored.every(({ id }) => order.includes(id))) return Response.json({ code: 'conflict', message: 'the list has changed' }, { status: 409 });
			stored = order.map((id) => stored.find((entry) => entry.id === id)!);
		}
		if (init.method !== 'GET') return new Response(null, { status: 204 });
		if (path === '/v1/me/playlists') return Response.json({ folders: [], playlists: [row('a', 'Road', { track_count: stored.length })] });
		return Response.json({ ...row('a', 'Road'), track_mbids: stored.filter(({ id, track_mbid }) => id === track_mbid).map(({ id }) => id), entries: stored });
	});
	await store.read('a');
	const { clearToasts } = await import('../shell/toasts.js');
	clearToasts();
	await (await import('../catalogue/radio.js')).enhancePlaylist('a');
	return { store, stored: () => stored, messages: (await toasts()).map(({ message }) => message), undo: (await toasts()).at(-1)?.action };
}

const ordinary = [1, 2, 3, 4].map((n) => ({ id: MBID(n), track_mbid: MBID(n), release_mbid: MBID(91) }));
const imported = [
	{ ...ordinary[0]!, place: { medium_no: 1, track_no: 1 } }, ordinary[1]!,
	{ id: 'aaaaaaaa-0000-4000-8000-000000000001', title: 'Home demo', artist: 'Someone', release_mbid: null },
	{ id: 'aaaaaaaa-0000-4000-8000-000000000002', track_mbid: MBID(1), release_mbid: MBID(92), place: { medium_no: 2, track_no: 5 } },
	ordinary[2]!, ordinary[3]!
];

it.each([['an ordinary', ordinary, [2, 5]], ['an imported', imported, [2, 5]]])('Enhance mixes songs into %s playlist and keeps every entry as it was', async (_name, entries, places) => {
	const { store, stored, messages, undo } = await enhanced(entries);
	expect(stored().flatMap(({ id }, at) => ([MBID(11), MBID(12)].includes(id) ? [at] : []))).toEqual(places);
	expect(stored().filter(({ id }) => ![MBID(11), MBID(12)].includes(id))).toEqual(entries);
	expect(store.entriesOf('a')?.map(({ id }) => id)).toEqual(stored().map(({ id }) => id));
	expect(messages).toEqual(['Added to Road', 'Enhanced with 2 songs.']);
	undo!.run();
	await vi.waitFor(() => expect(stored()).toEqual(entries));
});

it('Enhance says the songs were only added when their new order is refused', async () => {
	const { stored, messages, undo } = await enhanced(imported, true);
	expect(stored().slice(0, imported.length)).toEqual(imported);
	expect(messages).toEqual(['Added to Road', 'We couldn’t save the new order.', 'Added 2 songs.']);
	undo!.run();
	await vi.waitFor(() => expect(stored()).toEqual(imported));
});
