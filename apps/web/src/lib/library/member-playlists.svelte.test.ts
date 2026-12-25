import { afterEach, beforeEach, expect, it, vi } from 'vitest';
vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: 'https://api.example.test' }));
const fence = vi.hoisted(() => ({
	capture: null as null | ((options?: { readOnly?: boolean }) => Promise<{ generation: string; signal: AbortSignal; isCurrent: () => boolean; run: <T>(work: () => T) => Promise<T | undefined> } | undefined>),
	signInSettled: null as null | (() => Promise<void>),
	retire: null as null | (() => void),
	invalidateListeners: new Set<() => void>(),
	prepare: null as null | (() => void)
}));
vi.mock('../auth-fence.js', () => ({
	AUTH_GENERATION_KEY: 'nntune.auth.generation.v1',
	AUTH_LOCK: 'nntune.auth.cookie-transition.v1',
	signInSettled: () => (fence.signInSettled ? fence.signInSettled() : Promise.resolve()),
	subscribeAuthFenceInvalidation: (clear: () => void, signal: AbortSignal) => {
		fence.invalidateListeners.add(clear);
		signal.addEventListener('abort', () => fence.invalidateListeners.delete(clear), { once: true });
	},
	observeAccountSession: (clear: () => void) => {
		fence.retire = clear;
		const owner = { generation: 'g', signal: new AbortController().signal, isCurrent: () => true, run: async <T>(work: () => T) => work() };
		return {
			prepare() { fence.prepare?.(); },
			capture: (options?: { readOnly?: boolean }) => (fence.capture ? fence.capture(options) : Promise.resolve(owner)),
			dispose() {}
		};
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
const makeOwner = (generation = 'g') => ({
	generation, signal: new AbortController().signal, isCurrent: () => true, run: async <T>(work: () => T) => work()
});

beforeEach(() => {
	vi.resetModules();
	fetchMock.mockReset();
	legacy.list = [];
	legacy.dropped = [];
	fence.capture = null;
	fence.signInSettled = null;
	fence.retire = null;
	fence.prepare = null;
	fence.invalidateListeners.clear();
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

it('waits for an in-flight sign-in to settle before capturing the session and asking for playlists', async () => {
	let settled = false;
	const release = Promise.withResolvers<void>();
	fence.signInSettled = () => release.promise.then(() => { settled = true; });
	fence.capture = async () => (settled ? makeOwner('g2') : undefined);
	fetchMock.mockResolvedValueOnce(Response.json({ folders: [{ id: 'f1', name: 'Roadtrips' }], playlists: [row('a', 'Drive')] }));
	const { memberPlaylists } = await import('./member-playlists.svelte.js');
	expect(memberPlaylists.state).toEqual({ kind: 'idle' });
	const pending = memberPlaylists.load();
	expect(memberPlaylists.state).toEqual({ kind: 'loading' });
	release.resolve();
	await pending;
	expect(calls()).toEqual(['GET /v1/me/playlists']);
	expect(memberPlaylists.state).toEqual({
		kind: 'loaded',
		folders: [{ id: 'f1', name: 'Roadtrips' }],
		playlists: [row('a', 'Drive')]
	});
});

it('resyncs when the auth generation rotates during session capture, but fails cleanly when capture fails without an auth change', async () => {
	let gen = 'g1';
	vi.stubGlobal('window', { localStorage: { getItem: () => gen } });
	let attempts = 0;
	fence.capture = async () => {
		attempts++;
		if (attempts === 1) {
			gen = 'g2';
			return undefined;
		}
		return makeOwner(gen);
	};
	fetchMock.mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('a', 'Switched')] }));
	const { memberPlaylists } = await import('./member-playlists.svelte.js');
	await memberPlaylists.load();
	expect(attempts).toBe(2);
	expect(calls()).toEqual(['GET /v1/me/playlists']);
	expect(memberPlaylists.state).toMatchObject({ kind: 'loaded' });

	vi.resetModules();
	fetchMock.mockReset();
	attempts = 0;
	fence.capture = async () => {
		attempts++;
		return undefined;
	};
	const fresh = (await import('./member-playlists.svelte.js')).memberPlaylists;
	await fresh.load();
	expect(attempts).toBe(1);
	expect(calls()).toEqual([]);
	expect(fresh.state).toEqual({ kind: 'failed', reason: 'error', reference: undefined });
});

it('reports auth and server failures in one library state and reloads when an account changes mid-load or after a pre-capture failure', async () => {
	vi.stubGlobal('window', { localStorage: { getItem: () => 'g1' } });
	fetchMock.mockResolvedValueOnce(Response.json({ code: 'unauthorized', message: 'no' }, { status: 401 }));
	const { memberPlaylists } = await import('./member-playlists.svelte.js');
	await memberPlaylists.load();
	expect(memberPlaylists.state).toEqual({ kind: 'failed', reason: 'auth' });

	fetchMock.mockResolvedValueOnce(Response.json({ code: 'internal', message: 'boom' }, { status: 500, headers: { 'x-request-id': 'deadbeef01234567' } }));
	await memberPlaylists.load();
	expect(memberPlaylists.state).toEqual({ kind: 'failed', reason: 'error', reference: 'deadbeef01234567' });

	fence.capture = async () => undefined;
	await memberPlaylists.load();
	expect(memberPlaylists.state).toEqual({ kind: 'failed', reason: 'error', reference: undefined });
	for (const listener of fence.invalidateListeners) listener();
	expect(memberPlaylists.state).toEqual({ kind: 'idle' });

	const firstFetch = Promise.withResolvers<Response>();
	fence.capture = async () => makeOwner('g1');
	fetchMock.mockReturnValueOnce(firstFetch.promise)
		.mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('b', 'Next account')] }));
	const inFlight = memberPlaylists.load();
	await vi.waitFor(() => expect(calls()).toHaveLength(3));
	fence.capture = async () => makeOwner('g2');
	fence.retire?.();
	firstFetch.resolve(Response.json({ folders: [], playlists: [row('a', 'Old account')] }));
	await inFlight;
	await vi.waitFor(() => expect(memberPlaylists.state).toEqual({
		kind: 'loaded',
		folders: [],
		playlists: [row('b', 'Next account')]
	}));
});

it('uses read-only session capture after invalidation so cross-tab generation loss stays failed until a new generation arrives', async () => {
	let gen: string | null = 'g1';
	const seenOptions: ({ readOnly?: boolean } | undefined)[] = [];
	vi.stubGlobal('window', { localStorage: { getItem: () => gen } });
	fence.capture = async (options) => {
		seenOptions.push(options);
		return gen ? makeOwner(gen) : undefined;
	};
	fetchMock.mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('a', 'First')] }))
		.mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('b', 'Recovered')] }));
	const { memberPlaylists } = await import('./member-playlists.svelte.js');
	await memberPlaylists.load();
	expect(seenOptions).toEqual([{ readOnly: false }]);
	expect(memberPlaylists.state).toMatchObject({ kind: 'loaded' });

	gen = null;
	for (const listener of fence.invalidateListeners) listener();
	await memberPlaylists.load();
	expect(seenOptions).toEqual([{ readOnly: false }, { readOnly: true }]);
	expect(memberPlaylists.state).toEqual({ kind: 'failed', reason: 'auth' });
	expect(calls()).toEqual(['GET /v1/me/playlists']);

	gen = 'g2';
	for (const listener of fence.invalidateListeners) listener();
	expect(memberPlaylists.state).toEqual({ kind: 'idle' });
	await memberPlaylists.load();
	expect(seenOptions).toEqual([{ readOnly: false }, { readOnly: true }, { readOnly: true }]);
	expect(memberPlaylists.state).toEqual({
		kind: 'loaded',
		folders: [],
		playlists: [row('b', 'Recovered')]
	});
});
