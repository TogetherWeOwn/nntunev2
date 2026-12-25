import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { AUTH_GENERATION_KEY } from '../auth-fence.js';
import { LIBRARY_AUTH_CONTEXT_KEY, LIBRARY_OWNER_KEY, LIBRARY_SESSION_BINDING_KEY, UNSENT_KEY } from './cache.js';
import type { memberPlaylists } from './member-playlists.svelte.js';
import { about, isAccessKey } from './playlist-access.js';
vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: 'https://api.example.test' }));
const went = vi.hoisted(() => [] as string[]);
vi.mock('$app/navigation', () => ({ goto: async (to: string) => void went.push(to) }));
const legacy = vi.hoisted(() => ({ list: [] as { id: string; title: string; trackIds: string[] }[], dropped: [] as string[][], settled: Promise.resolve() }));
vi.mock('./saved.svelte.js', () => ({
	saved: { sync() {}, settled: () => legacy.settled, get legacyPlaylists() { return legacy.list; }, get signIn() { return JSON.parse(scope.get(LIBRARY_SESSION_BINDING_KEY) ?? 'null')?.[1]; }, key: 'record', locked() {}, dropLegacy: (ids: string[]) => void legacy.dropped.push(ids) }
}));
/** What `ensureLibraryScope` finds out about the stored data once the auth generation has moved. */
const owner = vi.hoisted(() => ({ settle: () => {}, signIn: (): string | undefined => undefined }));
vi.mock('./scope.js', () => ({
	ensureLibraryScope: async () => owner.settle(), confirmSignIn: async () => owner.signIn(), signInMark: async (signIn: string) => `mark of ${signIn}`,
	lockOwn: async () => {}, openOwn: async () => [], forget: async () => {}
}));

const MBID = (n: number) => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const row = (id: string, name: string, extra: object = {}) => ({
	id, name, description: '', is_public: false, folder_id: null, track_count: 0, cover_url: null, updated_at: 1, ...extra
});
const pub = (is_public: boolean) => row('a', 'Mix', { is_public });
const fetchMock = vi.fn();
const calls = () => fetchMock.mock.calls.map(([url, init]) => `${init.method} ${String(url).replace('https://api.example.test', '')}`);
const toasts = async () => (await import('../shell/toasts.js')).readToasts();
const bodyOf = (index: number) => JSON.parse(fetchMock.mock.calls[index]![1].body as string);

const turn = () => new Promise((resolve) => setTimeout(resolve));
let switchAccount: (heard?: boolean) => void;
/** What the server says about sign-ins. By itself, that none of them has ended. */
let sessions: (init: RequestInit) => Response;
let kept: Map<string, string>;
let scope: Map<string, string>;
/** Gives the tab storage of its own that a sign-in made, and records that sign-in as the current one. */
const prove = (signIn = 'sign-in', generation = 'first') => {
	scope.set(LIBRARY_AUTH_CONTEXT_KEY, 'tab').set(LIBRARY_SESSION_BINDING_KEY, JSON.stringify(['tab', signIn]));
	kept.set(LIBRARY_OWNER_KEY, `${generation} ${signIn}`);
};

/** What is stored about changes of visibility. */
const doubt = () => [...kept].filter(([key]) => isAccessKey(key)).map(([, value]) => value).join();
const newBrowser = () => {
	vi.resetModules();
	fetchMock.mockReset();
	legacy.list = [];
	legacy.dropped = [];
	legacy.settled = Promise.resolve();
	went.length = 0;
	// A read of one playlist starts at `?positions=0`. The tests leave that out.
	vi.stubGlobal('fetch', async (url: string, init: RequestInit) => url.endsWith('/v1/me/likes/session') ? sessions(init) : fetchMock(String(url).replace(/\?positions=0$/, ''), init));
	sessions = () => Response.json({ session_binding: 'sign-in', same_member: true, ended: false });
	let generation = 'first';
	kept = new Map();
	owner.settle = () => kept.clear();
	owner.signIn = () => JSON.parse(scope.get(LIBRARY_SESSION_BINDING_KEY) ?? '[]')[1];
	scope = new Map();
	prove();
	// The keys of a browser's storage are its own properties.
	const tab = Object.assign(new EventTarget(), { localStorage: new Proxy({
		getItem: (key: string) => (key === AUTH_GENERATION_KEY ? generation : kept.get(key) ?? null),
		setItem: (key: string, value: string) => void kept.set(key, value), removeItem: (key: string) => void kept.delete(key)
	}, { ownKeys: () => [...kept.keys()], getOwnPropertyDescriptor: () => ({ enumerable: true, configurable: true }) }), sessionStorage: { getItem: (key: string) => scope.get(key) ?? null, setItem: (key: string, value: string) => void scope.set(key, value), removeItem: (key: string) => void scope.delete(key) } });
	vi.stubGlobal('window', tab);
	vi.stubGlobal('location', { pathname: '/library' });
	vi.stubGlobal('caches', { keys: async () => [] });
	vi.stubGlobal('navigator', { locks: { request: async (name: string, _: LockOptions, work: LockGrantedCallback<unknown>) => work({ name, mode: 'shared' }) } });
	switchAccount = (heard = true) => {
		generation += '+';
		if (heard) tab.dispatchEvent(Object.assign(new Event('storage'), { key: AUTH_GENERATION_KEY }));
	};
};
beforeEach(newBrowser);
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
	expect(await store.add('a', [MBID(1), 'not-a-recording'])).toBe('found');
	expect((await toasts()).at(-1)?.message).toBe('Already in Mix');
	fetchMock.mockResolvedValueOnce(new Response(null, { status: 204 })).mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('a', 'Mix', { track_count: 2 })] }));
	await store.add('a', [MBID(1), MBID(2)]);
	expect(bodyOf(2)).toEqual({ tracks: [{ track_mbid: MBID(2) }] });
	expect(store.tracksOf('a')).toEqual([MBID(1), MBID(2)]);
	expect(store.holds('a', MBID(2))).toBe(true);
	fetchMock.mockResolvedValueOnce(new Response(null, { status: 204 })).mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('a', 'Mix', { track_count: 3 })] }));
	await store.add('a', [{ track_mbid: MBID(3), release_mbid: MBID(9) }]);
	expect(store.tracksOf('a')).toEqual([MBID(1), MBID(2), MBID(3)]);
});

const lost = async () => { throw new TypeError('Failed to fetch'); };
const holding = (...songs: number[]) => Response.json({ id: 'a', name: 'Mix', is_public: false, track_mbids: songs.map(MBID) });
const UNSURE_ADD = 'We couldn’t confirm that song was added. Check the playlist before you try again.';
for (const [what, answer, held, said] of [
	['its reply was lost and the server has the song', lost, () => holding(1, 2), 'Now in Mix'],
	['its reply was lost and the server does not have the song', lost, () => holding(1), UNSURE_ADD],
	['its reply was lost and the playlist cannot be read', lost, lost, UNSURE_ADD],
	['the server refused it', async () => Response.json({ code: 'validation_failed', message: 'no' }, { status: 422 }), undefined, 'We couldn’t add that song.']
] as const) it(`says what became of an added song when ${what}`, async () => {
	const store = await loaded([row('a', 'Mix', { track_count: 1 })]);
	fetchMock.mockResolvedValueOnce(holding(1));
	await store.read('a');
	fetchMock.mockImplementationOnce(answer);
	if (held) fetchMock.mockImplementationOnce(async () => held());
	fetchMock.mockImplementation(async () => Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
	expect(await store.add('a', [MBID(2)])).toBe(said === 'Now in Mix' && 'found');
	expect((await toasts()).map(({ message }) => message)).toEqual([said]);
	expect(calls().filter((call) => call.startsWith('POST'))).toHaveLength(1);
});

for (const [held, saved] of [[[2, 1], true], [[1, 2], false]] as const) it(`says that a new order whose reply was lost ${saved ? 'is saved' : 'may not be saved'} by what the server has`, async () => {
	const store = await loaded([row('a', 'Mix', { track_count: 2 })]);
	fetchMock.mockResolvedValueOnce(holding(1, 2));
	await store.read('a');
	fetchMock.mockImplementationOnce(lost).mockResolvedValueOnce(holding(...held)).mockImplementation(async () => Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
	expect(await store.reorderTracks('a', [MBID(2), MBID(1)])).toBe(saved);
	expect((await toasts()).map(({ message }) => message)).toEqual(saved ? [] : ['We couldn’t confirm the new order was saved. Check the playlist before you move songs again.']);
});

it('says nothing to the next account about an added song whose reply was lost', async () => {
	const store = await loaded([row('a', 'Mix', { track_count: 1 })]);
	fetchMock.mockResolvedValueOnce(holding(1));
	await store.read('a');
	fetchMock.mockImplementationOnce(async () => { switchAccount(); return lost(); });
	expect(await store.add('a', [MBID(2)])).toBe(false);
	expect(await toasts()).toEqual([]);
	expect(calls()).toHaveLength(3);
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
	prove();
	legacy.list = [{ id: 'local-1', title: 'Old mix', trackIds: [MBID(1), MBID(1), 'queue-id'] }];
	fetchMock.mockResolvedValueOnce(Response.json({ folders: [], playlists: [] })).mockResolvedValueOnce(new Response(null, { status: 500 }));
	const { memberPlaylists } = await import('./member-playlists.svelte.js');
	await memberPlaylists.load();
	await vi.waitFor(() => expect(calls()).toHaveLength(2));
	expect(bodyOf(1)).toEqual({ session_binding: expect.any(String), playlists: [{ local_id: 'local-1', name: 'Old mix', track_mbids: [MBID(1)] }] });
	await new Promise((resolve) => setTimeout(resolve));
	expect(legacy.dropped).toEqual([]);
});

it('sends no device-local playlist from a tab that cannot prove whose it is', async () => {
	legacy.list = [{ id: 'local-1', title: 'Old mix', trackIds: [MBID(1)] }];
	prove();
	scope.delete(LIBRARY_SESSION_BINDING_KEY);
	await loaded();
	await turn();
	expect(calls()).toEqual(['GET /v1/me/playlists']);
	expect(legacy.dropped).toEqual([]);
});

it('drops the device-local playlists after the account confirms them', async () => {
	prove();
	legacy.list = [{ id: 'local-1', title: 'Old mix', trackIds: [] }];
	fetchMock.mockResolvedValueOnce(Response.json({ folders: [], playlists: [] }))
		.mockResolvedValueOnce(new Response(null, { status: 204 }))
		.mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('p', 'Old mix')] }));
	const { memberPlaylists } = await import('./member-playlists.svelte.js');
	await memberPlaylists.load();
	await vi.waitFor(() => expect(legacy.dropped).toEqual([['local-1']]));
	await vi.waitFor(() => expect(memberPlaylists.playlists.map(({ name }) => name)).toEqual(['Old mix']));
});

it('takes the playlist already saved from a Daylist as it is, and lists it once', async () => {
	const evening = '2026-12-22-evening';
	const store = await loaded([row('a', 'Mine', { track_count: 2, daylist: evening }), row('b', 'Road')]);
	fetchMock.mockResolvedValueOnce(Response.json({ id: 'a', name: 'Mine', is_public: false, track_mbids: [MBID(3), MBID(1)] }));
	await store.read('a');
	fetchMock.mockResolvedValueOnce(Response.json(row('a', 'Mine', { track_count: 2, daylist: evening }), { status: 201 }));
	expect((await store.create({ name: 'Evening', tracks: [MBID(5), MBID(6)], daylist: evening }))?.id).toBe('a');
	expect(calls().at(-1)).toBe(`POST /v1/me/playlists?daylist=${evening}`);
	expect(bodyOf(2)).toEqual({ name: 'Evening', tracks: [{ track_mbid: MBID(5) }, { track_mbid: MBID(6) }] });
	expect(store.playlists.map(({ id, daylist }) => [id, daylist])).toEqual([['a', evening], ['b', undefined]]);
	expect(store.tracksOf('a')).toEqual([MBID(3), MBID(1)]);
});

it('finds a Daylist whose answer was lost, and says so when it was not saved', async () => {
	const evening = '2026-12-22-evening';
	const store = await loaded([row('b', 'Road')]);
	const lost = async () => { throw new TypeError('Failed to fetch'); };
	fetchMock.mockImplementationOnce(lost).mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('a', 'Evening', { daylist: evening }), row('b', 'Road')] }));
	expect((await store.create({ name: 'Evening', tracks: [MBID(1)], daylist: evening }))?.id).toBe('a');
	expect(await toasts()).toEqual([]);
	fetchMock.mockImplementationOnce(lost).mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('a', 'Evening', { daylist: evening }), row('b', 'Road')] }));
	expect(await store.create({ name: 'Night', tracks: [MBID(1)], daylist: '2026-12-22-night' })).toBeUndefined();
	expect((await toasts()).map(({ message }) => message)).toEqual(['We couldn’t make that playlist.']);
});

it.each([['Save again', 2], ['the next read of the library', 1]])('takes back that a Daylist was not made once %s finds it, and nothing else', async (_, unread) => {
	const evening = '2026-12-22-evening', failed = 'We couldn’t make that playlist.';
	const store = await loaded([row('b', 'Road')]);
	const lost = async () => { throw new TypeError('Failed to fetch'); };
	const list = (...rows: object[]) => Response.json({ folders: [], playlists: [...rows, row('b', 'Road')] });
	const save = (daylist?: string) => store.create({ name: 'Evening', tracks: [MBID(1)], ...(daylist && { daylist }) });
	fetchMock.mockImplementationOnce(lost).mockResolvedValueOnce(list());
	await save();
	fetchMock.mockImplementationOnce(lost).mockImplementation(async () => list());
	await save('2026-12-22-night');
	const others = await toasts();
	expect(others.map(({ message }) => message)).toEqual([failed, failed]);
	fetchMock.mockReset();
	// One lost save and one lost read, or two saves that both reads after them could not find.
	for (let n = 0; n < (unread === 2 ? 6 : 2); n++) fetchMock.mockImplementationOnce(lost);
	fetchMock.mockImplementation(async (_: string, { method }: RequestInit) => (method === 'POST' ? Response.json(row('a', 'Evening', { daylist: evening }), { status: 201 }) : list(row('a', 'Evening', { daylist: evening }))));
	expect(await save(evening)).toBeUndefined();
	if (unread === 2) {
		expect(await save(evening)).toBeUndefined();
		expect(await toasts()).toHaveLength(3);
		expect((await save(evening))?.id).toBe('a');
	}
	expect(store.playlists.filter(({ daylist }) => daylist === evening)).toHaveLength(1);
	expect(await toasts()).toEqual(others);
});

it('takes back that a Daylist was not made once its playlist is opened, and nothing else', async () => {
	const evening = '2026-12-22-evening';
	const store = await loaded([row('b', 'Road')]);
	const save = (daylist?: string) => store.create({ name: 'Evening', tracks: [MBID(1)], ...(daylist && { daylist }) });
	fetchMock.mockImplementation(async () => { throw new TypeError('Failed to fetch'); });
	await save();
	await save('2026-12-22-night');
	await store.update('b', { name: 'Roads' });
	const others = await toasts();
	expect(others).toHaveLength(3);
	await save(evening);
	expect(await toasts()).toHaveLength(4);
	fetchMock.mockImplementation(async () => Response.json({ ...row('a', 'Evening', { daylist: evening }), track_mbids: [MBID(1)] }));
	expect((await store.read('a'))?.own).toBe(true);
	expect(store.playlists.filter(({ daylist }) => daylist === evening).map(({ id }) => id)).toEqual(['a']);
	expect(await toasts()).toEqual(others);
});

const notThere = () => Response.json({ code: 'not_found', message: 'no' }, { status: 404 });
it.each<[string, (path: string) => Response]>([
	['is gone', notThere],
	['is the public one of someone else', (path) => path.startsWith('/v1/public-playlists/') ? Response.json({ ...row('a', 'Evening', { daylist: '2026-12-22-evening' }), track_mbids: [] }) : notThere()],
	['only has the same name', () => Response.json({ ...row('a', 'Evening'), track_mbids: [] })],
	['is of another part of the day', () => Response.json({ ...row('a', 'Evening', { daylist: '2026-12-22-night' }), track_mbids: [] })],
	['cannot be read', () => { throw new TypeError('Failed to fetch'); }]
])('goes on saying that a Daylist was not made when the playlist that is opened %s', async (_, reply) => {
	const store = await loaded([row('b', 'Road')]);
	fetchMock.mockImplementation(async () => { throw new TypeError('Failed to fetch'); });
	await store.create({ name: 'Evening', tracks: [MBID(1)], daylist: '2026-12-22-evening' });
	const told = await toasts();
	expect(told.map(({ message }) => message)).toEqual(['We couldn’t make that playlist.']);
	fetchMock.mockImplementation(async (url: string) => reply(new URL(url).pathname));
	await store.read('a').catch(() => {});
	expect(calls()).toContain('GET /v1/me/playlists/a');
	expect(await toasts()).toEqual(told);
});

/** A failed save whose playlist is then opened, while no list can be read. */
const openedOnly = async () => {
	const evening = '2026-12-22-evening';
	const store = await loaded([row('b', 'Road')]);
	fetchMock.mockImplementation(async () => { throw new TypeError('Failed to fetch'); });
	const save = () => store.create({ name: 'Evening', tracks: [MBID(1)], daylist: evening });
	await save();
	fetchMock.mockImplementation(async () => Response.json({ ...row('a', 'Evening', { daylist: evening }), track_mbids: [MBID(1)] }));
	await store.read('a');
	return { evening, store, save };
};

it('knows an opened playlist only from its own read until a list has it', async () => {
	const { evening, store } = await openedOnly();
	expect(store.isListed('a')).toBe(false);
	expect(store.isListed('b')).toBe(true);
	await store.read('a');
	expect(store.isListed('a')).toBe(false);
	fetchMock.mockImplementation(async () => Response.json({ folders: [], playlists: [row('a', 'Evening', { daylist: evening })] }));
	await store.setCover('a', null);
	await vi.waitFor(() => expect(store.isListed('a')).toBe(true));
});

it.each([['in the place of an opened one that is gone', 'c'], ['of an opened one that is still there', 'a']])('has one playlist after a save %s', async (_, id) => {
	const { evening, store, save } = await openedOnly();
	fetchMock.mockImplementation(async () => Response.json(row(id, 'Evening', { daylist: evening }), { status: 201 }));
	expect((await save())?.id).toBe(id);
	expect(store.playlists.map((one) => one.id).sort()).toEqual([id, 'b'].sort());
	expect(store.isListed(id)).toBe(true);
});

it.each<[string, (path: string) => Response, string | undefined, number]>([
	['is still there', () => Response.json({ ...row('a', 'Evening', { daylist: '2026-12-22-evening' }), track_mbids: [MBID(1)] }), 'a', 1],
	['is gone', notThere, undefined, 2],
	['is the public one of someone else', (path) => path.startsWith('/v1/public-playlists/') ? Response.json({ ...row('a', 'Evening'), track_mbids: [] }) : notThere(), undefined, 2],
	['cannot be read', () => { throw new TypeError('Failed to fetch'); }, undefined, 1]
])('after a lost save with no list, asks once whether the opened playlist %s', async (_, single, made, asked) => {
	const { store, save } = await openedOnly();
	fetchMock.mockClear().mockImplementation(async (url: string) => {
		const { pathname } = new URL(url);
		if (pathname.endsWith('/a')) return single(pathname);
		throw new TypeError('Failed to fetch');
	});
	expect((await save())?.id).toBe(made);
	expect(calls().filter((call) => call.endsWith('/a'))).toHaveLength(asked);
	expect((await toasts()).map(({ message }) => message)).toEqual(made ? [] : ['We couldn’t make that playlist.']);
});

it.each<[string, () => Response]>([['is gone', notThere], ['cannot be read', () => { throw new TypeError('Failed to fetch'); }]])('keeps a newer save when the read of an earlier lost one arrives late, and the playlist it read %s', async (_, later) => {
	const { evening, store, save } = await openedOnly();
	const answer = Response.json({ ...row('a', 'Evening', { daylist: evening }), track_mbids: [MBID(1)] });
	let arrive = () => {}, posts = 0, reads = 0;
	fetchMock.mockImplementation(async (url: string, { method }: RequestInit) => {
		if (method === 'POST' && posts++) return Response.json(row('c', 'Evening', { daylist: evening }), { status: 201 });
		if (!url.endsWith('/a')) throw new TypeError('Failed to fetch');
		return reads++ ? later() : new Promise((resolve) => (arrive = () => resolve(answer)));
	});
	const first = save();
	await vi.waitFor(() => expect(reads).toBe(1));
	expect((await save())?.id).toBe('c');
	arrive();
	expect((await first)?.id).toBe('c');
	expect(reads).toBe(later === notThere ? 3 : 2);
	expect(store.playlists.map(({ id }) => id)).toEqual(['c', 'b']);
	expect(store.isListed('c')).toBe(true);
	expect(await toasts()).toEqual([]);
});

/**
 * A server that keeps one playlist per slot, with `s1` the first it makes. The first save is held on its way there or on its way back, and a second one is done
 * meanwhile. No list can be read until `lists` is set, and no playlist in `cut` can be.
 */
const twoSaves = async (held: 'request' | 'answer', between = (_: { stored?: string }) => {}) => {
	const daylist = '2026-12-22-evening', store = await loaded([row('b', 'Road')]);
	const server = { stored: undefined as string | undefined, reads: 'work' as 'work' | 'are cut', cut: [] as string[], asked: [] as string[], lost: false as boolean | 'and deleted', lists: false, listed: 0 };
	let made = 0, posts = 0, arrive = () => {};
	const gate = new Promise<void>((resolve) => (arrive = resolve));
	fetchMock.mockImplementation(async (url: string, { method }: RequestInit) => {
		const id = new URL(url).pathname.split('/')[4], first = method === 'POST' && !posts++;
		if (method === 'POST') {
			if (first && held === 'request') await gate;
			const answer = (server.stored ??= `s${++made}`);
			if (first && held === 'answer') await gate;
			if (first && server.lost === 'and deleted') server.stored = undefined;
			if (first && server.lost) throw new TypeError('Failed to fetch');
			return Response.json(row(answer, 'Evening', { daylist }), { status: 201 });
		}
		if (url.includes('/v1/public-playlists/')) return notThere();
		if (id) server.asked.push(id);
		else server.listed++;
		if (!id && server.lists) return Response.json({ folders: [], playlists: [...(server.stored ? [row(server.stored, 'Evening', { daylist })] : []), row('b', 'Road')] });
		if (!id || server.reads === 'are cut' || server.cut.includes(id)) throw new TypeError('Failed to fetch');
		return id === server.stored ? Response.json({ ...row(id, 'Evening', { daylist }), track_mbids: [MBID(1)] }) : notThere();
	});
	const save = () => store.create({ name: 'Evening', tracks: [MBID(1)], daylist }), first = save();
	await vi.waitFor(() => expect(posts).toBe(1));
	between(server);
	const second = (await save())!.id;
	const shown = () => store.playlists.filter((one) => one.daylist).map(({ id }) => id);
	expect(shown()).toEqual([server.stored]);
	return { store, server, save, second, shown, daylist, answer: () => (arrive(), first) };
};
const remove = (server: { stored?: string }) => void (server.stored = undefined);

it('asks nothing more when two saves of a Daylist at once get the same playlist', async () => {
	const { server, shown, answer } = await twoSaves('request');
	expect((await answer())?.id).toBe('s1');
	expect(shown()).toEqual(['s1']);
	expect(server.asked).toEqual([]);
});

it('takes the playlist of the save that reached the server last, whichever was asked for first', async () => {
	const { store, server, shown, answer } = await twoSaves('request');
	remove(server);
	expect((await answer())?.id).toBe('s2');
	expect(shown()).toEqual(['s2']);
	expect(store.isListed('s2')).toBe(true);
	expect(server.asked).toEqual(['s2']);
});

it('keeps the playlist of the later save when the answer to an earlier one is about a deleted playlist', async () => {
	const { shown, server, answer } = await twoSaves('answer', remove);
	expect((await answer())?.id).toBe('s2');
	expect(shown()).toEqual(['s2']);
	expect(server.asked).toEqual(['s1', 's2']);
});

it.each(['was seen', 'was not seen', 'was asked for here'])('shows no playlist when both that two saves made are gone, and the end of the second %s', async (how) => {
	const { store, server, second, shown, answer } = await twoSaves('answer', remove);
	if (how === 'was asked for here') {
		const plain = fetchMock.getMockImplementation()!;
		fetchMock.mockImplementation(async (url: string, init: RequestInit) => init.method === 'DELETE' ? new Response(null, { status: 204 }) : plain(url, init));
		await store.remove(second);
	}
	remove(server);
	if (how === 'was seen') await store.read(second);
	expect(await answer()).toBeUndefined();
	expect(shown()).toEqual([]);
	expect(await toasts()).toEqual([]);
});

it.each<[string, 'request' | 'answer', string | undefined]>([['the late one', 'request', 's2'], ['the shown one', 'answer', 's2'], ['neither', 'answer', undefined]])(
	'calls no playlist certain while it cannot ask which of two is stored, and then finds %s', async (_, held, stored) => {
		const { store, server, shown, daylist, answer } = await twoSaves(held, held === 'answer' ? remove : undefined);
		if (held === 'request' || !stored) remove(server);
		server.reads = 'are cut';
		expect(await answer()).toBeUndefined();
		expect(shown()).toHaveLength(2);
		expect(store.isUnsettled(daylist)).toBe(true);
		expect(server.asked).toHaveLength(2);
		server.reads = 'work';
		// The Daylist reads the first one it finds that is not certain.
		for (let id; (id = shown()[0]) && !(await store.read(id))?.own;);
		expect(shown()).toEqual(stored ? [stored] : []);
		if (stored) expect(store.isUnsettled(daylist)).toBe(false);
	});

/** What the server says of the playlist in the late answer and of the shown one. That one is gone is no proof that the other is there. */
const mixed: [string, 'request' | 'answer', string | undefined, string, string | undefined][] = [
	['the late one is gone, the shown one is there and cannot be read', 'answer', 's2', 's2', undefined],
	['the late one is gone, the shown one is gone too and cannot be read', 'answer', undefined, 's2', undefined],
	['the late one is there and cannot be read, the shown one is gone', 'request', 's2', 's2', undefined],
	['the late one is gone and cannot be read, the shown one is gone too', 'answer', undefined, 's1', undefined],
	['the late one is gone and cannot be read, the shown one is there', 'answer', 's2', 's1', 's2']
];
it.each(mixed)('goes only by a playlist that the server says it has, and otherwise reads the list on return: %s', async (_, held, stored, cut, made) => {
	const { store, server, shown, daylist, answer } = await twoSaves(held, held === 'answer' ? remove : undefined);
	if (held === 'request' || !stored) remove(server);
	server.cut = [cut];
	expect((await answer())?.id).toBe(made);
	expect([...server.asked].sort()).toEqual(['s1', 's2']);
	expect(store.isUnsettled(daylist)).toBe(!made);
	server.lists = true;
	store.recheck(daylist);
	await vi.waitFor(() => expect(store.isUnsettled(daylist)).toBe(false));
	await turn();
	expect(shown()).toEqual(stored ? [stored] : []);
	store.recheck(daylist);
	await turn();
	expect(server.listed).toBe(made ? 0 : 1);
	expect(server.asked).toHaveLength(2);
	expect(await toasts()).toEqual([]);
});

it.each(['is saved again', 'is read again on return'])('does not take a playlist for saved because it cannot be read after another save was lost, and it %s', async (then) => {
	for (const lost of [true, 'and deleted'] as const) {
		if (lost === 'and deleted') newBrowser();
		const { store, server, save, shown, daylist, answer } = await twoSaves('request');
		remove(server);
		Object.assign(server, { lost, cut: ['s1'] });
		expect(await answer()).toBeUndefined();
		expect(store.isUnsettled(daylist)).toBe(true);
		expect((await toasts()).map(({ message }) => message)).toEqual(['We couldn’t check whether that playlist was saved.']);
		const stored = lost === true ? 's2' : then === 'is saved again' ? 's3' : undefined;
		if (then === 'is saved again') expect((await save())?.id).toBe(stored);
		else {
			server.lists = true;
			store.recheck(daylist);
		}
		await vi.waitFor(() => expect(store.isUnsettled(daylist)).toBe(false));
		expect(shown()).toEqual(stored ? [stored] : []);
		expect(server.stored).toBe(stored);
		if (stored) expect(await toasts()).toEqual([]);
	}
});

/** Two saves of which nothing certain is known: s1 is gone, and s2 cannot be read. */
const inDoubt = async () => {
	const all = await twoSaves('answer', remove);
	all.server.cut = ['s2'];
	expect(await all.answer()).toBeUndefined();
	expect(all.store.isUnsettled(all.daylist)).toBe(true);
	return all;
};

it('keeps the doubt about a Daylist when the next save of it is refused', async () => {
	const { store, save, daylist } = await inDoubt();
	const plain = fetchMock.getMockImplementation()!;
	fetchMock.mockImplementation(async (url: string, init: RequestInit) => init.method === 'POST' ? Response.json({ error: { code: 'invalid_request', message: 'no' } }, { status: 400 }) : plain(url, init));
	expect(await save()).toBeUndefined();
	expect(store.isUnsettled(daylist)).toBe(true);
	expect((await toasts()).map(({ message }) => message)).toEqual(['We couldn’t make that playlist.']);
});

it.each(['s2', undefined])('asks about a playlist in doubt that a save names again while another save is lost, and goes by the server: %s', async (stored) => {
	const { store, server, save, shown, daylist } = await inDoubt();
	const plain = fetchMock.getMockImplementation()!;
	let arrive = () => {}, posts = 0;
	fetchMock.mockImplementation(async (url: string, init: RequestInit) => {
		if (init.method === 'POST' && posts++) throw new TypeError('Failed to fetch');
		const reply = await plain(url, init);
		if (init.method === 'POST') await new Promise<void>((resolve) => (arrive = resolve));
		return reply;
	});
	const first = save();
	await vi.waitFor(() => expect(posts).toBe(1));
	const second = save();
	await vi.waitFor(() => expect(posts).toBe(2));
	await turn();
	server.cut = [];
	server.stored = stored;
	arrive();
	expect((await first)?.id).toBe(stored);
	await second;
	expect(shown()).toEqual(stored ? [stored] : []);
	if (stored) expect(store.isUnsettled(daylist)).toBe(false);
});

it('ends the doubt about a Daylist with the account, and brings none to the next one', async () => {
	const { store, daylist } = await inDoubt();
	switchAccount();
	expect(store.isUnsettled(daylist)).toBe(false);
	fetchMock.mockClear();
	store.recheck(daylist);
	await turn();
	expect(calls()).toEqual([]);
});

it('brings no doubt to another account that signs in while the second of two playlists is asked for', async () => {
	const { store, server, daylist, answer } = await twoSaves('answer', remove);
	const plain = fetchMock.getMockImplementation()!;
	let arrive = () => {};
	fetchMock.mockImplementation(async (url: string, init: RequestInit) => {
		if (url.endsWith('/s2')) await new Promise<void>((resolve) => (arrive = resolve));
		return plain(url, init);
	});
	server.cut = ['s2'];
	const first = answer();
	await vi.waitFor(() => expect(calls().at(-1)).toBe('GET /v1/me/playlists/s2'));
	await turn();
	switchAccount();
	arrive();
	expect(await first).toBeUndefined();
	expect(store.isUnsettled(daylist)).toBe(false);
	expect(store.playlists).toEqual([]);
});

it('does not end a doubt with a read from before it', async () => {
	const { store, server, daylist, answer } = await twoSaves('answer', remove);
	const plain = fetchMock.getMockImplementation()!;
	let arrive = () => {}, held = false;
	fetchMock.mockImplementation(async (url: string, init: RequestInit) => {
		const reply = plain(url, init);
		if (url.endsWith('/s2') && !held) {
			held = true;
			await new Promise<void>((resolve) => (arrive = resolve));
		}
		return reply;
	});
	const early = store.read('s2').catch(() => 'cut');
	await vi.waitFor(() => expect(held).toBe(true));
	remove(server);
	server.cut = ['s2'];
	expect(await answer()).toBeUndefined();
	arrive();
	expect(await early).toBe('cut');
	expect(store.isUnsettled(daylist)).toBe(true);
});

it('finds a save whose answer was lost with the list when the Daylist is opened again', async () => {
	const daylist = '2026-12-22-evening', store = await loaded([row('b', 'Road')]);
	fetchMock.mockImplementation(async () => { throw new TypeError('Failed to fetch'); });
	expect(await store.create({ name: 'Evening', tracks: [MBID(1)], daylist })).toBeUndefined();
	expect((await toasts()).map(({ message }) => message)).toEqual(['We couldn’t make that playlist.']);
	fetchMock.mockClear().mockImplementation(async () => Response.json({ folders: [], playlists: [row('a', 'Evening', { daylist }), row('b', 'Road')] }));
	store.recheck(daylist);
	await vi.waitFor(() => expect(store.playlists.map(({ id }) => id)).toEqual(['a', 'b']));
	expect(calls()).toEqual(['GET /v1/me/playlists']);
	expect(await toasts()).toEqual([]);
});

it('looks for a lost save where another one has been answered, and offers no link to a deleted playlist', async () => {
	const { server, shown, answer } = await twoSaves('request');
	remove(server);
	server.lost = true;
	expect(await answer()).toBeUndefined();
	expect(shown()).toEqual([]);
	expect((await toasts()).map(({ message }) => message)).toEqual(['We couldn’t check whether that playlist was saved.']);
});

it.each([['a third playlist', 's3'], ['the same one, which then cannot be read', 's2']])('goes by a third save that is answered while it finds out which of two playlists is stored: %s', async (_, third) => {
	const { store, server, save, shown, answer } = await twoSaves('request');
	remove(server);
	const plain = fetchMock.getMockImplementation()!;
	let arrive = () => {}, held = false;
	fetchMock.mockImplementation(async (url: string, init: RequestInit) => {
		const reply = await plain(url, init);
		if (url.endsWith('/s2') && !held) {
			held = true;
			await new Promise<void>((resolve) => (arrive = resolve));
			if (third === 's2') throw new TypeError('Failed to fetch');
		}
		return reply;
	});
	const first = answer();
	await vi.waitFor(() => expect(held).toBe(true));
	if (third === 's3') remove(server);
	else server.reads = 'are cut';
	expect((await save())?.id).toBe(third);
	arrive();
	expect((await first)?.id).toBe(third);
	expect(shown()).toEqual([third]);
	expect(store.isListed(third)).toBe(true);
});

it('leaves the library of another account alone while it finds out which of two playlists is stored', async () => {
	const { store, server, answer } = await twoSaves('request');
	remove(server);
	const plain = fetchMock.getMockImplementation()!;
	let arrive = () => {}, held = false;
	fetchMock.mockImplementation(async (url: string, init: RequestInit) => {
		const reply = await plain(url, init);
		held = true;
		await new Promise<void>((resolve) => (arrive = resolve));
		return reply;
	});
	const first = answer();
	await vi.waitFor(() => expect(server.asked).toEqual(['s2']));
	await vi.waitFor(() => expect(held).toBe(true));
	switchAccount();
	arrive();
	expect(await first).toBeUndefined();
	expect(store.playlists).toEqual([]);
});

it.each(['a read', 'a deletion here'])('brings no playlist back when the answer to a save names one that %s has since shown to be gone', async (how) => {
	const { evening, store, save } = await openedOnly();
	let arrive = () => {}, posts = 0;
	fetchMock.mockImplementation(async (_: string, { method }: RequestInit) => {
		if (method === 'DELETE') return new Response(null, { status: 204 });
		if (method !== 'POST') return notThere();
		posts++;
		return new Promise((resolve) => (arrive = () => resolve(Response.json(row('a', 'Evening', { daylist: evening }), { status: 201 }))));
	});
	const saving = save();
	await vi.waitFor(() => expect(posts).toBe(1));
	await (how === 'a read' ? store.read('a') : store.remove('a'));
	arrive();
	expect(await saving).toBeUndefined();
	expect(store.playlists.map(({ id }) => id)).toEqual(['b']);
});

it.each([['the read says that it is gone', undefined], ['only the list can be read', 'c']])('does not show the playlist of a save at once when a second one was lost meanwhile, and %s', async (_, listed) => {
	const daylist = '2026-12-22-evening', store = await loaded([row('b', 'Road')]);
	let arrive = () => {}, posts = 0, lists = 0;
	fetchMock.mockImplementation(async (url: string, { method }: RequestInit) => {
		const { pathname } = new URL(url), lost = new TypeError('Failed to fetch');
		if (method === 'POST') {
			if (posts++) throw lost;
			return new Promise((resolve) => (arrive = () => resolve(Response.json(row('a', 'Evening', { daylist }), { status: 201 }))));
		}
		if (!listed) return pathname.endsWith('/a') ? notThere() : Promise.reject(lost);
		if (pathname === '/v1/me/playlists') return lists++, Response.json({ folders: [], playlists: [row('c', 'Evening', { daylist }), row('b', 'Road')] });
		await vi.waitFor(() => expect(lists).toBe(1));
		await turn();
		throw lost;
	});
	const save = () => store.create({ name: 'Evening', tracks: [MBID(1)], daylist }), first = save();
	await vi.waitFor(() => expect(posts).toBe(1));
	const second = save();
	await vi.waitFor(() => expect(posts).toBe(2));
	await turn();
	arrive();
	expect([(await first)?.id, (await second)?.id]).toEqual([listed, listed]);
	expect(store.playlists.map(({ id }) => id)).toEqual(listed ? ['c', 'b'] : ['b']);
	expect((await toasts()).map(({ message }) => message)).toEqual(listed ? [] : ['We couldn’t make that playlist.']);
});

it('keeps a save when an older read of a deleted playlist, which the list never had, arrives after it', async () => {
	const daylist = '2026-12-22-evening', store = await loaded([row('b', 'Road')]);
	let arrive = () => {}, reads = 0;
	fetchMock.mockImplementation(async (url: string, { method }: RequestInit) => {
		if (method === 'POST') return Response.json(row('c', 'Evening', { daylist }), { status: 201 });
		if (!url.includes('/me/playlists/a') || reads++) return notThere();
		return new Promise((resolve) => (arrive = () => resolve(Response.json({ ...row('a', 'Evening', { daylist }), track_mbids: [] }))));
	});
	const read = store.read('a');
	await vi.waitFor(() => expect(reads).toBe(1));
	await store.create({ name: 'Evening', tracks: [MBID(1)], daylist });
	arrive();
	expect(await read).toBeNull();
	expect(store.playlists.map(({ id }) => id)).toEqual(['c', 'b']);
});

it('leaves what an account is told about its Daylist when a playlist that the account before opened from the same part of the day arrives', async () => {
	const evening = '2026-12-22-evening', lost = async () => { throw new TypeError('Failed to fetch'); };
	const store = await loaded([row('b', 'Road')]);
	const save = () => store.create({ name: 'Evening', tracks: [MBID(1)], daylist: evening });
	fetchMock.mockImplementation(lost);
	await save();
	let arrive = () => {};
	fetchMock.mockImplementation(() => new Promise((resolve) => (arrive = () => resolve(Response.json({ ...row('a', 'Evening', { daylist: evening }), track_mbids: [] })))));
	const read = store.read('a');
	await vi.waitFor(() => expect(calls().at(-1)).toBe('GET /v1/me/playlists/a'));
	switchAccount();
	expect(await toasts()).toEqual([]);
	fetchMock.mockImplementation(lost);
	await save();
	const told = await toasts();
	expect(told.map(({ message }) => message)).toEqual(['We couldn’t make that playlist.']);
	arrive();
	await expect(read).rejects.toThrow();
	expect(store.playlists).toEqual([]);
	expect(await toasts()).toEqual(told);
});

it.each([['has heard of', true], ['has not yet heard of', false]])('reports no lost Daylist save as made once another account, which the page %s, signs in while it is looked for', async (_, heard) => {
	const evening = '2026-12-22-evening', done = vi.fn(), asked = vi.fn();
	const store = await loaded([row('a', 'Mix')]);
	const lost = async () => { throw new TypeError('Failed to fetch'); };
	// While a change has no answer, the store asks about its sign-in after it has read the library.
	fetchMock.mockImplementation(lost);
	await store.update('a', { is_public: true });
	fetchMock.mockReset().mockImplementationOnce(lost)
		.mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('mine', 'Evening', { daylist: evening }), row('a', 'Mix')] }));
	const answer = sessions;
	sessions = (init) => {
		asked(store.playlists.map(({ id }) => id));
		switchAccount(heard);
		return answer(init);
	};
	expect(await store.create({ name: 'Evening', tracks: [MBID(1)], daylist: evening }, done)).toBeUndefined();
	expect(asked.mock.calls).toEqual([[['mine', 'a']]]);
	expect(store.playlists).toEqual([]);
	expect(done).not.toHaveBeenCalled();
	expect(await toasts()).toEqual([]);
});

it('saves a Daylist again after its playlist was deleted on another device', async () => {
	const evening = '2026-12-22-evening';
	const store = await loaded([row('a', 'Evening', { daylist: evening }), row('b', 'Road')]);
	const none = () => Response.json({ code: 'not_found', message: 'no' }, { status: 404 });
	fetchMock.mockResolvedValueOnce(none()).mockResolvedValueOnce(none());
	expect(await store.read('a')).toBeNull();
	expect(store.playlists.map(({ id }) => id)).toEqual(['b']);
	fetchMock.mockResolvedValueOnce(Response.json(row('c', 'Evening', { daylist: evening }), { status: 201 }));
	expect((await store.create({ name: 'Evening', tracks: [MBID(1)], daylist: evening }))?.id).toBe('c');
	expect(calls().at(-1)).toBe(`POST /v1/me/playlists?daylist=${evening}`);
	expect(store.playlists.map(({ id, daylist }) => [id, daylist])).toEqual([['c', evening], ['b', undefined]]);
});

it('keeps a Daylist whose answer was lost when a library read from before it lands after it', async () => {
	const evening = '2026-12-22-evening';
	const kept: object[] = [row('b', 'Road')];
	let land = () => {};
	fetchMock.mockImplementation(async (_: string, { method }: RequestInit) => {
		if (method === 'POST') {
			kept.unshift(row('a', 'Evening', { daylist: evening }));
			throw new TypeError('Failed to fetch');
		}
		const reply = Response.json({ folders: [], playlists: kept });
		if (kept.length === 1) await new Promise<void>((resolve) => (land = resolve));
		return reply;
	});
	const { memberPlaylists: store } = await import('./member-playlists.svelte.js');
	const loading = store.load();
	await vi.waitFor(() => expect(calls()).toHaveLength(1));
	expect((await store.create({ name: 'Evening', tracks: [MBID(1)], daylist: evening }))?.id).toBe('a');
	land();
	await loading;
	await turn();
	expect(store.playlists.map(({ id, daylist }) => [id, daylist])).toEqual([['a', evening], ['b', undefined]]);
	expect(await toasts()).toEqual([]);
});

it('keeps a new playlist when a library read from before it lands after it', async () => {
	let land!: (reply: Response) => void;
	const held = new Promise<Response>((done) => (land = done));
	const both = [row('a', 'Evening'), row('b', 'Road')];
	fetchMock.mockReturnValueOnce(held)
		.mockResolvedValueOnce(Response.json(both[0], { status: 201 }))
		.mockResolvedValueOnce(Response.json({ folders: [], playlists: both }));
	const { memberPlaylists: store } = await import('./member-playlists.svelte.js');
	const loading = store.load();
	await vi.waitFor(() => expect(calls()).toHaveLength(1));
	await store.create({ name: 'Evening' });
	land(Response.json({ folders: [], playlists: [both[1]] }));
	await loading;
	await vi.waitFor(() => expect(store.playlists.map(({ id }) => id)).toEqual(['a', 'b']));
	expect(calls()).toEqual(['GET /v1/me/playlists', 'POST /v1/me/playlists', 'GET /v1/me/playlists']);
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
	expect(calls().slice(-2)).toEqual(['GET /v1/me/playlists/a', 'GET /v1/me/playlists/a?positions=2']);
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

it('keeps an imported playlist in the list when an older read of the list arrives late', async () => {
	const store = await loaded([row('a', 'Mix')]);
	let playlists = [row('a', 'Mix')], arrive = () => {};
	fetchMock.mockImplementation(async (url: string, { method }: RequestInit) => {
		if (url.endsWith('/import/confirm')) playlists = [...playlists, row('b', 'Road')];
		if (method !== 'GET') return url.endsWith('/import/confirm') ? Response.json({ id: 'b', created: true }) : new Response(null, { status: 204 });
		const reply = Response.json({ folders: [], playlists });
		await new Promise<void>((resolve) => (arrive = resolve));
		return reply;
	});
	await store.add('a', [MBID(1)]);
	await vi.waitFor(() => expect(calls().at(-1)).toBe('GET /v1/me/playlists'));
	const made = store.importExport('f'.repeat(64), 'Road', [{ title: 'Home demo', artist: '', album: '' }], await store.client(), 'receipt');
	for (let turn = 0; turn < 5; turn++) {
		await new Promise((resolve) => setTimeout(resolve));
		arrive();
	}
	expect(await made).toEqual({ id: 'b', created: true });
	expect(store.playlists.map(({ id }) => id)).toEqual(['a', 'b']);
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
	const { enhancePlaylist } = await import('../catalogue/radio.js'), { heldAccountSession } = await import('../auth-fence.js');
	await enhancePlaylist('a', heldAccountSession());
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

const hanging = () => new Promise<Response>(() => {});
const CODE = '0123456789abcdef';
const answers = (status: number) => async () => Response.json({ code: 'unavailable', message: 'no' }, { status, headers: { 'x-request-id': CODE } });
it.each<[string, (() => Promise<Response>)[], (store: typeof memberPlaylists) => Promise<unknown>]>([
	['a new playlist', [hanging], (store) => store.create()],
	['a new folder', [hanging], (store) => store.createFolder('Folder')],
	['a copy queued behind another edit', [hanging], (store) => Promise.all([store.update('a', { name: 'Mix 2' }), store.duplicate('a')])],
	['a lost edit that waits for another one to finish', [lost, hanging], (store) => Promise.all([store.create(), store.update('a', { name: 'Mix 2' })])],
	['a Delete it is still checking', [answers(503), hanging], (store) => store.remove('a')]
])('stops recovering %s when another account signs in', async (_, replies, edit) => {
	const store = await loaded([row('a', 'Mix')]);
	for (const reply of replies) fetchMock.mockImplementationOnce(reply);
	const edited = edit(store);
	await turn();
	expect(calls()).toHaveLength(1 + replies.length);
	fetchMock.mockImplementation(async () => Response.json({ folders: [], playlists: [row('b', 'Theirs')] }));
	switchAccount();
	await edited;
	await turn();
	expect(calls()).toHaveLength(1 + replies.length);
	expect(await toasts()).toEqual([]);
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

const theirs = async () => Response.json({ folders: [], playlists: [row('b', 'Theirs')] });
it('loads the next library when the account changes at any step of loading the one before', async () => {
	const { memberPlaylists: store } = await import('./member-playlists.svelte.js');
	for (let step = 0; step < 60; step++) {
		fetchMock.mockImplementation(async () => Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
		void store.load();
		for (let n = 0; n < step; n++) await undefined;
		fetchMock.mockImplementation(theirs);
		switchAccount();
		await turn();
		await store.load();
		expect({ step, shown: store.playlists.map(({ name }) => name) }).toEqual({ step, shown: ['Theirs'] });
		switchAccount();
	}
});

it.each<[string, (store: typeof memberPlaylists) => Promise<unknown>]>([
	['a rename and a copy', (store) => Promise.all([store.update('a', { name: 'Mix 2' }), store.duplicate('a')])],
	['a removed song and a new order', (store) => Promise.all([store.removeTrack('a', MBID(1)), store.reorderTracks('a', [MBID(3), MBID(2)])])],
	['a new playlist and a rename', (store) => Promise.all([store.create(), store.update('a', { name: 'Mix 2' })])],
	['a new folder and a cover', (store) => Promise.all([store.createFolder('Folder'), store.setCover('a', null)])]
])('sends neither %s when another account signed in first', async (_, edit) => {
	const store = await loaded([row('a', 'Mix')]);
	fetchMock.mockImplementation(theirs);
	switchAccount(false);
	await edit(store);
	expect(calls()).toEqual(['GET /v1/me/playlists']);
	expect(await toasts()).toEqual([]);
	expect(store).toMatchObject({ status: 'idle', playlists: [], folders: [] });
	expect(store.tracksOf('a')).toBeUndefined();
	await store.load();
	fetchMock.mockImplementation(async () => new Response(null, { status: 204 }));
	expect(await store.reorderTracks('b', [MBID(2), MBID(1)])).toBe(true);
	expect(calls().slice(2)).toEqual(['PUT /v1/me/playlists/b/tracks/order']);
});

it.each<[string, (store: typeof memberPlaylists) => Promise<() => unknown>]>([
	['playlist menu', async (store) => (await import('./playlist-menu.js')).playlistActions(store.get('a')!).find(({ label }) => label === 'Make public')!.run!],
	['folder menu', async () => {
		const { createPlaylistAndOpen } = await import('./playlist-menu.js');
		return () => createPlaylistAndOpen('f');
	}]
])('sends nothing from a %s left open by the account before', async (_, open) => {
	const store = await loaded([row('a', 'Mix')], [{ id: 'f', name: 'Folder' }]);
	const choose = await open(store);
	fetchMock.mockImplementation(theirs);
	switchAccount();
	await store.load();
	await choose();
	await turn();
	expect(calls()).toEqual(['GET /v1/me/playlists', 'GET /v1/me/playlists']);
	expect(store.playlists.map(({ name }) => name)).toEqual(['Theirs']);
});

/** Presses New playlist in a page that has done `first`. B's cookie arrives at `step` of that press, or before it for a page too busy to hear of B. */
async function pressAsBSignsIn(first: () => unknown, heard: boolean, step: number) {
	newBrowser();
	const { memberPlaylists: store } = await import('./member-playlists.svelte.js'), seen: string[] = [];
	let cookie = 'A';
	const signIn = () => { cookie = 'B'; switchAccount(heard); };
	fetchMock.mockImplementation(async (_: string, { method }: RequestInit) => {
		if (method !== 'POST') return Response.json({ folders: [], playlists: [] });
		seen.push(`made by ${cookie}`);
		return Response.json(row('m', 'Mix'), { status: 201 });
	});
	await first();
	if (step < 0) signIn();
	const making = store.create({ name: 'Mix', tracks: [MBID(1)] }, () => void seen.push(`told ${cookie}`));
	for (let n = 0; n < step; n++) await undefined;
	if (step >= 0) signIn();
	await making;
	await turn();
	return [...seen.filter((one) => one.endsWith('B')), ...(heard ? store.playlists : []).map(({ name }) => `B has ${name}`), ...(await toasts()).map(({ message }) => `B reads ${message}`)];
}
const readsNothing = async () => {
	vi.stubGlobal('caches', { keys: async () => { throw new Error('busy'); } });
	await (await import('./member-playlists.svelte.js')).memberPlaylists.load();
	vi.stubGlobal('caches', { keys: async () => [] });
};
const readsElsewhere = async () => void await (await import('../auth-fence.js')).captureAuthFence();

it.each([['has not read who is signed in', () => {}], ['could not read who is signed in', readsNothing], ['read it for another part of the page', readsElsewhere]])('makes a playlist only as the account that pressed, at whatever step another one signs in, when the list %s', async (_, first) => {
	for (const heard of [true, false]) for (let step = 0; step < 24; step++) expect({ heard, step, seen: await pressAsBSignsIn(first, heard, step) }).toEqual({ heard, step, seen: [] });
}, 20_000);

it('makes no playlist from a press that a busy page takes before it hears of another account', async () => {
	expect(await pressAsBSignsIn(readsElsewhere, false, -1)).toEqual([]);
});

it('closes an open playlist dialog when another account signs in', async () => {
	await loaded();
	const { playlistDialogs } = await import('./playlist-dialogs.svelte.js');
	(await import('./playlist-menu.js')).createFolder();
	expect(playlistDialogs.request?.kind).toBe('folder');
	switchAccount();
	expect(playlistDialogs.request).toBeNull();
});

it('makes no playlist from the Liked Songs of the account before', async () => {
	fetchMock.mockImplementationOnce(lost);
	const { memberPlaylists: store } = await import('./member-playlists.svelte.js'), { playlistFromLiked } = await import('./playlist-menu.js');
	await store.load();
	fetchMock.mockImplementationOnce(hanging);
	const made = playlistFromLiked([{ track_mbid: MBID(1) }]);
	await turn();
	fetchMock.mockImplementation(theirs);
	switchAccount();
	await made;
	expect(calls()).toEqual(['GET /v1/me/playlists', 'GET /v1/me/playlists']);
	await store.load();
	fetchMock.mockImplementation(async () => Response.json(row('c', 'Liked Songs'), { status: 201 }));
	await playlistFromLiked([{ track_mbid: MBID(2) }]);
	expect(bodyOf(3)).toEqual({ name: 'Liked Songs', tracks: [{ track_mbid: MBID(2) }] });
});

it.each(['starts', 'asks for songs', 'saves the new order', 'is done'])('says nothing more about an Enhance when another account signs in as it %s', async (moment) => {
	const store = await loaded([row('a', 'Mix')]), song = { mbid: MBID(2), track_id: MBID(2), title: 'Song', artist: 'Artist', available: true };
	fetchMock.mockImplementation(async (url: string, { method = 'GET' }: RequestInit) => {
		if (moment === (url.includes('/v1/radio') ? 'asks for songs' : method === 'PUT' && 'saves the new order')) switchAccount();
		if (method !== 'GET') return new Response(null, { status: 204 });
		return Response.json(url.includes('/v1/radio') ? { items: [song] } : { ...row('a', 'Mix'), track_mbids: [MBID(1)], folders: [], playlists: [row('a', 'Mix')] });
	});
	await store.read('a');
	await import('../catalogue/radio.js');
	(await import('../catalogue/radio-actions.js')).enhanceAction('a').run!();
	const said = async () => (await toasts()).filter(({ message }) => message !== 'Added to Mix');
	if (moment === 'is done') await vi.waitFor(async () => expect(await said()).toMatchObject([{ message: 'Enhanced with 1 song.' }]));
	const undo = (await said())[0]?.action;
	if (moment === 'is done' || moment === 'starts') switchAccount();
	await vi.waitFor(() => expect(store.status).toBe('idle'));
	await turn();
	const sent = calls().length;
	fetchMock.mockImplementation(theirs);
	await store.load();
	undo?.run();
	await turn();
	expect(undo?.label).toBe(moment === 'is done' ? 'Undo' : undefined);
	expect(await said()).toEqual([]);
	expect(calls().slice(sent)).toEqual(['GET /v1/me/playlists']);
	if (moment === 'starts') expect(sent).toBe(2);
});

describe('Enhance next to other edits', () => {
	const suggested = [11, 12, 13].map((n) => ({ mbid: MBID(n), track_id: MBID(n), title: `Song ${n}`, artist: 'Artist', available: true }));
	const label = (mbid: string) => Number(mbid.split('-').at(-1));
	/** A server that keeps the list. `at` runs while it has a request, before (`asked`) or after (`stored`) it does what was asked. */
	async function enhancing(at: { asked?: (what: string) => unknown; stored?: (what: string) => unknown }) {
		const store = await loaded([row('a', 'Mix')]), server = { held: [1, 2, 3, 4].map(MBID) };
		fetchMock.mockImplementation(async (url: string, { method = 'GET', body }: RequestInit) => {
			const what = url.includes('/v1/radio') ? 'radio' : method === 'POST' ? 'add' : method === 'PUT' ? 'order' : method === 'DELETE' ? 'remove' : 'read';
			await at.asked?.(what);
			const sent = body ? JSON.parse(String(body)) : {};
			if (what === 'add') server.held = [...new Set([...server.held, ...sent.tracks.map(({ track_mbid }: { track_mbid: string }) => track_mbid)])];
			if (what === 'order') {
				if ([...sent.track_mbids].sort().join() !== [...server.held].sort().join()) return Response.json({ code: 'conflict', message: 'no' }, { status: 409 });
				server.held = sent.track_mbids;
			}
			if (what === 'remove') server.held = server.held.filter((mbid) => !url.endsWith(mbid));
			await at.stored?.(what);
			if (method !== 'GET') return new Response(null, { status: 204 });
			return Response.json(what === 'radio' ? { items: suggested } : { ...row('a', 'Mix'), track_mbids: server.held, folders: [], playlists: [row('a', 'Mix')] });
		});
		await store.read('a');
		const { enhancePlaylist } = await import('../catalogue/radio.js'), { heldAccountSession } = await import('../auth-fence.js');
		return {
			store, enhance: () => enhancePlaylist('a', heldAccountSession()), held: () => server.held.map(label),
			/** Another device saves this order. */
			arrange: (songs: readonly number[]) => void (server.held = songs.map(MBID)),
			async undo() {
				const action = (await toasts()).findLast((toast) => toast.action)?.action;
				action?.run();
				// A read waits for the edits before it.
				if (action) await store.read('a');
				return action?.label;
			}
		};
	}
	const once = (when: string, run: () => unknown) => {
		let done = false;
		return (what: string) => {
			if (what !== when || done) return;
			done = true;
			return run();
		};
	};

	it('takes back only what it added', async () => {
		const at = await enhancing({});
		await at.enhance();
		expect(at.held()).toEqual([1, 2, 11, 3, 4, 12, 13]);
		expect(await at.undo()).toBe('Undo');
		expect(at.held()).toEqual([1, 2, 3, 4]);
	});

	it('keeps a suggested song that the member added while the suggestions were on their way', async () => {
		const at = await enhancing({ asked: once('radio', () => void at.store.add('a', [MBID(12)])) });
		await at.enhance();
		expect(at.held()).toEqual([1, 2, 11, 3, 4, 13, 12]);
		expect(at.store.tracksOf('a')!.map(label)).toEqual(at.held());
		expect(await at.undo()).toBe('Undo');
		expect(at.held()).toEqual([1, 2, 3, 4, 12]);
	});

	it('keeps a song that the member added and a move made while its own add was on its way', async () => {
		const at = await enhancing({ asked: once('add', () => {
			void at.store.add('a', [MBID(20)]);
			void at.store.reorderTracks('a', [4, 1, 2, 3, 11, 12, 13, 20].map(MBID));
		}) });
		await at.enhance();
		expect(at.held()).toEqual([4, 1, 11, 2, 3, 12, 20, 13]);
		await at.undo();
		expect(at.held()).toEqual([4, 1, 2, 3, 20]);
	});

	it.each<[string, 'asked' | 'stored', number[]]>([
		['only the reply was lost', 'stored', [1, 2, 3, 4, 11, 12, 13]],
		['another device then moved the songs', 'stored', [13, 12, 11, 4, 3, 2, 1]],
		['its own request was lost and another device stored the same songs', 'asked', [1, 2, 3, 4, 13, 12, 11]]
	])('leaves the playlist as it is saved when %s', async (_, moment, order) => {
		const at = await enhancing({ [moment]: once('add', () => {
			at.arrange(order);
			return lost();
		}) });
		await at.enhance();
		expect((await toasts()).map(({ message }) => message)).toEqual(['Now in Mix', 'This playlist has the 3 songs we suggested.']);
		expect(await at.undo()).toBeUndefined();
		expect(at.held()).toEqual(order);
		expect(calls().filter((call) => !call.startsWith('GET'))).toEqual(['POST /v1/me/playlists/a/tracks']);
		expect(at.store.tracksOf('a'), 'an order that may not be the saved one').toBeUndefined();
	});

	it('sends nothing for an account that signed in again while the suggestions were on their way', async () => {
		const at = await enhancing({ asked: once('radio', async () => {
			switchAccount();
			await at.store.load();
			await at.store.read('a');
		}) });
		await at.enhance();
		expect(calls().filter((call) => !call.startsWith('GET'))).toEqual([]);
		expect(await toasts()).toEqual([]);
	});
});

it.each<[string, (menu: typeof import('./playlist-menu.js')) => unknown]>([
	['Create playlist', ({ createPlaylistAndOpen }) => createPlaylistAndOpen()],
	['Make this a playlist', ({ playlistFromLiked }) => playlistFromLiked([{ track_mbid: MBID(1) }])]
])('opens the result of %s only if the member is still on the page they asked from', async (_, choose) => {
	const menu = await import('./playlist-menu.js'), store = await loaded();
	for (const [id, page] of [['c', '/library'], ['d', '/search']] as const) {
		vi.stubGlobal('location', { pathname: '/library' });
		let answer = (_: Response) => {};
		fetchMock.mockImplementationOnce(() => new Promise((resolve) => (answer = resolve)));
		const made = choose(menu);
		await turn();
		vi.stubGlobal('location', { pathname: page });
		answer(Response.json(row(id, 'New'), { status: 201 }));
		await made;
	}
	expect(went).toEqual(['/playlist/c']);
	expect(store.playlists.map(({ id }) => id)).toEqual(['d', 'c']);
});

it('takes nothing from the next account when a Delete ends late', async () => {
	const store = await loaded([row('a', 'Mix')]);
	fetchMock.mockImplementation(async () => new Response(null, { status: 204 }));
	let leave = () => {};
	const removed = store.remove('a', () => new Promise<void>((resolve) => (leave = resolve)));
	await turn();
	switchAccount();
	fetchMock.mockImplementation(async () => Response.json({ folders: [], playlists: [row('a', 'Theirs')] }));
	await store.load();
	leave();
	expect(await removed).toBe(false);
	expect(store.playlists.map(({ name }) => name)).toEqual(['Theirs']);
});

it.each<[string, (menu: typeof import('./playlist-menu.js'), id: string) => () => unknown, string?]>([
	['Duplicate', ({ playlistActions }, id) => playlistActions(row(id, 'Mix')).find(({ label }) => label === 'Duplicate')!.run!, 'Made Private'],
	['New playlist', ({ addToPlaylistAction }) => addToPlaylistAction([{ track_mbid: MBID(1) }]).children![0]!.run!, 'Added to Private'],
	['Create playlist', ({ createPlaylistAndOpen }) => () => createPlaylistAndOpen()],
	['Make this a playlist', ({ playlistFromLiked }) => () => playlistFromLiked([{ track_mbid: MBID(1) }])]
])('keeps the result of %s with the account that asked for it', async (_, choose, message) => {
	const menu = await import('./playlist-menu.js'), { clearToasts, readToasts } = await import('../shell/toasts.js');
	const store = await loaded([row('a', 'Mix')]);
	const click = () => {
		fetchMock.mockImplementation(async () => Response.json(row('c', 'Private'), { status: 201 }));
		choose(menu, 'a')();
	};
	const works = async () => {
		click();
		await vi.waitFor(() => expect(message ? readToasts() : went).toHaveLength(1));
		expect(readToasts().map((toast) => toast.message)).toEqual(message ? [message] : []);
		readToasts()[0]?.action?.run();
		expect(went.splice(0)).toEqual(['/playlist/c']);
		clearToasts();
	};
	await works();
	let seen = 0;
	for (const heard of [true, false]) for (let step = 0; step < 60; step++) {
		click();
		for (let n = 0; n < step; n++) await undefined;
		const view = readToasts()[0]?.action;
		seen += went.splice(0).length + (view ? 1 : 0);
		switchAccount(heard);
		await turn();
		view?.run();
		expect({ heard, step, shown: readToasts().length, went }).toEqual({ heard, step, shown: view && !heard ? 1 : 0, went: [] });
		switchAccount();
		expect(readToasts()).toEqual([]);
		fetchMock.mockImplementation(async () => Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
		await store.load();
	}
	expect(seen).toBeGreaterThan(0);
	await works();
});

it('reads no suggestions for the account before, but opens a playlist the new one asks for', async () => {
	const store = await loaded([row('a', 'Mix')]);
	switchAccount(false);
	await expect(store.recommendations('a')).rejects.toThrow();
	expect(calls()).toEqual(['GET /v1/me/playlists']);
	fetchMock.mockResolvedValueOnce(Response.json({ ...row('b', 'Theirs'), track_mbids: [] }));
	expect((await store.read('b'))?.playlist.name).toBe('Theirs');
});

it('stops waiting for an edit when the reader leaves the playlist', async () => {
	const store = await loaded([row('a', 'Mix')]);
	fetchMock.mockImplementationOnce(hanging);
	void store.update('a', { name: 'Mix 2' });
	const reader = new AbortController(), read = store.read('a', reader.signal);
	await turn();
	reader.abort();
	await expect(read).rejects.toMatchObject({ name: 'AbortError' });
	expect(calls()).toEqual(['GET /v1/me/playlists', 'PATCH /v1/me/playlists/a']);
});

it('keeps one account’s device-local playlists out of the next account', async () => {
	prove();
	owner.settle = () => prove('next sign-in', 'first+');
	kept.set(`${UNSENT_KEY}.parcel`, '');
	legacy.list = [{ id: 'local-1', title: 'Old mix', trackIds: [MBID(1)] }];
	let settle = () => {};
	legacy.settled = new Promise((resolve) => (settle = resolve));
	const store = await loaded();
	switchAccount();
	legacy.list = [{ id: 'local-2', title: 'Theirs', trackIds: [MBID(2)] }];
	fetchMock.mockImplementation(async (_, { method }: RequestInit) => method === 'GET' ? theirs() : new Response(null, { status: 204 }));
	await store.load();
	settle();
	await vi.waitFor(() => expect(legacy.dropped).toEqual([['local-2']]));
	expect(bodyOf(2)).toEqual({ session_binding: 'next sign-in', playlists: [{ local_id: 'local-2', name: 'Theirs', track_mbids: [MBID(2)] }] });
	expect(calls().filter((call) => call.startsWith('POST'))).toHaveLength(1);
});

it.each<[string, number, (store: typeof memberPlaylists) => Promise<boolean>, object | undefined]>([
	['Making private…', 200, (store) => store.update('a', { is_public: false }), { is_public: false }],
	['Making private…', 403, (store) => store.update('a', { is_public: false }), { is_public: true }],
	['Deleting…', 200, (store) => store.remove('a'), undefined],
	['Deleting…', 503, (store) => store.remove('a'), { is_public: true }]
])('says only “%s”, past an edit that stalls, until the server answers %i', async (pending, status, end, after) => {
	const store = await loaded([row('a', 'Mix', { is_public: true })]);
	const replies: ((reply: Response) => void)[] = [];
	fetchMock.mockImplementation(async (_, { method }: RequestInit) => method === 'GET'
		? Response.json({ folders: [], playlists: [row('a', 'Mix 2', { is_public: true })] }) : new Promise<Response>((resolve) => replies.push(resolve)));
	const renamed = store.update('a', { name: 'Mix 2' }), ended = end(store);
	await turn();
	expect(replies).toHaveLength(2);
	expect(store.get('a')).toMatchObject({ is_public: true, pending });
	replies[1]!(Response.json(row('a', 'Mix'), { status }));
	await turn();
	expect(store.get('a')?.pending).toBeUndefined();
	replies[0]!(Response.json(row('a', 'Mix 2')));
	expect(await Promise.all([renamed, ended])).toEqual([true, status === 200]);
	if (after) expect(store.get('a')).toMatchObject(after);
	else expect(store.playlists).toEqual([]);
});

it.each<[string, string, number, (store: typeof memberPlaylists) => Promise<unknown>[]]>([
	['Make private', 'Make public', 1, (store) => [store.update('a', { is_public: true }), store.update('a', { is_public: false })]],
	['Delete', 'the copy it would leave without a source', 1, (store) => [store.duplicate('a'), store.remove('a')]],
	['a rename', 'an earlier one that Make private overtook', 2, (store) => [store.update('a', { name: 'Mix 2' }), store.update('a', { is_public: false }), store.update('a', { name: 'Mix 3' })]]
])('sends %s only after %s', async (_, __, sent, edits) => {
	const store = await loaded([row('a', 'Mix')]);
	let release = (_: Response) => {};
	fetchMock.mockImplementationOnce(() => new Promise((resolve) => (release = resolve))).mockImplementation(async () => Response.json(row('a', 'Mix')));
	const made = edits(store);
	await turn();
	expect(calls()).toHaveLength(1 + sent);
	release(Response.json(row('c', 'Mix (copy)'), { status: 201 }));
	await Promise.all(made);
	expect(calls()).toHaveLength(1 + made.length);
});

it.each<[string, object[]]>([
	['leaves it out', []],
	['still calls it private', [row('a', 'Mix')]]
])('can make a playlist it has opened private when an older list %s', async (_, playlists) => {
	const { memberPlaylists: store } = await import('./member-playlists.svelte.js');
	let list = (_: Response) => {};
	fetchMock.mockImplementationOnce(() => new Promise((resolve) => (list = resolve)))
		.mockResolvedValueOnce(Response.json({ ...row('a', 'Mix', { is_public: true }), track_mbids: [] }))
		.mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('a', 'Mix', { is_public: true })] })).mockResolvedValueOnce(Response.json(row('a', 'Mix')));
	const loading = store.load();
	await turn();
	await store.read('a');
	list(Response.json({ folders: [], playlists }));
	await loading;
	expect(store.get('a')?.is_public).toBe(true);
	expect(await store.update('a', { is_public: false })).toBe(true);
	expect(bodyOf(3)).toEqual({ is_public: false });
});

const ENDS: [string, (store: typeof memberPlaylists) => Promise<boolean>, string, string][] = [
	['Delete', (store) => store.remove('a'), 'We couldn’t delete that playlist.', 'We couldn’t check whether that playlist was deleted.'],
	['Make private', (store) => store.update('a', { is_public: false }), 'We couldn’t save that change.', 'We couldn’t check whether that change was saved.']
];
const REPLIES: [string, () => Promise<Response>, string, (failed: string, unsure: string) => string[]][] = [
	['is lost', lost, 'saved', () => []],
	['is a 503', answers(503), 'saved', () => []],
	['is a 404', answers(404), 'saved', () => []],
	['is lost', lost, 'not saved yet', (_, unsure) => [unsure]],
	['is a 503', answers(503), 'not saved yet', (_, unsure) => [CODE, unsure]],
	['is a 404', answers(404), 'not saved', (failed) => [CODE, failed]],
	['is a 404', answers(404), 'unreadable', (_, unsure) => [CODE, unsure]],
	['is lost', lost, 'unreadable', (_, unsure) => [unsure]],
	['is a refusal', answers(403), 'unreadable', (failed) => [failed]]
];
it.each(ENDS.flatMap(([name, end, failed, unsure]) => REPLIES.map(([reply, send, state, said]) => ({ name, end, reply, send, state, said: said(failed, unsure) }))))(
	'says only what is known of $name when its reply $reply and the change is $state', async ({ name, end, send, state, said }) => {
		const store = await loaded([row('a', 'Mix', { is_public: true })]);
		const before = row('a', 'Mix', { is_public: true });
		fetchMock.mockImplementationOnce(send).mockImplementation(async (url: string) => {
			if (state === 'unreadable') return lost();
			if (!url.endsWith('/a')) return Response.json({ folders: [], playlists: [before] });
			if (state === 'saved' && name === 'Delete') return answers(404)();
			return Response.json({ ...before, is_public: state !== 'saved', track_mbids: [] });
		});
		expect(await end(store)).toBe(state === 'saved');
		expect((await toasts()).map(({ message, requestId }) => message || requestId)).toEqual(said);
		const unsure = name === 'Make private' && said.some((text) => text.includes('couldn’t check')) && { pending: 'Visibility unknown' };
		expect(store.get('a')).toEqual(state !== 'saved' ? { ...before, ...unsure } : name === 'Delete' ? undefined : expect.objectContaining({ is_public: false }));
	});

it('keeps saying “Deleting…”, and deletes once, when the playlist is made private meanwhile', async () => {
	const store = await loaded([row('a', 'Mix', { is_public: true })]);
	let deleted = () => {};
	fetchMock.mockImplementationOnce(() => new Promise((resolve) => (deleted = () => resolve(new Response(null, { status: 204 })))))
		.mockImplementation(async () => Response.json(row('a', 'Mix')));
	const removed = store.remove('a');
	await turn();
	const made = store.update('a', { is_public: false });
	expect(store.get('a')?.pending).toBe('Deleting…');
	expect(await made).toBe(true);
	expect(store.get('a')).toMatchObject({ is_public: false, pending: 'Deleting…' });
	expect(await store.remove('a')).toBe(false);
	deleted();
	expect(await removed).toBe(true);
	expect(calls().filter((call) => call.startsWith('DELETE'))).toHaveLength(1);
});

it('sends Make private once, and says so until the server answers', async () => {
	const store = await loaded([row('a', 'Mix', { is_public: true })]);
	let answer = () => {};
	fetchMock.mockImplementation(async (_, { method }: RequestInit) => method === 'GET'
		? Response.json({ folders: [], playlists: [row('a', 'Mix', { is_public: true })] })
		: new Promise((resolve) => (answer = () => resolve(Response.json({ code: 'forbidden', message: 'no' }, { status: 403 })))));
	const first = store.update('a', { is_public: false });
	await turn();
	expect(await store.update('a', { is_public: false })).toBe(false);
	expect(store.get('a')?.pending).toBe('Making private…');
	answer();
	expect(await first).toBe(false);
	expect(store.get('a')).toEqual(row('a', 'Mix', { is_public: true }));
	expect(calls().filter((call) => call.startsWith('PATCH'))).toHaveLength(1);
});

it.each(['before', 'after'])('drops a playlist that a read finds deleted when an older list arrives %s it', async (arrives) => {
	const store = await loaded([row('a', 'Mix'), row('b', 'Road')]);
	let list = () => {};
	fetchMock.mockImplementation(async (url: string, { method }: RequestInit) => {
		if (method !== 'GET') return lost();
		return url.endsWith('/playlists') ? Response.json({ folders: [], playlists: [row('b', 'Road')] }) : answers(404)();
	}).mockImplementationOnce(lost)
		.mockImplementationOnce(() => new Promise((resolve) => (list = () => resolve(Response.json({ folders: [], playlists: [row('a', 'Mix'), row('b', 'Road')] })))));
	const failed = store.createFolder('Folder');
	await turn();
	if (arrives === 'before') {
		list();
		await failed;
		expect(store.get('a')).toBeDefined();
	}
	expect(await store.read('a')).toBeNull();
	list();
	await failed;
	expect(store.playlists.map(({ id }) => id)).toEqual(['b']);
});

type Store = typeof memberPlaylists;
/** The server, by hand: what it holds, how it answers the next changes, and when an unanswered one lands. */
function server(is_public: boolean) {
	const at = { is_public, how: [] as string[], late: [] as (() => void)[], answer: () => {} };
	fetchMock.mockImplementation(async (url: string, { method, body }: RequestInit) => {
		if (method === 'GET') return Response.json(url.endsWith('/a') ? { ...pub(at.is_public), track_mbids: [] } : { folders: [], playlists: [pub(at.is_public)] });
		const how = at.how.shift() ?? 'saved', wanted = JSON.parse(body as string).is_public as boolean;
		if (how === 'refused') return answers(403)();
		if (how !== 'saved') {
			at.late.push(() => (at.is_public = wanted));
			if (how === 'slow') return new Promise((resolve) => (at.answer = () => resolve(Response.json(pub(wanted)))));
			return how === 'lost' ? lost() : hanging();
		}
		at.is_public = wanted;
		return Response.json(pub(wanted));
	});
	return at;
}
const says = (store: Store) => { const { pending, is_public } = store.get('a')!; return pending ?? (is_public ? 'Public' : 'Private'); };
const offers = async (store: Store) => (await import('./playlist-menu.js')).playlistActions(store.get('a')!)
	.filter(({ label }) => /private|public|link/.test(label)).map(({ label, hint }) => (hint ? `${label}: ${hint.split('.')[0]}` : label));
const UNSURE = 'Visibility unknown', BOTH = ['Make private', 'Make public'];

it('says “Making public…”, never Public, until the server has saved it', async () => {
	const store = await loaded([pub(false)]);
	let answer = () => {};
	fetchMock.mockImplementationOnce(() => new Promise((resolve) => (answer = () => resolve(Response.json(pub(true))))));
	const made = store.update('a', { is_public: true });
	await turn();
	expect([says(store), await offers(store)]).toEqual(['Making public…', BOTH]);
	answer();
	expect(await made).toBe(true);
	expect([says(store), await offers(store)]).toEqual(['Public', ['Make private: Public now', 'Copy link']]);
});

it.each([true, false])('calls a playlist neither Private nor Public until an unanswered change to is_public %s shows up', async (wanted) => {
	const at = server(!wanted), store = await loaded([pub(!wanted)]);
	at.how = ['lost'];
	expect(await store.update('a', { is_public: wanted })).toBe(false);
	await store.read('a');
	expect([says(store), await offers(store)]).toEqual([UNSURE, BOTH]);
	at.late[0]!();
	await store.read('a');
	expect(says(store)).toBe(wanted ? 'Public' : 'Private');
	expect(await store.update('a', { is_public: !wanted })).toBe(true);
	expect(says(store)).toBe(wanted ? 'Private' : 'Public');
});

it('is certain of Make private after a lost Make public only when that one has landed before it', async () => {
	const at = server(false), store = await loaded([pub(false)]);
	at.how = ['lost'];
	await store.update('a', { is_public: true });
	expect(await store.update('a', { is_public: false })).toBe(true);
	expect([says(store), (await toasts()).at(-1)?.message]).toEqual([UNSURE, 'That change was saved, but an earlier one could still undo it.']);
	at.late[0]!();
	expect(await store.update('a', { is_public: false })).toBe(true);
	expect([says(store), at.is_public]).toEqual(['Private', false]);
	expect(await store.update('a', { is_public: false })).toBe(true);
	expect(says(store)).toBe('Private');
});

it('keeps the older of two lost changes in doubt when the other one shows up', async () => {
	const at = server(false), store = await loaded([pub(false)]);
	at.how = ['lost', 'lost'];
	await store.update('a', { is_public: true });
	await store.update('a', { is_public: false });
	at.late[0]!();
	await store.read('a');
	expect([store.get('a')?.is_public, says(store)]).toEqual([true, UNSURE]);
	at.late[1]!();
	await store.read('a');
	expect(says(store)).toBe('Private');
});

it('says what was asked last while changes wait for each other, and drops a refused one', async () => {
	const at = server(true), store = await loaded([pub(true)]);
	at.how = ['saved', 'saved', 'refused'];
	const said: string[] = [], made = [false, true, false].map((is_public) => {
		const done = store.update('a', { is_public });
		said.push(says(store));
		return done;
	});
	expect(said).toEqual(['Making private…', 'Making public…', 'Making private…']);
	expect(await Promise.all(made)).toEqual([true, true, false]);
	expect(says(store)).toBe('Public');
});

/** Reads that wait: the server looks at what it holds when `see` runs, and its reply arrives with `send`. Every change it is sent gets no answer. */
function waiting(at: { is_public: boolean; songs: number }) {
	const reads: { see: () => void; send: () => void }[] = [];
	fetchMock.mockImplementation((url: string, { method }: RequestInit) => {
		if (method !== 'GET') return lost();
		let seen: object | undefined;
		const see = () => (seen ??= row('a', 'Mix', { is_public: at.is_public, track_count: at.songs, ...(url.endsWith('/a') && { track_mbids: songs(at.songs) }) }));
		return new Promise((resolve) => reads.push({ see, send: () => {
			see();
			resolve(Response.json(url.endsWith('/a') ? seen : { folders: [], playlists: [seen] }));
		} }));
	});
	return reads;
}
const songs = (count: number) => Array.from({ length: count }, (_, n) => MBID(n));
const until = async (done: () => boolean) => { for (let n = 0; n < 50 && !done(); n++) await turn(); };

it.each(['the list, then the playlist', 'the playlist, then the list', 'the playlist, then the playlist'])(
	'shows what the server holds after two reads that overlap, asked for %s, whichever it looked at first and whichever arrives first', async (order) => {
		const wrong: string[] = [];
		for (const own of ['no change of its own', 'its own still to land', 'its own landed before both']) for (const ends of [false, true]) for (const looked of [0, 1]) for (const arrives of [0, 1]) {
			newBrowser();
			const lands = own.endsWith('both'), at = { is_public: !ends, songs: 1 }, store = await loaded([pub(lands ? ends : !ends)]);
			let reads = waiting({ is_public: lands ? ends : !ends, songs: 1 }), done = own.startsWith('no');
			/** Answers the reads from this one on as they come. */
			const rest = async (index: number) => { for (let n = 0; n < 50 && !done; n++) { await turn(); reads[index++]?.send(); } };
			if (!done) {
				void store.update('a', { is_public: lands ? !ends : ends }).then(() => (done = true));
				await rest(0);
			}
			reads = waiting(at);
			const asked: Promise<unknown>[] = [];
			for (const what of order.split(', then ')) {
				asked.push(what === 'the list' ? store.createFolder('Folder') : store.read('a'));
				await until(() => reads.length === asked.length);
			}
			reads[looked]!.see();
			Object.assign(at, { is_public: ends, songs: 2 });
			reads[1 - looked]!.see();
			reads[arrives]!.send();
			await turn();
			reads[1 - arrives]!.send();
			done = false;
			void Promise.all(asked).then(() => (done = true));
			await rest(2);
			// A tab that never saw its own change land still has to doubt it. The list has no songs, so a playlist read before the change keeps the older ones.
			const label = says(store), count = store.tracksOf('a')?.length, right = ends ? 'Public' : 'Private', last = order.split(', then ')[1 - looked];
			if ((label !== right && !(lands && label === UNSURE)) || (last === 'the playlist' && count !== 2))
				wrong.push(`${own}; it looked at ${looked ? 'the second' : 'the first'} first; ${arrives ? 'the second' : 'the first'} arrived first: ${label} with ${count} songs, not ${right} with 2`);
		}
		expect(wrong).toEqual([]);
	}
);

it.each(['arrives', 'is lost'])('says neither Private nor Public while two replies disagree, until a third %s', async (third) => {
	const at = { is_public: false, songs: 0 }, store = await loaded([pub(false)]), reads = waiting(at);
	const read = store.read('a'), failed = store.createFolder('Folder');
	await until(() => reads.length === 2);
	reads[0]!.send();
	await read;
	expect(says(store)).toBe('Private');
	at.is_public = true;
	reads[1]!.send();
	if (third === 'is lost') fetchMock.mockImplementation(lost);
	else await until(() => reads.length === 3);
	await turn();
	expect([says(store), await offers(store)]).toEqual([UNSURE, BOTH]);
	if (third === 'arrives') reads[2]!.send();
	await failed;
	expect([says(store), await offers(store)]).toEqual(third === 'arrives' ? ['Public', ['Make private: Public now', 'Copy link']] : [UNSURE, BOTH]);
	fetchMock.mockReset();
	fetchMock.mockResolvedValueOnce(Response.json(pub(false)));
	expect(await store.update('a', { is_public: false })).toBe(true);
	expect(says(store)).toBe('Private');
});

it.each(['has its library', 'is still reading it'])('follows a change of visibility made in another tab while this one %s', async (when) => {
	const at = server(false), { memberPlaylists: tab } = await import('./member-playlists.svelte.js');
	const told = () => window.dispatchEvent(Object.assign(new Event('storage'), { key: 'nntune.playlist.access.v1.change' }));
	let first = () => {};
	if (when === 'is still reading it') fetchMock.mockImplementationOnce(() => new Promise((resolve) => (first = () => resolve(Response.json({ folders: [], playlists: [pub(false)] })))));
	const loading = tab.load();
	if (when === 'has its library') await loading;
	else await vi.waitFor(() => expect(fetchMock).toHaveBeenCalledOnce());
	vi.resetModules();
	const other = await loaded([pub(false)]);
	await other.update('a', { is_public: true });
	told();
	first();
	await loading;
	await vi.waitFor(() => expect(says(tab)).toBe('Public'));
	let answer = () => {};
	fetchMock.mockImplementationOnce(() => new Promise((resolve) => (answer = () => {
		at.is_public = false;
		resolve(Response.json(pub(false)));
	})));
	const made = other.update('a', { is_public: false });
	await vi.waitFor(() => expect(doubt()).toContain(about('a')));
	told();
	await vi.waitFor(() => expect(says(tab)).toBe(UNSURE));
	answer();
	await made;
	told();
	expect(says(tab)).toBe(UNSURE);
	await vi.waitFor(() => expect(says(tab)).toBe('Private'));
	at.how = ['lost'];
	await other.update('a', { is_public: true });
	told();
	await vi.waitFor(() => expect(says(tab)).toBe(UNSURE));
});

it.each(['lost', 'still on its way'])('still doubts a change after a reload when its answer was %s, and forgets it for the next account', async (how) => {
	const at = server(false), before = await loaded([pub(false)]);
	at.how = [how];
	void before.update('a', { is_public: true });
	await vi.waitFor(() => expect(at.late).toHaveLength(1));
	vi.resetModules();
	const store = await loaded([pub(false)]);
	expect(says(store)).toBe(UNSURE);
	at.late[0]!();
	await store.read('a');
	expect(says(store)).toBe('Public');
	at.how = ['lost'];
	await store.update('a', { is_public: false });
	expect(says(store)).toBe(UNSURE);
	switchAccount();
	sessions = () => Response.json({ session_binding: 'theirs', same_member: false });
	await store.load();
	expect(says(store)).toBe('Public');
});

it.each(['the same account', 'another account', 'an account that cannot be named'])('after a sign-in with no result, reads a change without an answer as that of %s', async (whose) => {
	const at = server(false), before = await loaded([pub(false)]);
	at.how = ['lost'];
	await before.update('a', { is_public: true });
	const was = doubt();
	switchAccount();
	if (whose !== 'the same account') owner.signIn = () => undefined;
	if (whose === 'another account') sessions = () => Response.json({ session_binding: 'theirs', same_member: false });
	else if (whose !== 'the same account') sessions = () => new Response(null, { status: 503 });
	vi.resetModules();
	const store = await loaded([pub(false)]);
	expect(says(store)).toBe(whose === 'another account' ? 'Private' : UNSURE);
	expect(doubt()).toBe(whose === 'another account' ? '' : was);
	if (!whose.startsWith('an account')) return;
	const sent = calls().filter((call) => call.startsWith('PATCH')).length;
	expect(await store.update('a', { is_public: false })).toBe(false);
	expect(calls().filter((call) => call.startsWith('PATCH'))).toHaveLength(sent);
	at.late[0]!();
	await store.read('a');
	expect([says(store), doubt()]).toEqual(['Public', '']);
});

it.each(['first', 'at the same time'])('still doubts a Make public of another tab when this tab, which asked %s, hears that it is private', async (asked) => {
	const at = server(true), tab = await loaded([pub(true)]);
	vi.resetModules();
	const other = await loaded([pub(true)]);
	let answer = () => {};
	fetchMock.mockImplementationOnce(() => new Promise((resolve) => (answer = () => {
		at.is_public = false;
		resolve(Response.json(pub(false)));
	})));
	at.how = ['lost'];
	const made = tab.update('a', { is_public: false });
	if (asked === 'first') await vi.waitFor(() => expect(doubt()).toContain(about('a')));
	await other.update('a', { is_public: true });
	answer();
	expect(await made).toBe(true);
	expect(says(tab)).toBe(UNSURE);
	vi.resetModules();
	const reloaded = await loaded([pub(false)]);
	expect(says(reloaded)).toBe(UNSURE);
	at.late[0]!();
	await reloaded.read('a');
	expect(says(reloaded)).toBe('Public');
});

it.each(['its own, before the other tab asks', 'its own, the older of the two', 'its own, the newer of the two'])('still doubts a Make public of another tab after its own was saved, when a read showed %s, first', async (landed) => {
	const at = server(false), tab = await loaded([pub(false)]);
	vi.resetModules();
	const other = await loaded([pub(false)]);
	const ask = async (store: Store, how: string) => {
		at.how = [how];
		const made = store.update('a', { is_public: true });
		await vi.waitFor(() => expect(at.how).toEqual([]));
		return { made };
	};
	if (landed.endsWith('newer of the two')) await ask(other, 'still on its way');
	const { made } = await ask(tab, 'slow'), land = at.late.pop()!;
	if (landed.endsWith('asks')) land();
	if (!landed.endsWith('newer of the two')) await ask(other, 'still on its way');
	if (!landed.endsWith('asks')) {
		land();
		vi.resetModules();
		await (await loaded([pub(false)])).read('a');
	}
	at.answer();
	expect(await made).toBe(true);
	expect(says(tab)).toBe('Public');
	expect(await tab.update('a', { is_public: false })).toBe(true);
	expect([at.is_public, says(tab)]).toEqual([false, UNSURE]);
	vi.resetModules();
	const reloaded = await loaded([pub(false)]);
	expect([says(reloaded), await offers(reloaded)]).toEqual([UNSURE, BOTH]);
	at.late[0]!();
	await reloaded.read('a');
	expect(says(reloaded)).toBe('Public');
});

it('still doubts a Make public of another tab when a read shows this tab that its own Make private landed', async () => {
	const at = server(true), tab = await loaded([pub(true)]);
	vi.resetModules();
	const other = await loaded([pub(true)]);
	at.how = ['lost', 'lost'];
	await tab.update('a', { is_public: false });
	at.late[0]!();
	let answer = () => {};
	fetchMock.mockImplementationOnce(() => new Promise((resolve) => (answer = () => resolve(Response.json({ ...pub(false), track_mbids: [] })))));
	const read = tab.read('a');
	await turn();
	await other.update('a', { is_public: true });
	answer();
	await read;
	expect([tab.get('a')?.is_public, says(tab), says(other)]).toEqual([false, UNSURE, UNSURE]);
});

it.each(['signed out', 'signed in elsewhere', 'expired'])('keeps only a hash of each playlist without an answer and the mark of the sign-in after its account has %s, however late the answers', async (how) => {
	const { invalidateLibraryCache } = await import('./cache.js');
	const both = [pub(false), row('b', 'Road')], store = await loaded(both), stored = () => doubt().split(',[').map((one) => one.replace(/^\[?/, '[')).toSorted();
	const left = ['a', 'b'].map((id) => JSON.stringify([about(id), 0, 1, 'mark of sign-in'])).toSorted();
	let answer = (_: Response) => {};
	fetchMock.mockImplementationOnce(lost).mockResolvedValueOnce(Response.json({ ...pub(false), track_mbids: [] }))
		.mockResolvedValueOnce(Response.json({ folders: [], playlists: both }));
	await store.update('a', { is_public: true });
	fetchMock.mockImplementation(() => new Promise((resolve) => (answer = resolve)));
	const change = store.update('b', { is_public: true });
	await vi.waitFor(() => expect(stored()).toEqual(left));
	if (how !== 'expired') switchAccount(how === 'signed out');
	await invalidateLibraryCache();
	expect(stored()).toEqual(left);
	answer(Response.json(row('b', 'Road', { is_public: true })));
	await change;
	await turn();
	// A tab whose session only expired still takes the answer. One with another sign-in leaves it to the server to say what became of the change.
	expect(stored()).toEqual(left.filter((one) => how !== 'expired' || one.includes(about('a'))));
});

it('still doubts an unanswered change where nothing can be stored', async () => {
	vi.stubGlobal('window', Object.assign(new EventTarget(), { localStorage: { getItem: (key: string) => (key === AUTH_GENERATION_KEY ? 'first' : null) } }));
	const at = server(false), store = await loaded([pub(false)]);
	at.how = ['lost'];
	await store.update('a', { is_public: true });
	await store.read('a');
	expect(says(store)).toBe(UNSURE);
});
