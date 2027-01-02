import { createHash } from 'node:crypto';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { AUTH_GENERATION_KEY, AUTH_LOCK, PENDING_PREFIX, PENDING_SIGN_OUT_KEY } from '../auth-fence.js';
import { LIBRARY_AUTH_CONTEXT_KEY, LIBRARY_OWNER_KEY, LIBRARY_SESSION_BINDING_KEY, UNSENT_KEY } from './cache.js';
import type { memberPlaylists, PlaylistDetails } from './member-playlists.svelte.js';
import { about, isAccessKey } from './playlist-access.js';
import contractRaw from '../../../../../workers/api/tests/fixtures/api-web-contract.json?raw';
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
let onPendingMarker: ((op: 'write' | 'clear') => void) | undefined;
let swMessages: Array<{ type: string; id?: string; lock?: string; path?: string; base?: string; fromGen?: string; nextGen?: string; binding?: string; verifyBinding?: boolean }> = [];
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
	onPendingMarker = undefined;
	owner.settle = () => kept.clear();
	owner.signIn = () => JSON.parse(scope.get(LIBRARY_SESSION_BINDING_KEY) ?? '[]')[1];
	scope = new Map();
	prove();
	// The keys of a browser's storage are its own properties.
	const tab = Object.assign(new EventTarget(), { localStorage: new Proxy({
		getItem: (key: string) => (key === AUTH_GENERATION_KEY ? generation : kept.get(key) ?? null),
		setItem: (key: string, value: string) => {
			if (key === PENDING_SIGN_OUT_KEY) onPendingMarker?.('write');
			if (key === AUTH_GENERATION_KEY) generation = value;
			else kept.set(key, value);
		}, removeItem: (key: string) => {
			if (key === PENDING_SIGN_OUT_KEY) onPendingMarker?.('clear');
			kept.delete(key);
		}
	}, { ownKeys: () => [...kept.keys()], getOwnPropertyDescriptor: () => ({ enumerable: true, configurable: true }) }), sessionStorage: { getItem: (key: string) => scope.get(key) ?? null, setItem: (key: string, value: string) => void scope.set(key, value), removeItem: (key: string) => void scope.delete(key) } });
	vi.stubGlobal('window', tab);
	vi.stubGlobal('location', { pathname: '/library' });
	vi.stubGlobal('caches', { keys: async () => [] });
	swMessages = [];
	const defaultWorker = {
		scriptURL: 'https://api.example.test/sign-out-sw.js',
		state: 'activated',
		postMessage: vi.fn((data: { type: string; id?: string; lock?: string; path?: string; base?: string; fromGen?: string; nextGen?: string; binding?: string; verifyBinding?: boolean }, ports?: MessagePort[]) => {
			swMessages.push(data);
			if (data.type === 'arm') ports?.[0]?.postMessage({ armed: true, hasOther: false });
			else if (data.type === 'status' || data.type === 'cancel') ports?.[0]?.postMessage({ ok: true });
		}),
		addEventListener: vi.fn(),
		removeEventListener: vi.fn()
	};
	vi.stubGlobal('navigator', {
		locks: {
			request: async (name: string, optsOrCb: unknown, maybeCb?: unknown) => {
				const cb = (typeof optsOrCb === 'function' ? optsOrCb : maybeCb) as (lock: object) => unknown;
				return cb({ name, mode: typeof optsOrCb === 'function' ? 'exclusive' : ((optsOrCb as LockOptions | undefined)?.mode ?? 'exclusive') });
			}
		},
		serviceWorker: {
			controller: defaultWorker,
			register: vi.fn(async () => ({ active: defaultWorker, waiting: null, installing: null })),
			addEventListener: vi.fn(),
			removeEventListener: vi.fn()
		}
	});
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

/** The next read of playlist `a` finds these songs. */
const holds = (...track_mbids: string[]) => fetchMock.mockResolvedValueOnce(Response.json({ id: 'a', name: 'Mix', is_public: false, track_mbids }));

it('reads the list once and numbers a new playlist after the ones the member has', async () => {
	const store = await loaded([row('a', 'My playlist #2'), row('b', 'Road')]);
	await store.load();
	expect(calls()).toEqual(['GET /v1/me/playlists']);
	fetchMock.mockResolvedValueOnce(Response.json(row('c', 'My playlist #3'), { status: 201 }));
	expect((await store.create())?.id).toBe('c');
	expect(bodyOf(1)).toEqual({ name: 'My playlist #3', request_key: expect.any(String) });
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

/** Answers the edits in turn, then every read with `held`. */
const editing = async (held: () => object, ...edits: (() => Response | Promise<Response>)[]) => {
	const store = await loaded([row('a', 'Mix')]);
	fetchMock.mockImplementation(async (url: string, init: RequestInit) => init.method !== 'GET' ? edits.shift()!()
		: Response.json(url.endsWith('/v1/me/playlists') ? { folders: [], playlists: [held()] } : { ...held(), track_mbids: [] }));
	return store;
};
const cutOff = () => Promise.reject(new TypeError('Failed to fetch')), took = () => Response.json(row('a', 'Mix', { description: 'Newer' }));
const patches = () => calls().filter((call) => call.startsWith('PATCH')).length;

it('has what Edit details could not save as soon as that is known, also while the page still shows it as saved', async () => {
	const store = await loaded([row('a', 'Mix')]), photo = new Blob(['photo']);
	fetchMock.mockImplementation((url: string) => url.endsWith('/v1/me/playlists') ? new Promise(() => {}) : cutOff());
	store.saveDetails('a', { description: 'Hills', cover: photo });
	expect(store.unsavedDetails('a')).toEqual({});
	await vi.waitFor(() => expect(store.unsavedDetails('a')).toEqual({ description: 'Hills', cover: photo }));
	expect(store.get('a')?.description).toBe('Hills');
	expect(store.unsavedDetails('b')).toEqual({});
	// A dialog that opened before the save failed never showed any of it, so its Cancel leaves it.
	store.discardDetails('a', {});
	expect(store.unsavedDetails('a')).toEqual({ description: 'Hills', cover: photo });
	store.discardDetails('a', { description: 'Hills', cover: null });
	expect(store.unsavedDetails('a')).toEqual({ cover: photo });
	store.discardDetails('a', store.unsavedDetails('a'));
	expect(store.unsavedDetails('a')).toEqual({});
});

it('keeps only the newest text of Edit details, and nothing once that is saved', async () => {
	// The reads never have the newer text, so only the answer to its own save can end it.
	const store = await editing(() => row('a', 'Mix'), cutOff, took, cutOff);
	store.saveDetails('a', { name: 'Run', description: 'Older' });
	store.saveDetails('a', { description: 'Newer' });
	await vi.waitFor(() => expect(store.unsavedDetails('a')).toEqual({ name: 'Run' }));
	await vi.waitFor(() => expect(patches()).toBe(2));
	await turn();
	expect(store.unsavedDetails('a')).toEqual({ name: 'Run' });
	expect(await toasts()).toHaveLength(1);
	store.saveDetails('a', { name: 'Long run' });
	await vi.waitFor(() => expect(store.unsavedDetails('a')).toEqual({ name: 'Long run' }));
});

it('forgets text of Edit details that was saved although its answer was lost', async () => {
	let arrived = false;
	const store = await editing(() => row('a', 'Mix', { description: arrived ? 'Hills' : '' }), () => {
		arrived = true;
		return cutOff();
	});
	store.saveDetails('a', { name: 'Run', description: 'Hills' });
	await vi.waitFor(() => expect(store.get('a')?.name).toBe('Mix'));
	expect(patches()).toBe(1);
	expect(store.unsavedDetails('a')).toEqual({ name: 'Run' });
});

/** A server with one playlist. An older one does not say how often the photo changed (`counts`). `lose` says which requests are cut: before they arrive, or `after` the server has done them. */
const photoServer = async (held: Blob | null = null, counts = true) => {
	const at = { photo: held, version: held ? 1 : 0, sent: [] as (Blob | null)[], lose: (_method: string, _nth: number): 'before' | 'after' | undefined => undefined };
	const put = (photo: Blob | null) => { at.photo = photo; at.version++; };
	const shown = () => row('a', 'Mix', { cover_url: at.photo && `/v1/playlist-covers/a/${at.version}`, ...(counts && { cover_version: at.version }) });
	fetchMock.mockResolvedValueOnce(Response.json({ folders: [], playlists: [shown()] }));
	const { memberPlaylists: store } = await import('./member-playlists.svelte.js');
	await store.load();
	fetchMock.mockImplementation(async (url: string, init: RequestInit) => {
		const write = init.method !== 'GET';
		const lost = at.lose(init.method!, write ? at.sent.length + 1 : 0);
		if (write) at.sent.push(init.method === 'PUT' ? init.body as Blob : null);
		if (lost === 'before') throw new TypeError('Failed to fetch');
		if (write) put(at.sent.at(-1)!);
		if (lost) throw new TypeError('Failed to fetch');
		return Response.json(url.endsWith('/v1/me/playlists') ? { folders: [], playlists: [shown()] } : { ...shown(), track_mbids: [] });
	});
	const settled = async () => { for (let n = 0; n < 20; n++) await turn(); };
	return { at, put, store, settled };
};
/** Each has its own size, because that is all `toEqual` compares of a Blob. */
const photos = [new Blob(['one']), new Blob(['second'])] as const;

it('does not offer a photo again when only its answer was lost, and does not say that it was saved', async () => {
	const { at, store, settled } = await photoServer();
	at.lose = (method) => method === 'PUT' ? 'after' : undefined;
	store.saveDetails('a', { cover: photos[0] });
	await settled();
	expect(at.sent).toEqual([photos[0]]);
	expect(store.unsavedDetails('a')).toEqual({});
	expect(store.get('a')?.cover_url).toBe('/v1/playlist-covers/a/1');
	expect((await toasts()).map(({ message }) => message)).toEqual(['We couldn’t check whether the cover was saved.']);
});

const old = new Blob(['old one']);
it.each<[string, Blob | null, Blob | null, Blob | null]>([
	['the first photo', null, photos[0], null], ['another photo', old, photos[0], null], ['the removal of a photo', old, null, photos[1]]
])('never sends %s again over a later change of another device, whether it reads that before the dialog opens, while it is open or only at Save', async (_, first, mine, theirs) => {
	for (const counts of [true, false]) for (const read of ['before', 'open', 'save']) {
		newBrowser();
		const { at, put, store, settled } = await photoServer(first, counts);
		let down = false;
		at.lose = (method) => {
			if (method === 'GET') return down ? 'before' : undefined;
			down = true;
			return 'after';
		};
		store.saveDetails('a', { cover: mine });
		await settled();
		expect(store.unsavedDetails('a')).toEqual({ cover: mine });
		put(theirs);
		at.lose = () => undefined;
		if (read === 'before') await store.read('a');
		const restored = store.unsavedDetails('a');
		expect(restored).toEqual(read === 'before' ? {} : { cover: mine });
		if (read === 'open') await store.read('a');
		store.saveDetails('a', { ...restored }, restored);
		await settled();
		expect([counts, read, at.sent, at.photo]).toEqual([counts, read, [mine], theirs]);
		expect(store.unsavedDetails('a')).toEqual({});
	}
});

it('keeps a photo that never arrived, also when the one before it did without an answer or another device changed it earlier', async () => {
	for (const earlier of ['own', 'elsewhere', 'none']) {
		newBrowser();
		const { at, put, store, settled } = await photoServer();
		at.lose = (method, nth) => method !== 'PUT' ? undefined : nth === 1 && earlier === 'own' ? 'after' : 'before';
		if (earlier === 'own') store.saveDetails('a', { cover: photos[0] });
		if (earlier === 'elsewhere') put(photos[0]);
		store.saveDetails('a', { cover: photos[1] });
		await settled();
		expect([earlier, store.unsavedDetails('a')]).toEqual([earlier, { cover: photos[1] }]);
		at.lose = () => undefined;
		const restored = store.unsavedDetails('a');
		store.saveDetails('a', { ...restored }, restored);
		await settled();
		expect([earlier, at.photo]).toEqual([earlier, photos[1]]);
		expect(store.unsavedDetails('a')).toEqual({});
	}
});

it('sends no photo while it cannot read which one the server has, and keeps it', async () => {
	const { at, store, settled } = await photoServer();
	at.lose = () => 'before';
	store.saveDetails('a', { cover: photos[0] });
	await settled();
	expect(at.sent).toEqual([]);
	expect(store.unsavedDetails('a')).toEqual({ cover: photos[0] });
	expect((await toasts()).map(({ message }) => message)).toEqual(['We couldn’t save the cover.']);
});

/**
 * Every short history: whether my save arrived, its answer lost either way, then up to two changes on another device, then another field saved here. The newest change stays.
 * One limit: nothing tells that text was changed and then put back exactly as it was before mine. Then mine is still offered, and goes out with Save.
 */
const steps = (from: string, values: readonly string[], length: number): string[][] => length === 0 ? [[]]
	: [[], ...values.filter((value) => value !== from).flatMap((value) => steps(value, values, length - 1).map((rest) => [value, ...rest]))];
const histories = (['cover', 'name', 'description'] as const).flatMap((key) => [true, false].flatMap((arrived) =>
	steps(arrived ? 'mine' : 'first', ['first', 'other'], 2).map((later) => ({ key, arrived, later }))));
it.each(histories)('keeps the newest $key when mine arrived ($arrived) without an answer and another device then made it $later', async ({ key, arrived, later }) => {
	for (const read of ['before', 'open', 'save']) {
		newBrowser();
		const blobs = new Map(['other', 'mine'].map((one) => [one, new Blob([one])]));
		const server = { cover: 'first', name: 'first', description: 'first', cover_version: 0 };
		const set = (what: 'cover' | 'name' | 'description', value: string) => { server[what] = value; if (what === 'cover') server.cover_version++; };
		const shown = () => ({ ...row('a', server.name), description: server.description, cover_version: server.cover_version,
			cover_url: server.cover === 'first' ? null : `/v1/playlist-covers/a/${server.cover_version}` });
		let net: 'up' | 'losing' | 'down' = 'up';
		fetchMock.mockImplementation(async (url: string, init: RequestInit) => {
			if (init.method === 'GET') {
				if (net === 'down') throw new TypeError('Failed to fetch');
				return Response.json(url.endsWith('/v1/me/playlists') ? { folders: [], playlists: [shown()] } : { ...shown(), track_mbids: [] });
			}
			if (net === 'up' || arrived) {
				if (init.method === 'PATCH') for (const [what, value] of Object.entries(JSON.parse(init.body as string))) set(what as 'name', value as string);
				else set('cover', init.method === 'DELETE' ? 'first' : [...blobs].find(([, blob]) => blob === init.body)![0]);
			}
			if (net !== 'up') { net = 'down'; throw new TypeError('Failed to fetch'); }
			return Response.json(shown());
		});
		const { memberPlaylists: store } = await import('./member-playlists.svelte.js');
		const settled = async () => { for (let n = 0; n < 25; n++) await turn(); };
		await store.load();
		net = 'losing';
		store.saveDetails('a', { [key]: key === 'cover' ? blobs.get('mine') : 'mine' });
		await settled();
		expect(server[key]).toBe(arrived ? 'mine' : 'first');
		for (const value of later) set(key, value);
		net = 'up';
		if (read === 'before') await store.read('a');
		const restored = store.unsavedDetails('a');
		if (read === 'open') await store.read('a');
		const other = key === 'description' ? 'name' : 'description';
		store.saveDetails('a', { ...restored, [other]: 'edited' }, restored);
		await settled();
		const putBack = key !== 'cover' && later.at(-1) === 'first';
		expect([read, server[key], server[other]]).toEqual([read, putBack ? 'mine' : later.at(-1) ?? 'mine', 'edited']);
		if (!putBack) expect([store.get('a')?.[other], key === 'cover' || store.get('a')?.[key] === server[key]]).toEqual(['edited', true]);
	}
});

type Held = { name: string; description: string; photo: Blob | null };
/** A server with one playlist that two devices change. `lose` says which requests of this one are cut, by method and what was written before: before they arrive, or `after` the server has done them. */
const twoDevices = async (first: Partial<Held> = {}, counts = true) => {
	const held: Held = { name: 'Mix', description: 'First', photo: null, ...first };
	let version = held.photo ? 1 : 0;
	const at = { held, sent: [] as Partial<Held>[], lose: (_method: string, _sent: number): 'before' | 'after' | 'refused' | undefined => undefined };
	const elsewhere = (change: Partial<Held>) => { Object.assign(held, change); if ('photo' in change) version++; };
	const shown = () => row('a', held.name, { description: held.description, cover_url: held.photo && `/v1/playlist-covers/a/${version}`, ...(counts && { cover_version: version }) });
	fetchMock.mockImplementation(async (url: string, init: RequestInit) => {
		const lost = at.lose(init.method!, at.sent.length);
		if (lost === 'before') throw new TypeError('Failed to fetch');
		if (init.method !== 'GET') {
			const change = init.method === 'PATCH' ? JSON.parse(init.body as string) as Partial<Held> : { photo: init.method === 'PUT' ? init.body as Blob : null };
			at.sent.push(change);
			if (lost === 'refused') return Response.json({ code: 'validation_failed', message: 'no' }, { status: 422 });
			elsewhere(change);
		}
		if (lost) throw new TypeError('Failed to fetch');
		return Response.json(url.endsWith('/v1/me/playlists') ? { folders: [], playlists: [shown()] } : { ...shown(), track_mbids: [] });
	});
	const { memberPlaylists: store } = await import('./member-playlists.svelte.js');
	const settled = async () => { for (let n = 0; n < 30; n++) await turn(); };
	await store.load();
	/** Opens the dialog, changes only `change`, and saves, with the playlist read again at the `read` moment. */
	const reopen = async (change: PlaylistDetails, read: 'before' | 'open' | 'save' = 'save') => {
		if (read === 'before') await store.read('a');
		const restored = store.unsavedDetails('a');
		if (read === 'open') await store.read('a');
		store.saveDetails('a', { ...restored, ...change }, restored);
		await settled();
	};
	return { at, elsewhere, store, settled, reopen };
};
const offline = () => 'before' as const, online = () => undefined;

it('does not revive a superseded description when saving the name also fails', async () => {
	const { at, elsewhere, store, settled, reopen } = await twoDevices();
	at.lose = offline;
	store.saveDetails('a', { description: 'Mine' });
	await settled();
	elsewhere({ description: 'Theirs' });
	let read = false;
	at.lose = (method) => {
		if (method === 'GET' && !read) { read = true; return; }
		return 'before';
	};
	await reopen({ name: 'Run' });
	expect(store.unsavedDetails('a')).toEqual({ name: 'Run' });
	elsewhere({ description: 'First' });
	at.lose = online;
	await reopen({});
	expect(at.sent).toEqual([{ name: 'Run' }]);
});

const unsent: [string, Partial<Held>, PlaylistDetails, Partial<Held>][] = [
	['a description', {}, { description: 'Mine' }, { description: 'Theirs' }], ['a name', {}, { name: 'Mine' }, { name: 'Theirs' }],
	['the removal of a photo', { photo: old }, { cover: null }, { photo: photos[1] }], ['another photo', { photo: old }, { cover: photos[0] }, { photo: photos[1] }],
	['the first photo', {}, { cover: photos[0] }, { photo: photos[1] }], ['another photo, over a removal', { photo: old }, { cover: photos[0] }, { photo: null }]
];
/** What is saved with it later. */
const rest = (mine: PlaylistDetails) => 'name' in mine ? { description: 'Edited' } : { name: 'Edited' };
it.each(unsent)('never sends %s over a later change of another device when nothing could be read before it was to be sent', async (_, first, mine, theirs) => {
	for (const counts of [true, false]) for (const read of ['before', 'open', 'save'] as const) for (const tries of [1, 2]) {
		newBrowser();
		const { at, elsewhere, store, settled, reopen } = await twoDevices(first, counts), edited = rest(mine);
		at.lose = offline;
		store.saveDetails('a', mine);
		await settled();
		if (tries === 2) await reopen({});
		expect([at.sent, store.unsavedDetails('a')]).toEqual([[], mine]);
		elsewhere(theirs);
		at.lose = online;
		await reopen(edited, read);
		expect([counts, read, tries, at.sent, at.held]).toEqual([counts, read, tries, [edited], { name: 'Mix', description: 'First', photo: null, ...first, ...theirs, ...edited }]);
		expect(store.unsavedDetails('a')).toEqual({});
		expect(store.get('a')).toMatchObject({ name: at.held.name, description: at.held.description });
	}
});

it.each(unsent)('sends %s with the next save when no other device changed it, whether the read or the write was lost', async (_, first, mine) => {
	for (const counts of [true, false]) for (const read of ['before', 'open', 'save'] as const) for (const lost of ['GET', 'PATCH PUT DELETE']) {
		// Without a count, a first photo that was sent and is not there can also have been removed since.
		if (!counts && lost !== 'GET' && !first.photo && 'cover' in mine) continue;
		newBrowser();
		const { at, elsewhere, store, settled, reopen } = await twoDevices(first, counts), edited = rest(mine);
		at.lose = lost === 'GET' ? offline : (method) => lost.includes(method) ? 'before' : undefined;
		store.saveDetails('a', mine);
		await settled();
		expect([at.sent, store.unsavedDetails('a')]).toEqual([[], mine]);
		// Another field that changed elsewhere is no reason to drop this one.
		elsewhere('name' in mine ? { photo: photos[1] } : { name: 'Theirs' });
		at.lose = online;
		await reopen(edited, read);
		const { cover, ...texts } = mine;
		expect([counts, read, lost, at.held]).toEqual([counts, read, lost, { name: 'Mix', description: 'First', photo: 'name' in mine ? photos[1] : first.photo ?? null, ...edited, ...texts, ...(cover !== undefined && { photo: cover }) }]);
		expect(store.unsavedDetails('a')).toEqual({});
	}
});

it.each<[string, PlaylistDetails, PlaylistDetails, Partial<Held>, 'after' | undefined]>([
	['text', { description: 'Older' }, { description: 'Newer' }, { description: 'Theirs' }, undefined],
	['text whose answer was lost', { description: 'Older' }, { description: 'Newer' }, { description: 'Theirs' }, 'after'],
	['photo', { cover: photos[0] }, { cover: old }, { photo: photos[1] }, undefined],
	['photo, then removed', { cover: photos[0] }, { cover: null }, { photo: photos[1] }, undefined]
])('does not take its own earlier %s for a change of another device', async (_, older, newer, theirs, answer) => {
	for (const change of [undefined, theirs]) {
		newBrowser();
		const { at, elsewhere, store, settled, reopen } = await twoDevices();
		// The connection goes once the older one has arrived, so the newer one waits in the queue and cannot read.
		at.lose = (method, sent) => sent ? 'before' : method === 'GET' ? undefined : answer;
		store.saveDetails('a', older);
		store.saveDetails('a', newer);
		await settled();
		expect([at.sent.length, store.unsavedDetails('a')]).toEqual([1, newer]);
		if (change) elsewhere(change);
		at.lose = online;
		await reopen({ name: 'Edited' });
		const { cover, ...texts } = newer;
		expect(at.held).toEqual({ description: 'First', photo: null, ...texts, ...(cover !== undefined && { photo: cover }), ...change, name: 'Edited' });
	}
});

it('does not take what an earlier save of another field read, or a photo that was refused, for its own', async () => {
	const { at, elsewhere, store, settled, reopen } = await twoDevices({ photo: old });
	elsewhere({ description: 'Theirs' });
	at.lose = (_, sent) => sent ? 'before' : undefined;
	store.saveDetails('a', { name: 'Run' });
	store.saveDetails('a', { description: 'Mine' });
	await settled();
	expect([at.sent, store.unsavedDetails('a')]).toEqual([[{ name: 'Run' }], { description: 'Mine' }]);
	at.lose = online;
	await reopen({ name: 'Edited' });
	expect(at.held).toEqual({ name: 'Edited', description: 'Theirs', photo: old });

	const before = at.sent.length;
	at.lose = (method, sent) => sent > before ? 'before' : method === 'PUT' ? 'refused' : undefined;
	store.saveDetails('a', { cover: photos[0] });
	store.saveDetails('a', { cover: null });
	await settled();
	expect(store.unsavedDetails('a')).toEqual({ cover: null });
	elsewhere({ photo: photos[1] });
	at.lose = online;
	await reopen({ name: 'Run' });
	expect(at.held).toEqual({ name: 'Run', description: 'Theirs', photo: photos[1] });
});

it('forgets what could not be sent on Cancel and for the next account', async () => {
	for (const end of ['cancel', 'account']) {
		newBrowser();
		const { at, store, settled, reopen } = await twoDevices({ photo: old });
		at.lose = offline;
		store.saveDetails('a', { description: 'Mine', cover: null });
		await settled();
		expect(store.unsavedDetails('a')).toEqual({ description: 'Mine', cover: null });
		if (end === 'cancel') store.discardDetails('a', store.unsavedDetails('a'));
		else switchAccount();
		at.lose = online;
		await store.load();
		expect(store.unsavedDetails('a')).toEqual({});
		await reopen({ name: 'Edited' });
		expect([end, at.sent, at.held]).toEqual([end, [{ name: 'Edited' }], { name: 'Edited', description: 'First', photo: old }]);
	}
});

it.each([['failed', true], ['is still on its way', false]])('keeps no text of Edit details for the next account when the save %s', async (_, ended) => {
	let end = () => {};
	const store = await editing(() => row('a', 'Mix'), () => new Promise((_, reject) => (end = () => reject(new TypeError('Failed to fetch')))));
	store.saveDetails('a', { description: 'Mine' });
	await vi.waitFor(() => expect(patches()).toBe(1));
	if (ended) {
		end();
		await vi.waitFor(() => expect(store.unsavedDetails('a')).toEqual({ description: 'Mine' }));
	}
	switchAccount();
	end();
	await turn();
	expect(store.unsavedDetails('a')).toEqual({});
});

it('adds a song once and says when it is already there', async () => {
	const store = await loaded([row('a', 'Mix', { track_count: 1 })]);
	fetchMock.mockResolvedValueOnce(Response.json({ id: 'a', name: 'Mix', is_public: false, track_mbids: [MBID(1)] }));
	await store.read('a');
	expect(store.tracksOf('a')).toEqual([MBID(1)]);
	holds(MBID(1));
	expect(await store.add('a', [MBID(1), 'not-a-recording'])).toBe(true);
	expect((await toasts()).at(-1)?.message).toBe('Already in Mix');
	holds(MBID(1)).mockResolvedValueOnce(new Response(null, { status: 204 })).mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('a', 'Mix', { track_count: 2 })] }));
	await store.add('a', [MBID(1), MBID(2)]);
	expect(bodyOf(4)).toEqual({ track_mbids: [MBID(2)] });
	expect(store.tracksOf('a')).toEqual([MBID(1), MBID(2)]);
	expect(store.holds('a', MBID(2))).toBe(true);
});

it('adds a song again that another device has removed', async () => {
	const store = await loaded([row('a', 'Mix', { track_count: 2 })]);
	holds(MBID(1), MBID(2));
	await store.read('a');
	holds(MBID(2)).mockResolvedValueOnce(new Response(null, { status: 204 })).mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('a', 'Mix', { track_count: 2 })] }));
	expect(await store.add('a', [MBID(1)])).toBe(true);
	expect(calls().slice(2, 4)).toEqual(['GET /v1/me/playlists/a', 'POST /v1/me/playlists/a/tracks']);
	expect(bodyOf(3)).toEqual({ track_mbids: [MBID(1)] });
	expect(store.tracksOf('a')).toEqual([MBID(2), MBID(1)]);
	expect((await toasts()).map(({ message }) => message)).toEqual(['Added to Mix']);
});

it('does not say that a song is already there when the playlist cannot be read or is gone', async () => {
	const store = await loaded([row('a', 'Mix', { track_count: 1 })]);
	holds(MBID(1));
	await store.read('a');
	fetchMock.mockRejectedValueOnce(new TypeError('offline'));
	expect(await store.add('a', [MBID(1)])).toBe(false);
	fetchMock.mockImplementation(async () => new Response(null, { status: 404 }));
	expect(await store.add('a', [MBID(1)])).toBe(false);
	expect(calls().filter((call) => call.startsWith('POST'))).toEqual([]);
	expect((await toasts()).map(({ message }) => message)).toEqual(['We couldn’t add that song.', 'We couldn’t add that song.']);
});

it('adds nothing when another account signs in while the playlist is read again', async () => {
	const store = await loaded([row('a', 'Mix', { track_count: 1 })]);
	holds(MBID(1));
	await store.read('a');
	fetchMock.mockImplementation(async () => {
		switchAccount();
		return Response.json({ ...row('a', 'Mix'), track_mbids: [] });
	});
	expect(await store.add('a', [MBID(1)])).toBe(false);
	expect(calls().filter((call) => call.startsWith('POST'))).toEqual([]);
	expect(await toasts()).toEqual([]);
});

it('keeps a song removed when Remove follows an Add whose read is still under way', async () => {
	let songs = [MBID(1)], releaseGet = () => {}, delayNextGet = false;
	const store = await loaded([row('a', 'Mix', { track_count: 1 })]);
	fetchMock.mockImplementation(async (url: string, init: RequestInit) => {
		if (init.method === 'GET' && url.endsWith('/a')) {
			if (delayNextGet) {
				delayNextGet = false;
				await new Promise<void>((resolve) => (releaseGet = resolve));
			}
			return Response.json({ ...row('a', 'Mix', { track_count: songs.length }), track_mbids: [...songs] });
		}
		if (init.method === 'POST') {
			const { track_mbids } = JSON.parse(init.body as string) as { track_mbids: string[] };
			songs = [...new Set([...songs, ...track_mbids])];
			return new Response(null, { status: 204 });
		}
		if (init.method === 'DELETE') {
			const mbid = url.split('/').at(-1)!;
			songs = songs.filter((entry) => entry !== mbid);
			return new Response(null, { status: 204 });
		}
		return Response.json({ folders: [], playlists: [row('a', 'Mix', { track_count: songs.length })] });
	});
	await store.read('a');
	delayNextGet = true;
	const adding = store.add('a', [MBID(1)]);
	await vi.waitFor(() => expect(calls().slice(2)).toEqual(['GET /v1/me/playlists/a']));
	const removing = store.removeTrack('a', MBID(1));
	await turn();
	expect(calls().filter((call) => call.startsWith('DELETE'))).toEqual([]);
	releaseGet();
	expect(await Promise.all([adding, removing])).toEqual([true, true]);
	expect(songs).toEqual([]);
	expect(store.tracksOf('a')).toEqual([]);
	expect(calls().slice(2)).toEqual(['GET /v1/me/playlists/a', `DELETE /v1/me/playlists/a/tracks/${MBID(1)}`]);
	expect((await toasts()).map(({ message }) => message)).toEqual(['Already in Mix']);
});

it('orders a re-add after another device removed a song before a later Remove on this device', async () => {
	let songs = [MBID(1), MBID(2)], releaseGet = () => {}, delayNextGet = false;
	const store = await loaded([row('a', 'Mix', { track_count: 2 })]);
	fetchMock.mockImplementation(async (url: string, init: RequestInit) => {
		if (init.method === 'GET' && url.endsWith('/a')) {
			if (delayNextGet) {
				delayNextGet = false;
				await new Promise<void>((resolve) => (releaseGet = resolve));
			}
			return Response.json({ ...row('a', 'Mix', { track_count: songs.length }), track_mbids: [...songs] });
		}
		if (init.method === 'POST') {
			const { track_mbids } = JSON.parse(init.body as string) as { track_mbids: string[] };
			songs = [...new Set([...songs, ...track_mbids])];
			return new Response(null, { status: 204 });
		}
		if (init.method === 'DELETE') {
			const mbid = url.split('/').at(-1)!;
			songs = songs.filter((entry) => entry !== mbid);
			return new Response(null, { status: 204 });
		}
		return Response.json({ folders: [], playlists: [row('a', 'Mix', { track_count: songs.length })] });
	});
	await store.read('a');
	songs = [MBID(2)];
	delayNextGet = true;
	const adding = store.add('a', [MBID(1)]);
	await vi.waitFor(() => expect(calls().slice(2)).toEqual(['GET /v1/me/playlists/a']));
	const removing = store.removeTrack('a', MBID(1));
	await turn();
	expect(calls().filter((call) => call.startsWith('POST') || call.startsWith('DELETE'))).toEqual([]);
	releaseGet();
	expect(await Promise.all([adding, removing])).toEqual([true, true]);
	expect(songs).toEqual([MBID(2)]);
	expect(store.tracksOf('a')).toEqual([MBID(2)]);
	expect(calls().slice(2, 5)).toEqual(['GET /v1/me/playlists/a', 'POST /v1/me/playlists/a/tracks', `DELETE /v1/me/playlists/a/tracks/${MBID(1)}`]);
});

it('keeps a song removed while a mixed Add is still reading', async () => {
	let songs = [MBID(1), MBID(2)], releaseGet = () => {}, delayNextGet = false;
	const store = await loaded([row('a', 'Mix', { track_count: 2 })]);
	fetchMock.mockImplementation(async (url: string, init: RequestInit) => {
		if (init.method === 'GET' && url.endsWith('/a')) {
			if (delayNextGet) {
				delayNextGet = false;
				await new Promise<void>((resolve) => (releaseGet = resolve));
			}
			return Response.json({ ...row('a', 'Mix', { track_count: songs.length }), track_mbids: [...songs] });
		}
		if (init.method === 'POST') {
			const { track_mbids } = JSON.parse(init.body as string) as { track_mbids: string[] };
			songs = [...new Set([...songs, ...track_mbids])];
			return new Response(null, { status: 204 });
		}
		if (init.method === 'DELETE') {
			const mbid = url.split('/').at(-1)!;
			songs = songs.filter((entry) => entry !== mbid);
			return new Response(null, { status: 204 });
		}
		return Response.json({ folders: [], playlists: [row('a', 'Mix', { track_count: songs.length })] });
	});
	await store.read('a');
	delayNextGet = true;
	const adding = store.add('a', [MBID(1), MBID(3)]);
	await vi.waitFor(() => expect(calls().slice(2)).toEqual(['GET /v1/me/playlists/a']));
	const removing = store.removeTrack('a', MBID(2));
	await turn();
	expect(calls().filter((call) => call.startsWith('POST') || call.startsWith('DELETE'))).toEqual([]);
	releaseGet();
	expect(await Promise.all([adding, removing])).toEqual([true, true]);
	expect(songs).toEqual([MBID(1), MBID(3)]);
	expect(store.tracksOf('a')).toEqual([MBID(1), MBID(3)]);
	expect(calls().slice(2, 5)).toEqual(['GET /v1/me/playlists/a', 'POST /v1/me/playlists/a/tracks', `DELETE /v1/me/playlists/a/tracks/${MBID(2)}`]);
});

it('keeps confirmed order in sync on add re-read without letting Enhance overwrite another device’s saved order', async () => {
	const hash = (order: readonly string[]) => createHash('sha256').update(order.join()).digest('hex');
	let songs = [MBID(1), MBID(2)], releaseGet = () => {}, delayNextGet = false, releaseRadio = () => {}, radioItems: object[] = [];
	let batch: { key: string; added: string[] } | undefined;
	const store = await loaded([row('a', 'Mix', { track_count: 2 })]);
	fetchMock.mockImplementation(async (url: string, init: RequestInit) => {
		if (url.includes('/v1/radio')) {
			await new Promise<void>((resolve) => (releaseRadio = resolve));
			return Response.json({ items: radioItems });
		}
		if (init.method === 'GET' && url.endsWith('/a')) {
			if (delayNextGet) {
				delayNextGet = false;
				await new Promise<void>((resolve) => (releaseGet = resolve));
			}
			return Response.json({ ...row('a', 'Mix', { track_count: songs.length }), track_mbids: [...songs] });
		}
		if (init.method === 'POST') {
			const { track_mbids, request_key } = JSON.parse(init.body as string) as { track_mbids: string[]; request_key?: string };
			const added = track_mbids.filter((mbid) => !songs.includes(mbid));
			songs = [...songs, ...added];
			if (request_key) {
				batch = { key: request_key, added };
				return Response.json({ ...row('a', 'Mix', { track_count: songs.length }), track_mbids: [...songs], added_mbids: added });
			}
			return Response.json(row('a', 'Mix', { track_count: songs.length }));
		}
		if (init.method === 'DELETE' && url.endsWith('/tracks')) {
			expect(JSON.parse(init.body as string)).toEqual({ request_key: batch?.key });
			songs = songs.filter((mbid) => !batch?.added.includes(mbid));
			return Response.json({ ...row('a', 'Mix', { track_count: songs.length }), track_mbids: [...songs] });
		}
		if (init.method === 'PUT') {
			const from = new URL(url).searchParams.get('from');
			if (from && from !== hash(songs)) return Response.json({ code: 'conflict', message: 'the list has changed' }, { status: 409 });
			songs = (JSON.parse(init.body as string) as { track_mbids: string[] }).track_mbids;
			return new Response(null, { status: 204 });
		}
		return Response.json({ folders: [], playlists: [row('a', 'Mix', { track_count: songs.length })] });
	});

	// 1. Move immediately after re-adding a remotely removed song succeeds (no false 409).
	await store.read('a');
	songs = [MBID(2)];
	expect(await store.add('a', [MBID(1)])).toBe(true);
	expect(songs).toEqual([MBID(2), MBID(1)]);
	expect(await store.reorderTracks('a', [MBID(1), MBID(2)])).toBe(true);
	expect(songs).toEqual([MBID(1), MBID(2)]);

	// 2. Duplicate add refreshes display and confirmed; if another device restores the old order, moving row 4 conflicts instead of reversing rows 1–2.
	songs = [MBID(1), MBID(2), MBID(3), MBID(4)];
	await store.read('a');
	songs = [MBID(2), MBID(1), MBID(3), MBID(4)];
	expect(await store.add('a', [MBID(1)])).toBe(true);
	songs = [MBID(1), MBID(2), MBID(3), MBID(4)];
	expect(await store.reorderTracks('a', [MBID(2), MBID(1), MBID(4), MBID(3)])).toBe(false);
	expect(songs).toEqual([MBID(1), MBID(2), MBID(3), MBID(4)]);

	// 3. A stale reorder queued behind a delayed add re-read still sends the pre-read precondition and is refused.
	songs = [MBID(1), MBID(2)];
	await store.read('a');
	songs = [MBID(2), MBID(1)];
	delayNextGet = true;
	let before = calls().length;
	let adding = store.add('a', [MBID(1)]);
	await vi.waitFor(() => expect(calls().slice(before)).toEqual(['GET /v1/me/playlists/a']));
	let reordering = store.reorderTracks('a', [MBID(2), MBID(1)]);
	releaseGet();
	expect(await Promise.all([adding, reordering])).toEqual([true, false]);
	expect(calls().filter((call) => call.startsWith('PUT')).at(-1)).toBe(orderFrom(MBID(1), MBID(2)));
	expect(songs).toEqual([MBID(2), MBID(1)]);

	songs = [MBID(1), MBID(2), MBID(3), MBID(4)];
	await store.read('a');
	songs = [MBID(2), MBID(1), MBID(3), MBID(4)];
	delayNextGet = true;
	before = calls().length;
	adding = store.add('a', [MBID(1)]);
	await vi.waitFor(() => expect(calls().slice(before)).toEqual(['GET /v1/me/playlists/a']));
	reordering = store.reorderTracks('a', [MBID(1), MBID(2), MBID(4), MBID(3)]);
	releaseGet();
	expect(await Promise.all([adding, reordering])).toEqual([true, false]);
	expect(calls().filter((call) => call.startsWith('PUT')).at(-1)).toBe(orderFrom(MBID(1), MBID(2), MBID(3), MBID(4)));
	expect(songs).toEqual([MBID(2), MBID(1), MBID(3), MBID(4)]);

	// 4. Enhance preserves the remote reorder and Undo preserves the other device’s song.
	songs = [MBID(1), MBID(2)];
	await store.read('a');
	radioItems = [
		{ mbid: MBID(3), track_id: MBID(3), title: 'S3', artist: 'A', available: true },
		{ mbid: MBID(4), track_id: MBID(4), title: 'S4', artist: 'A', available: true }
	];
	const { enhancePlaylist } = await import('../catalogue/radio.js');
	const enhancing = enhancePlaylist((await (await import('../listener/index.svelte.js')).listener.acquire())!, 'a');
	await vi.waitFor(() => expect(calls().some((call) => call.includes('/v1/radio'))).toBe(true));
	expect(await store.add('a', [MBID(3)])).toBe(true);
	songs = [MBID(3), MBID(2), MBID(1)];
	releaseRadio();
	await enhancing;
	expect(songs).toEqual([MBID(3), MBID(2), MBID(1), MBID(4)]);
	const toast = (await toasts()).find(({ message }) => message === 'Enhanced with 1 song.');
	expect(toast?.action?.label).toBe('Undo');
	toast?.action?.run();
	await vi.waitFor(() => expect(store.tracksOf('a')).toEqual([MBID(3), MBID(2), MBID(1)]));
	expect(songs).toEqual([MBID(3), MBID(2), MBID(1)]);
});

it('clears an unanswered Enhance when the sign-in ends', async () => {
	const store = await loaded([row('a', 'Mix')]);
	fetchMock.mockRejectedValueOnce(new DOMException('timed out', 'AbortError'));
	await store.enhanceTracks('a', async () => [MBID(2)]);
	expect(scope.get('nntune.playlists.enhance.v1')).toContain(bodyOf(calls().length - 1).request_key);
	(await import('../auth-fence.js')).endSessions();
	expect(scope.has('nntune.playlists.enhance.v1')).toBe(false);
});

it.each(['reload', 'switch', 'full storage'])('scopes unanswered Enhance retries across %s', async (scenario) => {
	const lists = [row('a', 'Mix')];
	let store = await loaded(lists);
	if (scenario === 'full storage') vi.spyOn(window.sessionStorage, 'setItem').mockImplementation(() => { throw new DOMException('full', 'QuotaExceededError'); });
	fetchMock.mockRejectedValueOnce(new DOMException('timed out', 'AbortError'));
	await store.enhanceTracks('a', async () => [MBID(2)]);
	const original = bodyOf(calls().length - 1);
	if (scenario === 'switch') {
		switchAccount(false);
		prove('other', 'first+');
	}
	if (scenario !== 'full storage') {
		vi.resetModules();
		store = await loaded(lists);
	}
	const suggest = vi.fn(async () => [MBID(3)]);
	const songs = scenario === 'switch' ? [MBID(3)] : [MBID(2)];
	fetchMock.mockResolvedValueOnce(Response.json({ ...row('a', 'Mix', { track_count: 1 }), track_mbids: songs, added_mbids: songs }));
	expect((await store.enhanceTracks('a', suggest))?.added).toEqual(songs);
	const retry = bodyOf(calls().length - 1);
	if (scenario === 'switch') {
		expect(retry.request_key).not.toEqual(original.request_key);
		expect(retry.track_mbids).toEqual(songs);
	} else {
		expect(suggest).not.toHaveBeenCalled();
		expect(retry).toEqual(original);
	}
	expect(scope.has('nntune.playlists.enhance.v1')).toBe(false);
});

it('retries an unanswered Enhance with the same key and editions', async () => {
	const store = await loaded([row('a', 'Mix')]);
	const tracks = [{ track_mbid: MBID(2) }, { track_mbid: MBID(3), track_id: MBID(30), release_mbid: MBID(31) }];
	const suggest = vi.fn(async () => tracks);
	const first = calls().length;
	fetchMock.mockRejectedValueOnce(new DOMException('timed out', 'AbortError'));
	expect(await store.enhanceTracks('a', suggest)).toBeUndefined();

	const original = bodyOf(first);
	expect(original.tracks).toEqual(tracks);
	expect(original.request_key).toMatch(/^[a-f0-9-]{36}$/);
	fetchMock.mockResolvedValueOnce(Response.json({
		...row('a', 'Mix', { track_count: 3 }), track_mbids: [MBID(1), MBID(2), MBID(3)], added_mbids: [MBID(3)]
	}));
	const result = await store.enhanceTracks('a', suggest);
	expect(suggest).toHaveBeenCalledTimes(1);
	expect(bodyOf(first + 1)).toEqual(original);
	expect(result?.added).toEqual([MBID(3)]);
});

it('reuses an unanswered Enhance key after a full-playlist rejection and a track removal', async () => {
	const store = await loaded([row('a', 'Mix', { track_count: 5000 })]);
	const suggest = vi.fn(async () => [MBID(5001)]);
	const first = calls().length;
	fetchMock.mockRejectedValueOnce(new DOMException('timed out', 'AbortError'));
	expect(await store.enhanceTracks('a', suggest)).toBeUndefined();
	const original = bodyOf(first);

	fetchMock.mockResolvedValueOnce(Response.json({ code: 'validation_failed', message: 'playlist is full' }, { status: 422 }));
	expect(await store.enhanceTracks('a', suggest)).toBeUndefined();
	expect(bodyOf(first + 1)).toEqual(original);

	fetchMock.mockResolvedValueOnce(new Response(null, { status: 204 }));
	expect(await store.removeTrack('a', MBID(1))).toBe(true);
	fetchMock.mockResolvedValueOnce(Response.json({
		...row('a', 'Mix', { track_count: 5000 }),
		track_mbids: Array.from({ length: 5000 }, (_, index) => MBID(index + 2)),
		added_mbids: [MBID(5001)]
	}));
	expect((await store.enhanceTracks('a', suggest))?.added).toEqual([MBID(5001)]);
	expect(bodyOf(first + 3)).toEqual(original);
	expect(suggest).toHaveBeenCalledTimes(1);
});

it('reconciles tracks and confirmed order after a Rename joins an Add re-read', async () => {
	const hash = (order: readonly string[]) => createHash('sha256').update(order.join()).digest('hex');
	let name = 'Mix', songs = [MBID(1), MBID(2)], releaseGet = () => {}, delayNextGet = false;
	const store = await loaded([row('a', name, { track_count: 2 })]);
	fetchMock.mockImplementation(async (url: string, init: RequestInit) => {
		if (init.method === 'GET' && url.endsWith('/a')) {
			if (delayNextGet) {
				delayNextGet = false;
				await new Promise<void>((resolve) => (releaseGet = resolve));
			}
			return Response.json({ ...row('a', name, { track_count: songs.length }), track_mbids: [...songs] });
		}
		if (init.method === 'POST') {
			const { track_mbids } = JSON.parse(init.body as string) as { track_mbids: string[] };
			songs = [...new Set([...songs, ...track_mbids])];
			return new Response(null, { status: 204 });
		}
		if (init.method === 'PATCH') {
			name = (JSON.parse(init.body as string) as { name?: string }).name ?? name;
			return Response.json(row('a', name, { track_count: songs.length }));
		}
		if (init.method === 'PUT') {
			const from = new URL(url).searchParams.get('from');
			if (from && from !== hash(songs)) return Response.json({ code: 'conflict', message: 'the list has changed' }, { status: 409 });
			songs = (JSON.parse(init.body as string) as { track_mbids: string[] }).track_mbids;
			return new Response(null, { status: 204 });
		}
		return Response.json({ folders: [], playlists: [row('a', name, { track_count: songs.length })] });
	});

	// Re-add + Rename: server becomes [2, 3, 1]; tracks and confirmed order must reconcile to 3 rows, not stay at 2.
	await store.read('a');
	songs = [MBID(2), MBID(3)];
	delayNextGet = true;
	let before = calls().length;
	let adding = store.add('a', [MBID(1)]);
	await vi.waitFor(() => expect(calls().slice(before)).toEqual(['GET /v1/me/playlists/a']));
	let renaming = store.update('a', { name: 'Renamed' });
	await turn();
	expect(calls().slice(before).filter((call) => call.startsWith('PATCH'))).toEqual([]);
	releaseGet();
	expect(await Promise.all([adding, renaming])).toEqual([true, true]);
	await vi.waitFor(() => expect(store.tracksOf('a')).toEqual([MBID(2), MBID(3), MBID(1)]));
	expect(store.get('a')).toMatchObject({ name: 'Renamed', track_count: 3 });
	expect(songs).toEqual([MBID(2), MBID(3), MBID(1)]);
	expect(await store.reorderTracks('a', [MBID(3), MBID(2), MBID(1)])).toBe(true);
	expect(songs).toEqual([MBID(3), MBID(2), MBID(1)]);

	// Duplicate-only remote reorder + Rename: server stays [2, 1]; tracks and confirmed order must reconcile.
	songs = [MBID(1), MBID(2)];
	await store.read('a');
	songs = [MBID(2), MBID(1)];
	delayNextGet = true;
	before = calls().length;
	adding = store.add('a', [MBID(1)]);
	await vi.waitFor(() => expect(calls().slice(before)).toEqual(['GET /v1/me/playlists/a']));
	renaming = store.update('a', { name: 'Renamed 2' });
	await turn();
	expect(calls().slice(before).filter((call) => call.startsWith('PATCH'))).toEqual([]);
	releaseGet();
	expect(await Promise.all([adding, renaming])).toEqual([true, true]);
	await vi.waitFor(() => expect(store.tracksOf('a')).toEqual([MBID(2), MBID(1)]));
	expect(store.get('a')).toMatchObject({ name: 'Renamed 2', track_count: 2 });
	expect(await store.reorderTracks('a', [MBID(1), MBID(2)])).toBe(true);
	expect(songs).toEqual([MBID(1), MBID(2)]);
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
	expect(calls().slice(2)).toEqual([`DELETE /v1/me/playlists/a/tracks/${MBID(1)}`, orderFrom(MBID(2))]);
});

/** A new order of playlist `a`, and the order it says it changes. */
const orderFrom = (...songs: string[]) => `PUT /v1/me/playlists/a/tracks/order?from=${createHash('sha256').update(songs.join()).digest('hex')}`;

it('says which order a new one changes, so that the server can keep the order of another device', async () => {
	const store = await loaded([row('a', 'Mix')]);
	const [one, two, three, four] = [1, 2, 3, 4].map(MBID) as [string, string, string, string];
	const answers: (Response | Error)[] = [];
	fetchMock.mockImplementation(async (url: string, { method }: RequestInit) => {
		if (method === 'GET') return Response.json(url.endsWith('/a') ? { ...row('a', 'Mix'), track_mbids: [one, two, three] } : { folders: [], playlists: [row('a', 'Mix')] });
		const answer = answers.shift() ?? new Response(null, { status: 204 });
		if (answer instanceof Error) throw answer;
		return answer;
	});
	const edits = () => calls().filter((call) => !call.startsWith('GET'));
	await store.read('a');
	await Promise.all([store.add('a', [four]), store.removeTrack('a', two), store.reorderTracks('a', [four, one, three]), store.reorderTracks('a', [one, four, three])]);
	expect(edits().slice(2)).toEqual([orderFrom(one, three, four), orderFrom(four, one, three)]);

	// Refused, because another device was first. The move queued behind it was made from the same list, so it must not get through either.
	await store.read('a');
	answers.push(Response.json({ code: 'conflict', message: 'the list has changed' }, { status: 409 }));
	await Promise.all([store.reorderTracks('a', [two, one, three]), store.reorderTracks('a', [two, three, one])]);
	expect(edits().slice(4)).toEqual([orderFrom(one, two, three), orderFrom(one, two, three)]);

	// Without an answer it can have been saved or not, so the next move, which has both, names no order.
	await store.read('a');
	answers.push(new TypeError('offline'));
	await Promise.all([store.reorderTracks('a', [two, one, three]), store.reorderTracks('a', [two, three, one])]);
	expect(edits().slice(6)).toEqual([orderFrom(one, two, three), 'PUT /v1/me/playlists/a/tracks/order']);
});

/** Two songs removed one right after another, then Sign out. An edit gets its answer only from `answer`. */
const signOutAfterEdits = async () => {
	const store = await loaded([row('a', 'Mix')]), waiting: ((reply: Response) => void)[] = [], { signOut } = await import('../shell/sign-out.js');
	fetchMock.mockImplementation(async (url: string, { method }: RequestInit) => {
		if (method === 'GET') return Response.json({ folders: [], playlists: [row('a', 'Mix')] });
		return url.endsWith('/logout') ? new Response(null, { status: 204 }) : new Promise<Response>((resolve) => waiting.push(resolve));
	});
	Object.assign(window, { location: { href: '/library' } });
	void store.removeTrack('a', MBID(1));
	void store.removeTrack('a', MBID(2));
	const out = signOut(), sent = (count: number) => vi.waitFor(() => expect(waiting).toHaveLength(count));
	await sent(1);
	const answer = (at: number, reply = new Response(null, { status: 204 })) => waiting[at]!(reply);
	return { store, out, sent, answer, writes: () => calls().filter((call) => !call.startsWith('GET')) };
};
const REMOVED = [1, 2].map((n) => `DELETE /v1/me/playlists/a/tracks/${MBID(n)}`), LOGOUT = 'POST /v1/session/logout';

it('signs out only once every edit has its answer, also one made meanwhile', async () => {
	const { store, out, sent, answer, writes } = await signOutAfterEdits();
	answer(0);
	await sent(2);
	void store.create({ name: 'Late' });
	await sent(3);
	expect(writes()).toEqual([...REMOVED, 'POST /v1/me/playlists']);
	answer(1);
	await turn();
	expect(writes()).toEqual([...REMOVED, 'POST /v1/me/playlists']);
	answer(2, Response.json(row('b', 'Late'), { status: 201 }));
	await out;
	expect(writes()).toEqual([...REMOVED, 'POST /v1/me/playlists', LOGOUT]);
	expect(window.location.href).toBe('/login');
});

it('signs out after five seconds when an edit gets no answer', async () => {
	vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'], shouldAdvanceTime: true });
	try {
		const { out, writes } = await signOutAfterEdits();
		await vi.advanceTimersByTimeAsync(4500);
		expect(writes()).toEqual(REMOVED.slice(0, 1));
		await vi.advanceTimersByTimeAsync(1000);
		await out;
		expect(writes()).toEqual([REMOVED[0], LOGOUT]);
		expect(window.location.href).toBe('/login');
	} finally {
		vi.useRealTimers();
	}
});

it.each([true, false])('does not end the session of someone who signed in while it waited (heard of it: %s)', async (heard) => {
	const { out, answer, writes } = await signOutAfterEdits();
	switchAccount(heard);
	answer(0);
	await out;
	expect(writes()).not.toContain(LOGOUT);
	expect(window.location.href).toBe('/library');
});

it('signs out at once and only once when the member leaves the page during the wait', async () => {
	const { out, answer, writes } = await signOutAfterEdits();
	await turn();
	window.dispatchEvent(new Event('pagehide'));
	// Nothing runs after this event in a page that is closed, so hand off immediately via SW leave (no unlocked keepalive fetch).
	expect(swMessages.filter((msg) => msg.type === 'leave')).toHaveLength(1);
	expect(writes()).toEqual([REMOVED[0]]);
	expect(fetchMock.mock.calls.some(([, init]) => init?.keepalive === true)).toBe(false);
	// Back brings the page back as it was.
	window.dispatchEvent(new Event('pagehide'));
	window.dispatchEvent(new Event('pageshow'));
	answer(0);
	await out;
	await turn();
	expect(swMessages.filter((msg) => msg.type === 'leave')).toHaveLength(1);
	expect(writes()).not.toContain(LOGOUT);
	expect(window.location.href).toBe('/login');
});

it.each([true, false])('sends no sign-out for someone who signed in before the page was left (heard of it: %s)', async (heard) => {
	const { answer, out, writes } = await signOutAfterEdits();
	await turn();
	switchAccount(heard);
	window.dispatchEvent(new Event('pagehide'));
	answer(0);
	await out;
	expect(swMessages.filter((msg) => msg.type === 'leave')).toHaveLength(0);
	expect(writes()).not.toContain(LOGOUT);
});

it('reloads instead of redirecting to login when someone else signed in before pageshow', async () => {
	const { out, answer, writes } = await signOutAfterEdits();
	const reload = vi.fn();
	Object.assign(window.location, { reload });
	await turn();
	window.dispatchEvent(new Event('pagehide'));
	expect(swMessages.filter((msg) => msg.type === 'leave')).toHaveLength(1);
	expect(writes()).toEqual([REMOVED[0]]);
	expect(fetchMock.mock.calls.some(([, init]) => init?.keepalive === true)).toBe(false);
	switchAccount(false);
	window.dispatchEvent(new Event('pageshow'));
	await turn();
	expect(reload).toHaveBeenCalledOnce();
	expect(window.location.href).toBe('/library');
	expect(swMessages.filter((msg) => msg.type === 'leave')).toHaveLength(1);
	answer(0);
	await out;
	expect(swMessages.filter((msg) => msg.type === 'leave')).toHaveLength(1);
	expect(writes()).not.toContain(LOGOUT);
	expect(window.location.href).toBe('/library');
});

it('sends no sign-out on pagehide while an auth transition marker is pending', async () => {
	const { out, answer, writes } = await signOutAfterEdits();
	await turn();
	kept.set(`${PENDING_PREFIX}pending-1`, '');
	window.dispatchEvent(new Event('pagehide'));
	expect(swMessages.filter((msg) => msg.type === 'leave')).toHaveLength(0);
	expect(writes()).not.toContain(LOGOUT);
	kept.delete(`${PENDING_PREFIX}pending-1`);
	switchAccount(false);
	answer(0);
	await out;
	expect(swMessages.filter((msg) => msg.type === 'leave')).toHaveLength(0);
	expect(writes()).not.toContain(LOGOUT);
});

const signOutWithSw = async (statusReply = true, hasOther = false, throwOnLeave = false) => {
	const messages: Array<{ type: string; id?: string; lock?: string; path?: string; base?: string; fromGen?: string; nextGen?: string }> = [];
	const order: string[] = [];
	const swState = {
		heldWatchLock: false,
		watchLockReleased: false,
		heldLiveLock: false,
		liveLockReleased: false,
		statusReply
	};
	onPendingMarker = (op) => order.push(`marker:${op}`);
	const worker = {
		scriptURL: 'https://api.example.test/sign-out-sw.js',
		state: 'activated',
		postMessage: vi.fn((data: { type: string; id?: string; lock?: string; path?: string; base?: string; fromGen?: string; nextGen?: string; binding?: string; verifyBinding?: boolean }, ports?: MessagePort[]) => {
			if (data.type === 'leave' && throwOnLeave) throw new Error('SW unreachable');
			messages.push(data);
			if (data.type === 'arm') ports?.[0]?.postMessage({ armed: true, hasOther });
			else if (data.type === 'status') ports?.[0]?.postMessage({ ok: swState.statusReply });
			else if (data.type === 'cancel') ports?.[0]?.postMessage({ ok: true });
		}),
		addEventListener: vi.fn(),
		removeEventListener: vi.fn()
	};
	const registration = { active: worker, waiting: null, installing: null };
	vi.stubGlobal('navigator', {
		locks: {
			request: async (name: string, optsOrCb: unknown, maybeCb?: unknown) => {
				const cb = (typeof optsOrCb === 'function' ? optsOrCb : maybeCb) as (lock: object) => unknown;
				if (name.startsWith('nntune.signout.live.')) {
					swState.heldLiveLock = true;
					order.push('live:acquire');
					try {
						return await cb({ name, mode: 'exclusive' });
					} finally {
						swState.heldLiveLock = false;
						swState.liveLockReleased = true;
						order.push('live:release');
					}
				}
				if (name.startsWith('nntune.signout.watch.')) {
					swState.heldWatchLock = true;
					try {
						return await cb({ name, mode: 'exclusive' });
					} finally {
						swState.heldWatchLock = false;
						swState.watchLockReleased = true;
					}
				}
				return cb({ name, mode: 'shared' });
			}
		},
		serviceWorker: {
			controller: worker,
			register: vi.fn(async () => registration),
			addEventListener: vi.fn(),
			removeEventListener: vi.fn()
		}
	});
	const harness = await signOutAfterEdits();
	await vi.waitFor(() => expect(messages.some((msg) => msg.type === 'arm')).toBe(true));
	await turn();
	return { ...harness, messages, swState, worker, order };
};

it('arms the service worker watchdog while holding the watch lock until normal completion cancels it', async () => {
	const { out, sent, answer, writes, messages, swState } = await signOutWithSw();
	const arm = messages.find((msg) => msg.type === 'arm')!;
	expect(arm).toMatchObject({
		type: 'arm',
		base: 'https://api.example.test',
		path: '/v1/session/logout',
		fromGen: 'first',
		nextGen: expect.any(String),
		lock: expect.stringMatching(/^nntune\.signout\.watch\./)
	});
	expect(JSON.parse(kept.get(PENDING_SIGN_OUT_KEY)!)).toMatchObject({
		id: arm.id,
		path: '/v1/session/logout',
		from: 'first',
		gen: arm.nextGen
	});
	expect(JSON.parse(kept.get(PENDING_SIGN_OUT_KEY)!).leftAt).toBeUndefined();
	expect(swState.heldWatchLock).toBe(true);
	expect(writes()).toEqual([REMOVED[0]]);
	answer(0);
	await sent(2);
	answer(1);
	await out;
	expect(messages.some((msg) => msg.type === 'cancel' && msg.id === arm.id)).toBe(true);
	expect(swState.watchLockReleased).toBe(true);
	expect(kept.has(PENDING_SIGN_OUT_KEY)).toBe(false);
	expect(fetchMock.mock.calls.at(-1)![1]?.keepalive).toBeUndefined();
	expect(writes()).toEqual([...REMOVED, LOGOUT]);
	expect(window.location.href).toBe('/login');
});

it('routes armed single-tab pagehide through the service worker leave message and checks status on pageshow', async () => {
	const { out, answer, writes, messages, swState, order } = await signOutWithSw(true, false);
	const arm = messages.find((msg) => msg.type === 'arm')!;
	expect(order.indexOf('live:acquire')).toBeGreaterThanOrEqual(0);
	expect(order.indexOf('live:acquire')).toBeLessThan(order.indexOf('marker:write'));
	expect(swState.heldLiveLock).toBe(true);
	window.dispatchEvent(new Event('pagehide'));
	expect(messages).toContainEqual({
		type: 'leave',
		id: arm.id,
		base: 'https://api.example.test',
		path: '/v1/session/logout',
		fromGen: 'first',
		nextGen: arm.nextGen
	});
	expect(writes()).not.toContain(LOGOUT);
	await Promise.resolve();
	expect(swState.liveLockReleased).toBe(true);
	expect(swState.watchLockReleased).toBe(true);
	expect(window.localStorage.getItem(AUTH_GENERATION_KEY)).toBe(arm.nextGen);
	expect(JSON.parse(kept.get(PENDING_SIGN_OUT_KEY)!)).toMatchObject({
		id: arm.id,
		path: '/v1/session/logout',
		from: 'first',
		gen: arm.nextGen,
		leftAt: expect.any(Number)
	});
	window.dispatchEvent(new Event('pageshow'));
	await out;
	expect(messages.some((msg) => msg.type === 'status' && msg.id === arm.id)).toBe(true);
	expect(kept.has(PENDING_SIGN_OUT_KEY)).toBe(false);
	expect(writes()).not.toContain(LOGOUT);
	expect(window.location.href).toBe('/login');
	answer(0);
});

it('keeps PENDING_SIGN_OUT_KEY without sending an unlocked keepalive fetch when SW leave postMessage throws', async () => {
	const { out, answer, writes, messages, swState } = await signOutWithSw(true, false, true);
	const arm = messages.find((msg) => msg.type === 'arm')!;
	const reload = vi.fn();
	Object.assign(window.location, { reload });
	window.dispatchEvent(new Event('pagehide'));
	expect(writes()).toEqual([REMOVED[0]]);
	expect(writes()).not.toContain(LOGOUT);
	expect(fetchMock.mock.calls.some(([, init]) => init?.keepalive === true)).toBe(false);
	expect(messages.some((msg) => msg.type === 'cancel' && msg.id === arm.id)).toBe(true);
	await Promise.resolve();
	expect(swState.liveLockReleased).toBe(true);
	expect(swState.watchLockReleased).toBe(true);
	const savedMarker = JSON.parse(kept.get(PENDING_SIGN_OUT_KEY)!);
	expect(savedMarker).toMatchObject({
		id: arm.id,
		path: '/v1/session/logout',
		from: 'first',
		gen: arm.nextGen
	});
	expect(savedMarker.leftAt).toBeUndefined();
	window.dispatchEvent(new Event('pageshow'));
	await out;
	expect(reload).toHaveBeenCalledOnce();
	answer(0);
});

const setupSlowSw = async () => {
	const messages: Array<{ type: string; id?: string; nextGen?: string }> = [];
	const swState = { heldLiveLock: false, liveLockReleased: false, heldWatchLock: false, watchLockReleased: false };
	let resolveReg!: (reg: object) => void;
	let rejectReg!: (error: Error) => void;
	const regPromise = new Promise<object>((resolve, reject) => {
		resolveReg = resolve;
		rejectReg = reject;
	});
	const worker = {
		scriptURL: 'https://api.example.test/sign-out-sw.js',
		state: 'activated',
		postMessage: vi.fn((data: { type: string; id?: string; nextGen?: string }, ports?: MessagePort[]) => {
			messages.push(data);
			if (data.type === 'arm') ports?.[0]?.postMessage({ armed: true, hasOther: false });
			else if (data.type === 'status' || data.type === 'cancel') ports?.[0]?.postMessage({ ok: true });
		}),
		addEventListener: vi.fn(),
		removeEventListener: vi.fn()
	};
	vi.stubGlobal('navigator', {
		locks: {
			request: async (name: string, optsOrCb: unknown, maybeCb?: unknown) => {
				const cb = (typeof optsOrCb === 'function' ? optsOrCb : maybeCb) as (lock: object) => unknown;
				if (name.startsWith('nntune.signout.live.')) {
					swState.heldLiveLock = true;
					try { return await cb({ name, mode: 'exclusive' }); } finally {
						swState.heldLiveLock = false;
						swState.liveLockReleased = true;
					}
				}
				if (name.startsWith('nntune.signout.watch.')) {
					swState.heldWatchLock = true;
					try { return await cb({ name, mode: 'exclusive' }); } finally {
						swState.heldWatchLock = false;
						swState.watchLockReleased = true;
					}
				}
				return cb({ name, mode: 'shared' });
			}
		},
		serviceWorker: {
			controller: null,
			register: vi.fn(() => regPromise),
			addEventListener: vi.fn(),
			removeEventListener: vi.fn()
		}
	});
	const store = await loaded([row('a', 'Mix')]);
	const { afterEdits } = await import('./member-playlists.svelte.js');
	let resolveEdit!: (reply: Response) => void;
	fetchMock.mockImplementation((url: string, { method }: RequestInit) => {
		if (method === 'GET') return Promise.resolve(Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
		if (url.endsWith('/logout')) return Promise.resolve(new Response(null, { status: 204 }));
		return new Promise<Response>((resolve) => (resolveEdit = resolve));
	});
	void store.removeTrack('a', MBID(1));
	await vi.waitFor(() => expect(resolveEdit).toBeTypeOf('function'));
	return {
		afterEdits,
		messages,
		swState,
		worker,
		resolveReg: () => resolveReg({ active: worker, waiting: null, installing: null }),
		rejectReg: () => rejectReg(new Error('blocked')),
		resolveEdit: () => resolveEdit(new Response(null, { status: 204 }))
	};
};

it('writes PENDING_SIGN_OUT_KEY without leftAt, rotates generation, releases liveLock, and sends no keepalive fetch on pagehide while SW registration is pending', async () => {
	const { afterEdits, swState, resolveEdit } = await setupSlowSw();
	const reload = vi.fn();
	Object.assign(window, { location: { href: '/library', reload } });
	const onWait = vi.fn();
	const send = vi.fn(async () => true);
	const out = afterEdits('/v1/session/logout', send, 'first', onWait);
	expect(onWait).toHaveBeenCalledOnce();
	await turn();
	expect(swState.heldLiveLock).toBe(true);
	window.dispatchEvent(new Event('pagehide'));
	expect(send).not.toHaveBeenCalled();
	expect(fetchMock.mock.calls.some(([, init]) => init?.keepalive === true)).toBe(false);
	await Promise.resolve();
	expect(swState.liveLockReleased).toBe(true);
	const marker = JSON.parse(kept.get(PENDING_SIGN_OUT_KEY)!);
	expect(marker).toMatchObject({ path: '/v1/session/logout', from: 'first' });
	expect(marker.leftAt).toBeUndefined();
	expect(window.localStorage.getItem(AUTH_GENERATION_KEY)).toBe(marker.gen);
	expect(marker.gen).not.toBe('first');
	window.dispatchEvent(new Event('pageshow'));
	expect(await out).toBe(false);
	expect(reload).toHaveBeenCalledOnce();
	resolveEdit();
});

it('cancels pending sign-out immediately without calling signOut when another account signs in while SW registration is pending', async () => {
	prove(BINDING_A, 'first');
	const { afterEdits, swState, resolveEdit } = await setupSlowSw();
	const send = vi.fn(async () => true);
	const out = afterEdits('/v1/session/logout', send, 'first');
	await turn();
	expect(kept.has(PENDING_SIGN_OUT_KEY)).toBe(true);
	sessions = () => Response.json({ session_binding: BINDING_B, same_member: false, ended: false });
	switchAccount(true);
	expect(await out).toBe(false);
	expect(send).not.toHaveBeenCalled();
	expect(kept.has(PENDING_SIGN_OUT_KEY)).toBe(false);
	expect(swState.liveLockReleased).toBe(true);
	resolveEdit();
});

it('waits for pending edits and signs out once when staying open while SW registration is pending', async () => {
	const { afterEdits, resolveEdit } = await setupSlowSw();
	const send = vi.fn(async () => true);
	const out = afterEdits('/v1/session/logout', send, 'first');
	await turn();
	expect(send).not.toHaveBeenCalled();
	resolveEdit();
	expect(await out).toBe(true);
	expect(send).toHaveBeenCalledOnce();
	expect(kept.has(PENDING_SIGN_OUT_KEY)).toBe(false);
});

it('arms and hands off via SW leave when a slow-installing SW activates mid-wait', async () => {
	const { afterEdits, messages, resolveReg, resolveEdit } = await setupSlowSw();
	const send = vi.fn(async () => true);
	const out = afterEdits('/v1/session/logout', send, 'first');
	resolveReg();
	await vi.waitFor(() => expect(messages.some((msg) => msg.type === 'arm')).toBe(true));
	const arm = messages.find((msg) => msg.type === 'arm')!;
	window.dispatchEvent(new Event('pagehide'));
	expect(messages.some((msg) => msg.type === 'leave' && msg.id === arm.id)).toBe(true);
	expect(send).not.toHaveBeenCalled();
	expect(JSON.parse(kept.get(PENDING_SIGN_OUT_KEY)!)).toMatchObject({ id: arm.id, leftAt: expect.any(Number) });
	window.dispatchEvent(new Event('pageshow'));
	expect(await out).toBe(true);
	resolveEdit();
});

it.each([false, true])('wakes inTurn immediately when SW registration rejects mid-wait (switched=%s)', async (switched) => {
	if (switched) prove(BINDING_A, 'first');
	const { afterEdits, rejectReg, resolveEdit } = await setupSlowSw();
	const send = vi.fn(async () => true);
	const out = afterEdits('/v1/session/logout', send, 'first');
	await turn();
	if (switched) {
		sessions = () => Response.json({ session_binding: BINDING_B, same_member: false, ended: false });
		switchAccount(false);
	}
	rejectReg();
	if (switched) {
		expect(await out).toBe(false);
		expect(send).not.toHaveBeenCalled();
	} else {
		expect(await out).toBe(true);
		expect(send).toHaveBeenCalledOnce();
	}
	resolveEdit();
});

const BINDING_A = `${'A'.repeat(42)}A`;
const BINDING_B = `${'B'.repeat(42)}A`;

const setupVerifiedBindingSignOut = async () => {
	sessions = () => Response.json({ session_binding: BINDING_A, same_member: true, ended: false });
	const store = await loaded([row('a', 'Mix')]);
	await turn();
	const { afterEdits } = await import('./member-playlists.svelte.js');
	let resolveEdit!: (reply: Response) => void;
	fetchMock.mockImplementation((url: string, { method }: RequestInit) => {
		if (method === 'GET') return Promise.resolve(Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
		if (url.endsWith('/logout')) return Promise.resolve(new Response(null, { status: 204 }));
		return new Promise<Response>((resolve) => (resolveEdit = resolve));
	});
	swMessages = [];
	void store.removeTrack('a', MBID(1));
	await vi.waitFor(() => expect(resolveEdit).toBeTypeOf('function'));
	return {
		afterEdits,
		resolveEdit: () => resolveEdit(new Response(null, { status: 204 }))
	};
};

it('continues, re-arms SW with a fresh watchId, and completes sign-out when generation rotates but session_binding stays BINDING_A', async () => {
	const { afterEdits, resolveEdit } = await setupVerifiedBindingSignOut();
	let markerDuringSignOut: string | undefined;
	const send = vi.fn(async (_send: typeof fetch, isCurrent?: () => boolean) => {
		markerDuringSignOut = kept.get(PENDING_SIGN_OUT_KEY);
		expect(isCurrent?.()).toBe(true);
		return true;
	});
	const out = afterEdits('/v1/session/logout', send, 'first');
	await vi.waitFor(() => expect(swMessages.some((msg) => msg.type === 'arm')).toBe(true));
	await turn();
	const firstArm = swMessages.find((msg) => msg.type === 'arm')!;
	switchAccount(true);
	await vi.waitFor(() => expect(swMessages.filter((msg) => msg.type === 'arm').length).toBeGreaterThanOrEqual(2));
	const secondArm = swMessages.filter((msg) => msg.type === 'arm')[1]!;
	expect(secondArm.id).not.toBe(firstArm.id);
	expect(swMessages.some((msg) => msg.type === 'cancel' && msg.id === firstArm.id)).toBe(true);
	expect(send).not.toHaveBeenCalled();
	resolveEdit();
	expect(await out).toBe(true);
	expect(JSON.parse(markerDuringSignOut!)).toMatchObject({ id: secondArm.id, from: 'first+', binding: BINDING_A });
	expect(kept.has(PENDING_SIGN_OUT_KEY)).toBe(false);
	expect(send).toHaveBeenCalledOnce();
});

it('aborts without calling signOut or throwing when generation rotates and session_binding becomes BINDING_B', async () => {
	const { afterEdits, resolveEdit } = await setupVerifiedBindingSignOut();
	const send = vi.fn(async () => true);
	const out = afterEdits('/v1/session/logout', send, 'first');
	await turn();
	sessions = () => Response.json({ session_binding: BINDING_B, same_member: false, ended: false });
	switchAccount(true);
	expect(await out).toBe(false);
	expect(send).not.toHaveBeenCalled();
	expect(kept.has(PENDING_SIGN_OUT_KEY)).toBe(false);
	resolveEdit();
});

it('aborts without calling signOut or throwing when generation rotates and session probe returns 401', async () => {
	const { afterEdits, resolveEdit } = await setupVerifiedBindingSignOut();
	const send = vi.fn(async () => true);
	const out = afterEdits('/v1/session/logout', send, 'first');
	await turn();
	sessions = () => new Response(null, { status: 401 });
	switchAccount(true);
	expect(await out).toBe(false);
	expect(send).not.toHaveBeenCalled();
	expect(kept.has(PENDING_SIGN_OUT_KEY)).toBe(false);
	resolveEdit();
});

it('fails closed and rejects with Sign-out interrupted when session probe returns 500 after generation rotation', async () => {
	const { afterEdits, resolveEdit } = await setupVerifiedBindingSignOut();
	const send = vi.fn(async () => true);
	const out = afterEdits('/v1/session/logout', send, 'first');
	await turn();
	sessions = () => new Response(null, { status: 500 });
	switchAccount(true);
	await expect(out).rejects.toThrow('Sign-out interrupted');
	expect(send).not.toHaveBeenCalled();
	expect(kept.has(PENDING_SIGN_OUT_KEY)).toBe(false);
	resolveEdit();
});

it('passes a live isCurrent callback after re-verification that turns false if generation rotates again before revoke confirmation', async () => {
	const { afterEdits, resolveEdit } = await setupVerifiedBindingSignOut();
	let checkCurrent: (() => boolean) | undefined;
	const send = vi.fn(async (_send: typeof fetch, isCurrent?: () => boolean) => {
		checkCurrent = isCurrent;
		expect(isCurrent?.()).toBe(true);
		switchAccount(false);
		expect(isCurrent?.()).toBe(false);
		return false;
	});
	const out = afterEdits('/v1/session/revoke-all', send, 'first');
	await vi.waitFor(() => expect(swMessages.some((msg) => msg.type === 'arm')).toBe(true));
	await turn();
	switchAccount(true);
	await vi.waitFor(() => expect(swMessages.filter((msg) => msg.type === 'arm').length).toBeGreaterThanOrEqual(2));
	resolveEdit();
	expect(await out).toBe(false);
	expect(checkCurrent).toBeTypeOf('function');
	expect(send).toHaveBeenCalledOnce();
});

const trackAuthLock = () => {
	let activeAuthLocks = 0;
	const locks = {
		request: async (name: string, optsOrCb: unknown, maybeCb?: unknown) => {
			const opts = typeof optsOrCb === 'function' ? undefined : (optsOrCb as LockOptions | undefined);
			const cb = (typeof optsOrCb === 'function' ? optsOrCb : maybeCb) as (lock: object | null) => unknown;
			if (name !== AUTH_LOCK) return cb({ name, mode: opts?.mode ?? 'exclusive' });
			if (opts?.ifAvailable && opts.mode === 'exclusive' && activeAuthLocks > 0) return cb(null);
			activeAuthLocks++;
			try { return await cb({ name, mode: opts?.mode ?? 'shared' }); } finally { activeAuthLocks--; }
		}
	};
	vi.stubGlobal('navigator', { ...globalThis.navigator, locks });
	return { locks, isHeld: () => activeAuthLocks > 0 };
};

it('does not probe /v1/me/likes/session on load() and does not hold AUTH_LOCK across a stalled session binding probe on afterEdits() entry', async () => {
	const { locks, isHeld } = trackAuthLock();
	let sessionCalls = 0;
	let exclusiveAvailable: boolean | undefined;
	let resolveEdit: ((reply: Response) => void) | undefined;
	let resolveSession!: (response: Response) => void;
	let out: Promise<boolean> | undefined;
	const pendingSession = new Promise<Response>((resolve) => (resolveSession = resolve));
	sessions = () => {
		sessionCalls++;
		return pendingSession as unknown as Response;
	};
	try {
		const store = await loaded([row('a', 'Mix')]);
		await turn();
		expect(sessionCalls).toBe(0);
		const { afterEdits } = await import('./member-playlists.svelte.js');
		fetchMock.mockImplementation((url: string, { method }: RequestInit) => {
			if (method === 'GET') return Promise.resolve(Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
			if (url.endsWith('/logout')) return Promise.resolve(new Response(null, { status: 204 }));
			return new Promise<Response>((resolve) => (resolveEdit = resolve));
		});
		void store.removeTrack('a', MBID(1));
		await vi.waitFor(() => expect(resolveEdit).toBeTypeOf('function'));
		out = afterEdits('/v1/session/logout', async () => true, 'first');
		await vi.waitFor(() => expect(sessionCalls).toBe(1));
		await turn();
		expect(isHeld()).toBe(false);
		exclusiveAvailable = Boolean(await locks.request(AUTH_LOCK, { mode: 'exclusive', ifAvailable: true }, (lock: object | null) => Boolean(lock)));
		expect(exclusiveAvailable).toBe(true);
		resolveEdit?.(new Response(null, { status: 204 }));
		expect(await out).toBe(true);
	} finally {
		resolveEdit?.(new Response(null, { status: 204 }));
		resolveSession(Response.json({ session_binding: BINDING_A, same_member: true, ended: false }));
		await out?.catch(() => {});
	}
});

it('uses LIBRARY_OWNER_KEY synchronously on afterEdits() entry without probing /v1/me/likes/session until generation rotates', async () => {
	let sessionCalls = 0;
	sessions = () => {
		sessionCalls++;
		return Response.json({ session_binding: BINDING_A, same_member: true, ended: false });
	};
	prove(BINDING_A, 'first');
	const store = await loaded([row('a', 'Mix')]);
	await turn();
	expect(sessionCalls).toBe(0);
	const { afterEdits } = await import('./member-playlists.svelte.js');
	let resolveEdit!: (reply: Response) => void;
	fetchMock.mockImplementation((url: string, { method }: RequestInit) => {
		if (method === 'GET') return Promise.resolve(Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
		if (url.endsWith('/logout')) return Promise.resolve(new Response(null, { status: 204 }));
		return new Promise<Response>((resolve) => (resolveEdit = resolve));
	});
	swMessages = [];
	void store.removeTrack('a', MBID(1));
	await vi.waitFor(() => expect(resolveEdit).toBeTypeOf('function'));
	const send = vi.fn(async () => true);
	const out = afterEdits('/v1/session/logout', send, 'first');
	await vi.waitFor(() => expect(swMessages.some((msg) => msg.type === 'arm')).toBe(true));
	expect(sessionCalls).toBe(0);
	switchAccount(true);
	await vi.waitFor(() => expect(swMessages.filter((msg) => msg.type === 'arm').length).toBeGreaterThanOrEqual(2));
	resolveEdit(new Response(null, { status: 204 }));
	expect(await out).toBe(true);
	expect(sessionCalls).toBe(1);
	expect(send).toHaveBeenCalledOnce();
});

it.each([0, 100])('preserves both queued track removals across a generation rotation when session_binding stays BINDING_A (probe delay %d ms)', async (probeDelay) => {
	prove(BINDING_A, 'first');
	sessions = () => new Promise<Response>((resolve) => {
		setTimeout(() => resolve(Response.json({ session_binding: BINDING_A, same_member: true, ended: false })), probeDelay);
	}) as unknown as Response;
	const store = await loaded([row('a', 'Mix')]);
	await turn();
	const { afterEdits } = await import('./member-playlists.svelte.js');
	const events: string[] = [];
	const signals: AbortSignal[] = [];
	const headersSeen: Array<string | null> = [];
	const pendingEdits: Array<() => void> = [];
	fetchMock.mockImplementation((url: string, init: RequestInit) => {
		if (init.method === 'GET') return Promise.resolve(Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
		if (url.endsWith('/logout')) {
			events.push('logout');
			return Promise.resolve(new Response(null, { status: 204 }));
		}
		const n = events.filter((e) => e.startsWith('start-')).length + 1;
		events.push(`start-${n}`);
		if (init.signal) signals.push(init.signal);
		headersSeen.push(new Headers(init.headers).get('x-nntune-session-binding'));
		return new Promise<Response>((resolve) => {
			pendingEdits.push(() => {
				events.push(`done-${n}`);
				resolve(new Response(null, { status: 204 }));
			});
		});
	});
	swMessages = [];
	void store.removeTrack('a', MBID(1));
	void store.removeTrack('a', MBID(2));
	await vi.waitFor(() => expect(pendingEdits).toHaveLength(1));
	const out = afterEdits('/v1/session/logout', async (sendFn) => {
		await sendFn('https://api.example.test/v1/session/logout', { method: 'POST' });
		return true;
	}, 'first');
	await vi.waitFor(() => expect(swMessages.some((msg) => msg.type === 'arm')).toBe(true));
	switchAccount(true);
	await turn();
	expect(signals[0]?.aborted).toBe(false);
	pendingEdits[0]!();
	await vi.waitFor(() => expect(pendingEdits).toHaveLength(2));
	expect(headersSeen[1]).toBe(BINDING_A);
	expect(events).not.toContain('logout');
	pendingEdits[1]!();
	expect(await out).toBe(true);
	expect(events).toEqual(['start-1', 'done-1', 'start-2', 'done-2', 'logout']);
});

it('aborts the held track removal wire and never sends the second removal or logout when session_binding switches to BINDING_B', async () => {
	prove(BINDING_A, 'first');
	sessions = () => Response.json({ session_binding: BINDING_B, same_member: false, ended: false });
	const store = await loaded([row('a', 'Mix')]);
	await turn();
	const { afterEdits } = await import('./member-playlists.svelte.js');
	const signals: AbortSignal[] = [];
	let sends = 0;
	fetchMock.mockImplementation((url: string, init: RequestInit) => {
		if (init.method === 'GET') return Promise.resolve(Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
		sends++;
		if (init.signal) signals.push(init.signal);
		return new Promise<Response>(() => {});
	});
	swMessages = [];
	void store.removeTrack('a', MBID(1));
	void store.removeTrack('a', MBID(2));
	await vi.waitFor(() => expect(sends).toBe(1));
	const logoutSpy = vi.fn(async () => true);
	const out = afterEdits('/v1/session/logout', logoutSpy, 'first');
	await vi.waitFor(() => expect(swMessages.some((msg) => msg.type === 'arm')).toBe(true));
	switchAccount(true);
	expect(await out).toBe(false);
	expect(signals[0]?.aborted).toBe(true);
	expect(sends).toBe(1);
	expect(logoutSpy).not.toHaveBeenCalled();
	expect(kept.has(PENDING_SIGN_OUT_KEY)).toBe(false);
});

it('hands off via SW leave with verifyBinding and binding without overwriting AUTH_GENERATION_KEY when pagehide fires during likes/session verification', async () => {
	prove(BINDING_A, 'first');
	let resolveProbe!: (res: Response) => void;
	sessions = () => new Promise<Response>((resolve) => (resolveProbe = resolve)) as unknown as Response;
	const store = await loaded([row('a', 'Mix')]);
	await turn();
	const { afterEdits } = await import('./member-playlists.svelte.js');
	let resolveEdit!: () => void;
	fetchMock.mockImplementation((url: string, init: RequestInit) => {
		if (init.method === 'GET') return Promise.resolve(Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
		return new Promise<Response>((resolve) => (resolveEdit = () => resolve(new Response(null, { status: 204 }))));
	});
	swMessages = [];
	void store.removeTrack('a', MBID(1));
	await vi.waitFor(() => expect(resolveEdit).toBeTypeOf('function'));
	const out = afterEdits('/v1/session/logout', async () => true, 'first');
	await vi.waitFor(() => expect(swMessages.some((msg) => msg.type === 'arm')).toBe(true));
	const arm = swMessages.find((msg) => msg.type === 'arm')!;
	switchAccount(true);
	const rotatedGen = window.localStorage.getItem(AUTH_GENERATION_KEY);
	await vi.waitFor(() => expect(resolveProbe).toBeTypeOf('function'));
	window.dispatchEvent(new Event('pagehide'));
	expect(swMessages).toContainEqual({
		type: 'leave',
		id: arm.id,
		base: 'https://api.example.test',
		path: '/v1/session/logout',
		fromGen: 'first',
		nextGen: rotatedGen,
		binding: BINDING_A,
		verifyBinding: true
	});
	expect(window.localStorage.getItem(AUTH_GENERATION_KEY)).toBe(rotatedGen);
	expect(JSON.parse(kept.get(PENDING_SIGN_OUT_KEY)!)).toMatchObject({
		id: arm.id,
		from: 'first',
		gen: rotatedGen,
		binding: BINDING_A,
		leftAt: expect.any(Number)
	});
	window.dispatchEvent(new Event('pageshow'));
	expect(await out).toBe(true);
	resolveProbe(Response.json({ session_binding: BINDING_A, same_member: true, ended: false }));
	resolveEdit();
});

it('cancels the SW watch and sends no leave on pagehide during generation rotation when no session_binding is known', async () => {
	kept.delete(LIBRARY_OWNER_KEY);
	sessions = () => new Promise<Response>(() => {}) as unknown as Response;
	const store = await loaded([row('a', 'Mix')]);
	const { afterEdits } = await import('./member-playlists.svelte.js');
	let resolveEdit!: () => void;
	fetchMock.mockImplementation((url: string, init: RequestInit) => {
		if (init.method === 'GET') return Promise.resolve(Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
		return new Promise<Response>((resolve) => (resolveEdit = () => resolve(new Response(null, { status: 204 }))));
	});
	swMessages = [];
	void store.removeTrack('a', MBID(1));
	await vi.waitFor(() => expect(resolveEdit).toBeTypeOf('function'));
	const out = afterEdits('/v1/session/logout', async () => true, 'first');
	await vi.waitFor(() => expect(swMessages.some((msg) => msg.type === 'arm')).toBe(true));
	const arm = swMessages.find((msg) => msg.type === 'arm')!;
	switchAccount(false);
	window.dispatchEvent(new Event('pagehide'));
	expect(swMessages.some((msg) => msg.type === 'leave')).toBe(false);
	expect(swMessages.some((msg) => msg.type === 'cancel' && msg.id === arm.id)).toBe(true);
	const saved = JSON.parse(kept.get(PENDING_SIGN_OUT_KEY) ?? 'null') as { id: string; from: string; gen: string } | null;
	expect(saved).toMatchObject({ id: arm.id, from: 'first' });
	expect(saved!.from).not.toBe(window.localStorage.getItem(AUTH_GENERATION_KEY));
	expect(saved!.gen).not.toBe(window.localStorage.getItem(AUTH_GENERATION_KEY));
	expect(await out).toBe(false);
	resolveEdit();
});

it('times out a stalled session re-verification probe without holding AUTH_LOCK and rejects with Sign-out interrupted', async () => {
	const { locks, isHeld } = trackAuthLock();
	let stallSession = false;
	let initialCalls = 0;
	let stalledCalls = 0;
	let authLockHeldDuringFetch: boolean | undefined;
	let exclusiveAvailable: boolean | undefined;
	let resolveSession!: (response: Response) => void;
	const pendingSession = new Promise<Response>((resolve) => (resolveSession = resolve));
	sessions = () => {
		if (!stallSession) {
			initialCalls++;
			return Response.json({ session_binding: BINDING_A, same_member: true, ended: false });
		}
		stalledCalls++;
		authLockHeldDuringFetch = isHeld();
		return pendingSession as unknown as Response;
	};
	vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'], shouldAdvanceTime: true });
	try {
		const store = await loaded([row('a', 'Mix')]);
		await turn();
		const { afterEdits } = await import('./member-playlists.svelte.js');
		let resolveEdit!: (reply: Response) => void;
		fetchMock.mockImplementation((url: string, { method }: RequestInit) => {
			if (method === 'GET') return Promise.resolve(Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
			if (url.endsWith('/logout')) return Promise.resolve(new Response(null, { status: 204 }));
			return new Promise<Response>((resolve) => (resolveEdit = resolve));
		});
		void store.removeTrack('a', MBID(1));
		await vi.waitFor(() => expect(resolveEdit).toBeTypeOf('function'));
		const send = vi.fn(async () => true);
		const out = afterEdits('/v1/session/logout', send, 'first');
		const rejection = out.then(() => null, (cause: unknown) => cause);
		await vi.waitFor(() => expect(initialCalls).toBe(1));
		await turn();
		stallSession = true;
		switchAccount(true);
		await vi.waitFor(() => expect(stalledCalls).toBe(1));
		exclusiveAvailable = Boolean(await locks.request(AUTH_LOCK, { mode: 'exclusive', ifAvailable: true }, (lock: object | null) => Boolean(lock)));
		expect(authLockHeldDuringFetch).toBe(false);
		expect(exclusiveAvailable).toBe(true);
		await vi.advanceTimersByTimeAsync(10_500);
		expect(await rejection).toBeInstanceOf(Error);
		expect((await rejection as Error).message).toBe('Sign-out interrupted');
		expect(send).not.toHaveBeenCalled();
		expect(kept.has(PENDING_SIGN_OUT_KEY)).toBe(false);
		resolveEdit(new Response(null, { status: 204 }));
	} finally {
		resolveSession(Response.json({ session_binding: BINDING_A, same_member: true, ended: false }));
		vi.useRealTimers();
	}
});

it('starts /v1/me/likes/session in parallel with read() and captures session_binding when likes/session takes 2500 ms', async () => {
	kept.delete(LIBRARY_OWNER_KEY);
	let sessionCalls = 0;
	let resolvePlaylist!: (reply: Response) => void;
	sessions = () => {
		sessionCalls++;
		return new Promise<Response>((resolve) => {
			setTimeout(() => resolve(Response.json({ session_binding: BINDING_A, same_member: true, ended: false })), 2500);
		}) as unknown as Response;
	};
	vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'], shouldAdvanceTime: true });
	try {
		const store = await loaded([row('a', 'Mix')]);
		const { afterEdits } = await import('./member-playlists.svelte.js');
		fetchMock.mockImplementationOnce(() => new Promise<Response>((resolve) => (resolvePlaylist = resolve)));
		const reading = store.read('a');
		await vi.waitFor(() => expect(resolvePlaylist).toBeTypeOf('function'));
		expect(sessionCalls).toBe(1);
		await vi.advanceTimersByTimeAsync(2600);
		resolvePlaylist(Response.json({ ...row('a', 'Mix'), track_mbids: [MBID(1)] }));
		await reading;
		let resolveEdit!: () => void;
		fetchMock.mockImplementation((url: string, { method }: RequestInit) => {
			if (method === 'GET') return Promise.resolve(Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
			return new Promise<Response>((resolve) => (resolveEdit = () => resolve(new Response(null, { status: 204 }))));
		});
		swMessages = [];
		void store.removeTrack('a', MBID(1));
		await vi.waitFor(() => expect(resolveEdit).toBeTypeOf('function'));
		const out = afterEdits('/v1/session/logout', async () => true, 'first');
		await vi.waitFor(() => expect(swMessages.some((msg) => msg.type === 'arm')).toBe(true));
		expect(swMessages.find((msg) => msg.type === 'arm')).toMatchObject({ binding: BINDING_A });
		expect(sessionCalls).toBe(1);
		resolveEdit();
		expect(await out).toBe(true);
	} finally {
		vi.useRealTimers();
	}
});

it('succeeds re-verification when AUTH_LOCK is held for 2500 ms and likes/session takes 2500 ms', async () => {
	prove(BINDING_A, 'first');
	let holdLock = false;
	let releaseLock: (() => void) | undefined;
	let probeCalls = 0;
	const locks = {
		request: async (name: string, optsOrCb: unknown, maybeCb?: unknown) => {
			const opts = typeof optsOrCb === 'function' ? undefined : (optsOrCb as LockOptions | undefined);
			const cb = (typeof optsOrCb === 'function' ? optsOrCb : maybeCb) as (lock: object | null) => unknown;
			if (name === AUTH_LOCK && holdLock) {
				if (opts?.ifAvailable) return cb(null);
				await new Promise<void>((resolve) => {
					releaseLock = resolve;
					setTimeout(() => {
						holdLock = false;
						resolve();
					}, 2500);
				});
			}
			return cb({ name, mode: opts?.mode ?? 'shared' });
		}
	};
	vi.stubGlobal('navigator', { ...globalThis.navigator, locks });
	sessions = () => {
		probeCalls++;
		return new Promise<Response>((resolve) => {
			setTimeout(() => resolve(Response.json({ session_binding: BINDING_A, same_member: true, ended: false })), 2500);
		}) as unknown as Response;
	};
	vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'], shouldAdvanceTime: true });
	try {
		const store = await loaded([row('a', 'Mix')]);
		const { afterEdits } = await import('./member-playlists.svelte.js');
		let resolveEdit!: () => void;
		fetchMock.mockImplementation((url: string, { method }: RequestInit) => {
			if (method === 'GET') return Promise.resolve(Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
			return new Promise<Response>((resolve) => (resolveEdit = () => resolve(new Response(null, { status: 204 }))));
		});
		swMessages = [];
		void store.removeTrack('a', MBID(1));
		await vi.waitFor(() => expect(resolveEdit).toBeTypeOf('function'));
		const send = vi.fn(async () => true);
		const out = afterEdits('/v1/session/logout', send, 'first');
		await vi.waitFor(() => expect(swMessages.some((msg) => msg.type === 'arm')).toBe(true));
		holdLock = true;
		switchAccount(true);
		await vi.advanceTimersByTimeAsync(2600);
		await vi.waitFor(() => expect(probeCalls).toBe(1));
		await vi.advanceTimersByTimeAsync(2600);
		await vi.waitFor(() => expect(swMessages.filter((msg) => msg.type === 'arm').length).toBeGreaterThanOrEqual(2));
		resolveEdit();
		expect(await out).toBe(true);
		expect(send).toHaveBeenCalledOnce();
	} finally {
		releaseLock?.();
		vi.useRealTimers();
	}
});

it('rejects with Sign-out interrupted and displays Could not sign out toast when originalBinding is missing at rotation', async () => {
	kept.delete(LIBRARY_OWNER_KEY);
	sessions = () => new Response(null, { status: 500 });
	const { out, writes, answer } = await signOutAfterEdits();
	await turn();
	switchAccount(true);
	await out;
	expect(writes()).not.toContain(LOGOUT);
	expect(window.location.href).toBe('/library');
	expect((await toasts()).map(({ message }) => message)).toContain('Could not sign out. Please try again.');
	answer(0);
});

it.each([
	{ status: 401, expectLogout: true, expectToast: false },
	{ status: 200, expectLogout: false, expectToast: false },
	{ status: 500, expectLogout: false, expectToast: true }
] as const)('open tab without originalBinding handles runAuthMutation HTTP $status accurately', async ({ status, expectLogout, expectToast }) => {
	let exclusiveHeld = false;
	const waiters: Array<() => void> = [];
	const releaseExclusive = () => {
		exclusiveHeld = false;
		const ready = waiters.splice(0);
		for (const wake of ready) wake();
	};
	vi.stubGlobal('navigator', {
		...globalThis.navigator,
		locks: {
			request: async (name: string, optsOrCb: unknown, maybeCb?: unknown) => {
				const opts = typeof optsOrCb === 'function' ? undefined : (optsOrCb as LockOptions | undefined);
				const cb = (typeof optsOrCb === 'function' ? optsOrCb : maybeCb) as (lock: object | null) => unknown;
				if (name !== AUTH_LOCK) return cb({ name, mode: opts?.mode ?? 'exclusive' });
				const mode = opts?.mode ?? 'exclusive';
				if (opts?.ifAvailable) return cb(exclusiveHeld ? null : { name, mode });
				while (exclusiveHeld) await new Promise<void>((resolve) => waiters.push(resolve));
				if (mode === 'exclusive') exclusiveHeld = true;
				try {
					return await cb({ name, mode });
				} finally {
					if (mode === 'exclusive') releaseExclusive();
				}
			}
		}
	});
	kept.delete(LIBRARY_OWNER_KEY);
	sessions = () => new Promise<Response>(() => {}) as unknown as Response;
	const { out, writes, answer } = await signOutAfterEdits();
	await turn();
	await vi.waitFor(() => expect(kept.has(PENDING_SIGN_OUT_KEY)).toBe(true));
	const { runAuthMutation } = await import('../auth-fence.js');
	await runAuthMutation(new AbortController().signal, async () => new Response(null, { status }));
	if (expectLogout) {
		await vi.waitFor(() => expect(writes()).toContain(REMOVED[0]));
		answer(0);
		await vi.waitFor(() => expect(writes()).toContain(REMOVED[1]));
		answer(1);
		await out;
		expect(writes()).toEqual([...REMOVED, LOGOUT]);
		expect(window.location.href).toBe('/login');
	} else {
		await out;
		expect(writes()).not.toContain(LOGOUT);
		expect(window.location.href).toBe('/library');
		answer(0);
	}
	const messages = (await toasts()).map(({ message }) => message);
	if (expectToast) expect(messages).toContain('Could not sign out. Please try again.');
	else expect(messages).not.toContain('Could not sign out. Please try again.');
});

it('hands off via SW leave when session re-verification rejects right before pagehide', async () => {
	prove(BINDING_A, 'first');
	let rejectProbe!: (error: Error) => void;
	sessions = () => new Promise<Response>((_, reject) => (rejectProbe = reject)) as unknown as Response;
	const store = await loaded([row('a', 'Mix')]);
	const { afterEdits } = await import('./member-playlists.svelte.js');
	let resolveEdit!: () => void;
	fetchMock.mockImplementation((url: string, init: RequestInit) => {
		if (init.method === 'GET') return Promise.resolve(Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
		return new Promise<Response>((resolve) => (resolveEdit = () => resolve(new Response(null, { status: 204 }))));
	});
	swMessages = [];
	void store.removeTrack('a', MBID(1));
	await vi.waitFor(() => expect(resolveEdit).toBeTypeOf('function'));
	const out = afterEdits('/v1/session/logout', async () => true, 'first');
	await vi.waitFor(() => expect(swMessages.some((msg) => msg.type === 'arm')).toBe(true));
	switchAccount(true);
	await vi.waitFor(() => expect(rejectProbe).toBeTypeOf('function'));
	rejectProbe(new TypeError('Load failed'));
	await new Promise((resolve) => setTimeout(resolve, 20));
	window.dispatchEvent(new Event('pagehide'));
	expect(swMessages.some((msg) => msg.type === 'leave' && msg.verifyBinding === true && msg.binding === BINDING_A)).toBe(true);
	expect(JSON.parse(kept.get(PENDING_SIGN_OUT_KEY)!)).toMatchObject({ binding: BINDING_A, leftAt: expect.any(Number) });
	window.dispatchEvent(new Event('pageshow'));
	expect(await out).toBe(true);
	resolveEdit();
});

it('fails closed with Sign-out interrupted after the grace period when session re-verification rejects without pagehide', async () => {
	vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'], shouldAdvanceTime: true });
	try {
		prove(BINDING_A, 'first');
		sessions = () => Promise.reject(new TypeError('Load failed')) as unknown as Response;
		const { out, writes, answer } = await signOutAfterEdits();
		await turn();
		switchAccount(true);
		await vi.advanceTimersByTimeAsync(2_100);
		await out;
		expect(writes()).not.toContain(LOGOUT);
		expect(kept.has(PENDING_SIGN_OUT_KEY)).toBe(false);
		expect((await toasts()).map(({ message }) => message)).toContain('Could not sign out. Please try again.');
		answer(0);
	} finally {
		vi.useRealTimers();
	}
});

const threeRemovals = async () => {
	const store = await loaded([row('a', 'Mix')]), waiting: ((reply: Response) => void)[] = [], { signOut } = await import('../shell/sign-out.js');
	fetchMock.mockImplementation(async (url: string, { method }: RequestInit) => {
		if (method === 'GET') return Response.json({ folders: [], playlists: [row('a', 'Mix')] });
		return url.endsWith('/logout') ? new Response(null, { status: 204 }) : new Promise<Response>((resolve) => waiting.push(resolve));
	});
	Object.assign(window, { location: { href: '/library' } });
	void store.removeTrack('a', MBID(1));
	void store.removeTrack('a', MBID(2));
	void store.removeTrack('a', MBID(3));
	const out = signOut(), sent = (count: number) => vi.waitFor(() => expect(waiting).toHaveLength(count));
	await sent(1);
	const answer = (at: number, reply = new Response(null, { status: 204 })) => waiting[at]!(reply);
	return { out, sent, answer, writes: () => calls().filter((call) => !call.startsWith('GET')) };
};
const THREE_REMOVED = [1, 2, 3].map((n) => `DELETE /v1/me/playlists/a/tracks/${MBID(n)}`);

it('preserves queued edits in order across two same-session rotations while the first DELETE is held', async () => {
	prove(BINDING_A, 'first');
	let probeCount = 0;
	sessions = () => {
		probeCount++;
		return Response.json({ session_binding: BINDING_A, same_member: true, ended: false });
	};
	const { out, sent, answer, writes } = await threeRemovals();
	await vi.waitFor(() => expect(swMessages.some((msg) => msg.type === 'arm')).toBe(true));
	switchAccount(true);
	await vi.waitFor(() => expect(probeCount).toBe(1));
	await turn();
	switchAccount(true);
	await vi.waitFor(() => expect(probeCount).toBe(2));
	await turn();
	answer(0);
	await sent(2);
	answer(1);
	await sent(3);
	answer(2);
	await out;
	expect(writes()).toEqual([...THREE_REMOVED, LOGOUT]);
	expect(window.location.href).toBe('/login');
});

it('preserves remaining queued edits without duplicating an in-flight resumed DELETE on a second rotation', async () => {
	prove(BINDING_A, 'first');
	let probeCount = 0;
	sessions = () => {
		probeCount++;
		return Response.json({ session_binding: BINDING_A, same_member: true, ended: false });
	};
	const { out, sent, answer, writes } = await threeRemovals();
	await vi.waitFor(() => expect(swMessages.some((msg) => msg.type === 'arm')).toBe(true));
	switchAccount(true);
	await vi.waitFor(() => expect(probeCount).toBe(1));
	await turn();
	answer(0);
	await sent(2);
	switchAccount(true);
	await vi.waitFor(() => expect(probeCount).toBe(2));
	await turn();
	answer(1);
	await sent(3);
	answer(2);
	await out;
	expect(writes()).toEqual([...THREE_REMOVED, LOGOUT]);
	expect(window.location.href).toBe('/login');
});

it('aborts queued edits and skips logout when a second rotation reveals a real account switch', async () => {
	prove(BINDING_A, 'first');
	let probeCount = 0;
	let currentBinding = BINDING_A;
	sessions = () => {
		probeCount++;
		return Response.json({ session_binding: currentBinding, same_member: currentBinding === BINDING_A, ended: false });
	};
	const { out, answer, writes } = await threeRemovals();
	await vi.waitFor(() => expect(swMessages.some((msg) => msg.type === 'arm')).toBe(true));
	switchAccount(true);
	await vi.waitFor(() => expect(probeCount).toBe(1));
	await turn();
	currentBinding = BINDING_B;
	switchAccount(true);
	await vi.waitFor(() => expect(probeCount).toBe(2));
	await turn();
	answer(0);
	await out;
	expect(writes()).toEqual([THREE_REMOVED[0]]);
	expect(window.location.href).toBe('/library');
});

it('preserves queued edits in order across two locked 401 rotations without originalBinding', async () => {
	let exclusiveHeld = false;
	const waiters: Array<() => void> = [];
	const releaseExclusive = () => {
		exclusiveHeld = false;
		const ready = waiters.splice(0);
		for (const wake of ready) wake();
	};
	vi.stubGlobal('navigator', {
		...globalThis.navigator,
		locks: {
			request: async (name: string, optsOrCb: unknown, maybeCb?: unknown) => {
				const opts = typeof optsOrCb === 'function' ? undefined : (optsOrCb as LockOptions | undefined);
				const cb = (typeof optsOrCb === 'function' ? optsOrCb : maybeCb) as (lock: object | null) => unknown;
				if (name !== AUTH_LOCK) return cb({ name, mode: opts?.mode ?? 'exclusive' });
				const mode = opts?.mode ?? 'exclusive';
				if (opts?.ifAvailable) return cb(exclusiveHeld ? null : { name, mode });
				while (exclusiveHeld) await new Promise<void>((resolve) => waiters.push(resolve));
				if (mode === 'exclusive') exclusiveHeld = true;
				try {
					return await cb({ name, mode });
				} finally {
					if (mode === 'exclusive') releaseExclusive();
				}
			}
		}
	});
	kept.delete(LIBRARY_OWNER_KEY);
	sessions = () => new Promise<Response>(() => {}) as unknown as Response;
	const { out, sent, answer, writes } = await threeRemovals();
	const markerId = () => (JSON.parse(kept.get(PENDING_SIGN_OUT_KEY) ?? 'null') as { id?: string } | null)?.id;
	await vi.waitFor(() => expect(markerId()).toBeTruthy());
	const id0 = markerId();
	const { runAuthMutation } = await import('../auth-fence.js');
	await runAuthMutation(new AbortController().signal, async () => new Response(null, { status: 401 }));
	await vi.waitFor(() => expect(markerId() && markerId() !== id0).toBe(true));
	const id1 = markerId();
	await runAuthMutation(new AbortController().signal, async () => new Response(null, { status: 401 }));
	await vi.waitFor(() => expect(markerId() && markerId() !== id1).toBe(true));
	answer(0);
	await sent(2);
	answer(1);
	await sent(3);
	answer(2);
	await out;
	expect(writes()).toEqual([...THREE_REMOVED, LOGOUT]);
	expect(window.location.href).toBe('/login');
});

it('preserves concurrent mixed add() edits to two playlists across a rejected 401 rotation when one finishes earlier', async () => {
	prove(BINDING_A, 'first');
	sessions = () => Response.json({ session_binding: BINDING_A, same_member: true, ended: false });
	const store = await loaded([row('a', 'Mix A'), row('b', 'Mix B')]);
	fetchMock
		.mockResolvedValueOnce(Response.json({ ...row('a', 'Mix A'), track_mbids: [MBID(1)] }))
		.mockResolvedValueOnce(Response.json({ ...row('b', 'Mix B'), track_mbids: [MBID(1)] }));
	await store.read('a');
	await store.read('b');
	const { afterEdits } = await import('./member-playlists.svelte.js');
	const heldRemovals: Array<() => void> = [];
	let releaseReadB!: () => void;
	const added: string[] = [];
	let finishedAddA = false;
	fetchMock.mockImplementation((url: string, init: RequestInit) => {
		const path = url.replace('https://api.example.test', '');
		if (init.method === 'DELETE') {
			return new Promise<Response>((resolve) => heldRemovals.push(() => resolve(new Response(null, { status: 204 }))));
		}
		if (init.method === 'GET' && path === '/v1/me/playlists/a') {
			return Promise.resolve(Response.json({ ...row('a', 'Mix A'), track_mbids: [MBID(1)] }));
		}
		if (init.method === 'GET' && path === '/v1/me/playlists/b') {
			return new Promise<Response>((resolve) => {
				releaseReadB = () => resolve(Response.json({ ...row('b', 'Mix B'), track_mbids: [MBID(1)] }));
			});
		}
		if (init.method === 'POST' && path.endsWith('/tracks')) {
			added.push(path);
			if (path === '/v1/me/playlists/a/tracks') finishedAddA = true;
			return Promise.resolve(new Response(null, { status: 204 }));
		}
		return Promise.resolve(Response.json({ folders: [], playlists: [row('a', 'Mix A'), row('b', 'Mix B')] }));
	});
	swMessages = [];
	void store.removeTrack('a', MBID(9));
	void store.removeTrack('b', MBID(9));
	await vi.waitFor(() => expect(heldRemovals).toHaveLength(2));
	void store.add('a', [MBID(1), MBID(2)]);
	void store.add('b', [MBID(1), MBID(3)]);
	const send = vi.fn(async () => true);
	const out = afterEdits('/v1/session/logout', send, 'first');
	await vi.waitFor(() => expect(swMessages.some((msg) => msg.type === 'arm')).toBe(true));
	switchAccount(true);
	await vi.waitFor(() => expect(swMessages.filter((msg) => msg.type === 'arm').length).toBeGreaterThanOrEqual(2));
	for (const release of heldRemovals) release();
	await vi.waitFor(() => expect(finishedAddA).toBe(true));
	await vi.waitFor(() => expect(releaseReadB).toBeTypeOf('function'));
	await turn();
	releaseReadB();
	expect(await out).toBe(true);
	expect(added).toEqual(['/v1/me/playlists/a/tracks', '/v1/me/playlists/b/tracks']);
	expect(send).toHaveBeenCalledOnce();
});

it('warms captureSessionBinding() from write() when LIBRARY_OWNER_KEY does not match the current generation', async () => {
	kept.delete(LIBRARY_OWNER_KEY);
	let sessionCalls = 0;
	sessions = () => {
		sessionCalls++;
		return Response.json({ session_binding: BINDING_A, same_member: true, ended: false });
	};
	const store = await loaded([row('a', 'Mix')]);
	const { afterEdits } = await import('./member-playlists.svelte.js');
	let resolveEdit!: () => void;
	fetchMock.mockImplementation((url: string, { method }: RequestInit) => {
		if (method === 'GET') return Promise.resolve(Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
		return new Promise<Response>((resolve) => (resolveEdit = () => resolve(new Response(null, { status: 204 }))));
	});
	swMessages = [];
	void store.removeTrack('a', MBID(1));
	await vi.waitFor(() => expect(resolveEdit).toBeTypeOf('function'));
	await vi.waitFor(() => expect(sessionCalls).toBe(1));
	const out = afterEdits('/v1/session/logout', async () => true, 'first');
	await vi.waitFor(() => expect(swMessages.some((msg) => msg.type === 'arm')).toBe(true));
	expect(swMessages.find((msg) => msg.type === 'arm')).toMatchObject({ binding: BINDING_A });
	resolveEdit();
	expect(await out).toBe(true);
});

it.each(['/v1/session/logout', '/v1/session/revoke-all'] as const)('waits for queued edits with full storage before %s', async (path) => {
	const store = await loaded([row('a', 'Mix')]);
	const { afterEdits } = await import('./member-playlists.svelte.js');
	const replies: Array<ReturnType<typeof Promise.withResolvers<Response>>> = [];
	fetchMock.mockImplementation(() => {
		const reply = Promise.withResolvers<Response>();
		replies.push(reply);
		return reply.promise;
	});
	const edits = [store.removeTrack('a', MBID(1)), store.removeTrack('a', MBID(2))];
	await vi.waitFor(() => expect(replies).toHaveLength(1));
	vi.spyOn(window.localStorage, 'setItem').mockImplementation(() => {
		throw new DOMException('Storage full', 'QuotaExceededError');
	});
	const send = vi.fn(async () => true);
	const out = afterEdits(path, send);
	await turn();
	expect(send).not.toHaveBeenCalled();
	replies[0]!.resolve(new Response(null, { status: 204 }));
	await vi.waitFor(() => expect(replies).toHaveLength(2));
	expect(send).not.toHaveBeenCalled();
	replies[1]!.resolve(new Response(null, { status: 204 }));
	expect(await Promise.all(edits)).toEqual([true, true]);
	expect(await out).toBe(true);
	expect(send).toHaveBeenCalledOnce();
	expect(kept.has(PENDING_SIGN_OUT_KEY)).toBe(false);
	expect(swMessages.some(({ type }) => type === 'arm')).toBe(false);
});

it.each((['/v1/session/logout', '/v1/session/revoke-all'] as const).flatMap((path) =>
	(['storage writes denied', 'tight storage quota'] as const).map((storage) => ({ path, storage }))
))('warns at the edit wait bound with $storage before $path', async ({ path, storage }) => {
	const store = await loaded([row('a', 'Mix')]);
	const { afterEdits } = await import('./member-playlists.svelte.js');
	const reply = Promise.withResolvers<Response>();
	fetchMock.mockReturnValue(reply.promise);
	const edit = store.removeTrack('a', MBID(1));
	await vi.waitFor(() => expect(calls()).toContain('DELETE /v1/me/playlists/a/tracks/' + MBID(1)));
	const setItem = window.localStorage.setItem;
	const write = vi.spyOn(window.localStorage, 'setItem').mockImplementation((key, value) => {
		if (storage === 'storage writes denied') throw new DOMException('Storage unavailable', 'SecurityError');
		const growth = kept.has(key) ? value.length - kept.get(key)!.length : key.length + value.length;
		if (growth > 32) throw new DOMException('Storage full', 'QuotaExceededError');
		setItem(key, value);
	});
	if (storage === 'tight storage quota') {
		window.localStorage.setItem('nntune.probe', '');
		window.localStorage.removeItem('nntune.probe');
	}
	const send = vi.fn(async () => true);
	vi.useFakeTimers();
	try {
		const out = afterEdits(path, send);
		await vi.advanceTimersByTimeAsync(4999);
		expect(await toasts()).toEqual([]);
		expect(send).not.toHaveBeenCalled();
		await vi.advanceTimersByTimeAsync(1);
		expect(await out).toBe(false);
		expect(await toasts()).toContainEqual(expect.objectContaining({
			message: 'Some playlist changes couldn’t be confirmed. Try signing out again.'
		}));
		expect(send).not.toHaveBeenCalled();
		expect(write).toHaveBeenCalledWith(PENDING_SIGN_OUT_KEY, expect.any(String));
		expect(kept.has(PENDING_SIGN_OUT_KEY)).toBe(false);
		expect(swMessages.some(({ type }) => type === 'arm')).toBe(false);
		reply.resolve(new Response(null, { status: 204 }));
		expect(await edit).toBe(true);
		expect(await afterEdits(path, send)).toBe(true);
		expect(send).toHaveBeenCalledOnce();
	} finally {
		(await import('../shell/toasts.js')).clearToasts();
		vi.useRealTimers();
		reply.resolve(new Response(null, { status: 204 }));
		await edit;
	}
});

it.each(['absent', 'rejected'] as const)('does not wait for edits or send an unlocked keepalive fetch when service workers are blocked or unavailable (%s)', async (mode) => {
	vi.stubGlobal('navigator', {
		locks: { request: async (name: string, optsOrCb: unknown, maybeCb?: unknown) => ((typeof optsOrCb === 'function' ? optsOrCb : maybeCb) as (lock: object) => unknown)({ name, mode: 'exclusive' }) },
		...(mode === 'rejected' ? {
			serviceWorker: {
				controller: null,
				register: vi.fn(async () => { throw new Error('blocked'); }),
				addEventListener: vi.fn(),
				removeEventListener: vi.fn()
			}
		} : {})
	});
	const store = await loaded([row('a', 'Mix')]);
	const { afterEdits } = await import('./member-playlists.svelte.js');
	let resolveEdit!: (reply: Response) => void;
	fetchMock.mockImplementation((url: string, { method }: RequestInit) => {
		if (method === 'GET') return Promise.resolve(Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
		if (url.endsWith('/logout')) return Promise.resolve(new Response(null, { status: 204 }));
		return new Promise<Response>((resolve) => (resolveEdit = resolve));
	});
	void store.removeTrack('a', MBID(1));
	await vi.waitFor(() => expect(resolveEdit).toBeTypeOf('function'));
	const onWait = vi.fn();
	const send = vi.fn(async (_send?: typeof fetch) => true);
	expect(await afterEdits('/v1/session/logout', send, undefined, onWait)).toBe(true);
	expect(onWait).not.toHaveBeenCalled();
	expect(send).toHaveBeenCalledOnce();
	expect(kept.has(PENDING_SIGN_OUT_KEY)).toBe(false);
	const beforePagehide = fetchMock.mock.calls.length;
	window.dispatchEvent(new Event('pagehide'));
	expect(fetchMock.mock.calls).toHaveLength(beforePagehide);
	expect(fetchMock.mock.calls.some(([, init]) => init?.keepalive === true)).toBe(false);
	resolveEdit(new Response(null, { status: 204 }));
});

it('hands off via SW leave even if pagehide fires before the arm ack returns', async () => {
	const messages: Array<{ type: string; id?: string }> = [];
	const worker = {
		scriptURL: 'https://api.example.test/sign-out-sw.js',
		state: 'activated',
		postMessage: vi.fn((data: { type: string; id?: string }, ports?: MessagePort[]) => {
			messages.push(data);
			if (data.type === 'status') ports?.[0]?.postMessage({ ok: true });
			else if (data.type === 'cancel') ports?.[0]?.postMessage({ ok: true });
			// Intentionally never reply to 'arm' to verify leave does not depend on arm ack.
		}),
		addEventListener: vi.fn(),
		removeEventListener: vi.fn()
	};
	vi.stubGlobal('navigator', {
		locks: { request: async (name: string, optsOrCb: unknown, maybeCb?: unknown) => ((typeof optsOrCb === 'function' ? optsOrCb : maybeCb) as (lock: object) => unknown)({ name, mode: 'exclusive' }) },
		serviceWorker: {
			controller: worker,
			register: vi.fn(async () => ({ active: worker, waiting: null, installing: null })),
			addEventListener: vi.fn(),
			removeEventListener: vi.fn()
		}
	});
	const { out, answer, writes } = await signOutAfterEdits();
	await turn();
	window.dispatchEvent(new Event('pagehide'));
	expect(messages.some((msg) => msg.type === 'leave')).toBe(true);
	expect(writes()).not.toContain(LOGOUT);
	expect(fetchMock.mock.calls.some(([, init]) => init?.keepalive === true)).toBe(false);
	window.dispatchEvent(new Event('pageshow'));
	await out;
	expect(window.location.href).toBe('/login');
	answer(0);
});

it('releases the live and watch locks on multi-tab pagehide, clears marker before releasing liveLock on normal finish, and rejects concurrent afterEdits', async () => {
	const { out, sent, answer, writes, messages, swState, order } = await signOutWithSw(true, true);
	const { afterEdits } = await import('./member-playlists.svelte.js');
	const markerBefore = kept.get(PENDING_SIGN_OUT_KEY);
	const second = vi.fn(async () => true);
	expect(await afterEdits('/v1/session/revoke-all', second)).toBe(false);
	expect(second).not.toHaveBeenCalled();
	expect(kept.get(PENDING_SIGN_OUT_KEY)).toBe(markerBefore);

	const arm = messages.find((msg) => msg.type === 'arm')!;
	answer(0);
	await sent(2);
	expect(swState.heldLiveLock).toBe(true);
	answer(1);
	await out;
	await Promise.resolve();
	expect(messages.some((msg) => msg.type === 'cancel' && msg.id === arm.id)).toBe(true);
	expect(order.indexOf('marker:clear')).toBeGreaterThanOrEqual(0);
	expect(order.indexOf('marker:clear')).toBeLessThan(order.indexOf('live:release'));
	expect(swState.liveLockReleased).toBe(true);
	expect(writes()).toEqual([...REMOVED, LOGOUT]);
});

it('reloads instead of redirecting on pageshow when another account signed in after multi-tab SW pagehide', async () => {
	const { out, answer, writes, swState } = await signOutWithSw(true, true);
	const reload = vi.fn();
	Object.assign(window.location, { reload });
	window.dispatchEvent(new Event('pagehide'));
	await Promise.resolve();
	expect(swState.watchLockReleased).toBe(true);
	expect(writes()).not.toContain(LOGOUT);
	switchAccount(false);
	window.dispatchEvent(new Event('pageshow'));
	await out;
	expect(reload).toHaveBeenCalledOnce();
	expect(window.location.href).toBe('/library');
	answer(0);
});

it('cancels the armed service worker watch and clears the marker when another account signs in during the wait', async () => {
	const { out, answer, writes, messages, swState } = await signOutWithSw();
	const arm = messages.find((msg) => msg.type === 'arm')!;
	switchAccount(true);
	await vi.waitFor(() => expect(messages.some((msg) => msg.type === 'cancel' && msg.id === arm.id)).toBe(true));
	expect(swState.watchLockReleased).toBe(true);
	expect(kept.has(PENDING_SIGN_OUT_KEY)).toBe(false);
	answer(0);
	await out;
	expect(writes()).not.toContain(LOGOUT);
	expect(window.location.href).toBe('/library');
});

it('cancels the armed service worker watch and clears the marker on pagehide while an auth transition marker is pending', async () => {
	const { out, answer, writes, messages, swState } = await signOutWithSw();
	const arm = messages.find((msg) => msg.type === 'arm')!;
	kept.set(`${PENDING_PREFIX}pending-2`, '');
	window.dispatchEvent(new Event('pagehide'));
	expect(messages.some((msg) => msg.type === 'cancel' && msg.id === arm.id)).toBe(true);
	await Promise.resolve();
	expect(swState.watchLockReleased).toBe(true);
	expect(window.localStorage.getItem(AUTH_GENERATION_KEY)).toBe('first');
	expect(kept.has(PENDING_SIGN_OUT_KEY)).toBe(false);
	expect(writes()).not.toContain(LOGOUT);
	kept.delete(`${PENDING_PREFIX}pending-2`);
	switchAccount(false);
	answer(0);
	await out;
	expect(writes()).not.toContain(LOGOUT);
});

it('reports a sign-out HTTP 500 and keeps the dispatched marker for verification on reload', async () => {
	const { out, sent, answer } = await signOutWithSw();
	const plain = fetchMock.getMockImplementation()!;
	fetchMock.mockImplementation((url: string, init: RequestInit) =>
		url.endsWith('/logout') ? Promise.resolve(new Response(null, { status: 500 })) : plain(url, init));
	answer(0);
	await sent(2);
	answer(1);
	await out;
	expect(JSON.parse(kept.get(PENDING_SIGN_OUT_KEY)!)).toMatchObject({
		path: '/v1/session/logout',
		dispatched: true,
		gen: window.localStorage.getItem(AUTH_GENERATION_KEY)
	});
	const { readToasts } = await import('../shell/toasts.js');
	expect(readToasts()).toContainEqual(expect.objectContaining({ message: 'Could not sign out. Please try again.' }));
	expect(window.location.href).toBe('/library');
});

it('hands off via SW leave when a single pending edit rejects right before pagehide', async () => {
	const store = await loaded([row('a', 'Mix')]);
	const messages: Array<{ type: string; id?: string }> = [];
	const worker = {
		scriptURL: 'https://api.example.test/sign-out-sw.js',
		state: 'activated',
		postMessage: vi.fn((data: { type: string; id?: string }, ports?: MessagePort[]) => {
			messages.push(data);
			if (data.type === 'arm') ports?.[0]?.postMessage({ armed: true, hasOther: false });
			else if (data.type === 'status') ports?.[0]?.postMessage({ ok: true });
			else if (data.type === 'cancel') ports?.[0]?.postMessage({ ok: true });
		}),
		addEventListener: vi.fn(),
		removeEventListener: vi.fn()
	};
	vi.stubGlobal('navigator', {
		locks: {
			request: async (name: string, optsOrCb: unknown, maybeCb?: unknown) =>
				((typeof optsOrCb === 'function' ? optsOrCb : maybeCb) as (lock: object) => unknown)({ name, mode: 'exclusive' })
		},
		serviceWorker: {
			controller: worker,
			register: vi.fn(async () => ({ active: worker, waiting: null, installing: null })),
			addEventListener: vi.fn(),
			removeEventListener: vi.fn()
		}
	});
	let rejectEdit!: (error: Error) => void;
	fetchMock.mockImplementation((url: string, { method }: RequestInit) => {
		if (method === 'GET') return Promise.resolve(Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
		if (url.endsWith('/logout')) return Promise.resolve(new Response(null, { status: 204 }));
		return new Promise<Response>((_, reject) => (rejectEdit = reject));
	});
	Object.assign(window, { location: { href: '/library' } });
	const { signOut } = await import('../shell/sign-out.js');
	void store.removeTrack('a', MBID(1));
	const out = signOut();
	await vi.waitFor(() => expect(messages.some((msg) => msg.type === 'arm')).toBe(true));
	await vi.waitFor(() => expect(rejectEdit).toBeTypeOf('function'));
	const arm = messages.find((msg) => msg.type === 'arm')!;
	rejectEdit(new TypeError('navigation aborted'));
	await new Promise((resolve) => setTimeout(resolve, 600));
	expect(calls().filter((call) => !call.startsWith('GET'))).not.toContain(LOGOUT);
	window.dispatchEvent(new Event('pagehide'));
	expect(messages.some((msg) => msg.type === 'leave' && msg.id === arm.id)).toBe(true);
	window.dispatchEvent(new Event('pageshow'));
	await out;
	expect(calls().filter((call) => !call.startsWith('GET'))).not.toContain(LOGOUT);
});

it('proceeds immediately when a single pending edit fails with an HTTP error without pagehide', async () => {
	const store = await loaded([row('a', 'Mix')]);
	let answerEdit!: (reply: Response) => void;
	fetchMock.mockImplementation((url: string, { method }: RequestInit) => {
		if (method === 'GET') return Promise.resolve(Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
		if (url.endsWith('/logout')) return Promise.resolve(new Response(null, { status: 204 }));
		return new Promise<Response>((resolve) => (answerEdit = resolve));
	});
	Object.assign(window, { location: { href: '/library' } });
	const { signOut } = await import('../shell/sign-out.js');
	void store.removeTrack('a', MBID(1));
	const out = signOut();
	await vi.waitFor(() => expect(answerEdit).toBeTypeOf('function'));
	answerEdit(Response.json({ code: 'internal', message: 'boom' }, { status: 500 }));
	await out;
	expect(calls().filter((call) => !call.startsWith('GET'))).toContain(LOGOUT);
	expect(window.location.href).toBe('/login');
});

it('still completes sign-out after the five-second wait when a single pending edit rejects with a transport error without pagehide', async () => {
	vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'], shouldAdvanceTime: true });
	try {
		const store = await loaded([row('a', 'Mix')]);
		let rejectEdit!: (error: Error) => void;
		fetchMock.mockImplementation((url: string, { method }: RequestInit) => {
			if (method === 'GET') return Promise.resolve(Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
			if (url.endsWith('/logout')) return Promise.resolve(new Response(null, { status: 204 }));
			return new Promise<Response>((_, reject) => (rejectEdit = reject));
		});
		Object.assign(window, { location: { href: '/library' } });
		const { signOut } = await import('../shell/sign-out.js');
		void store.removeTrack('a', MBID(1));
		const out = signOut();
		await vi.waitFor(() => expect(rejectEdit).toBeTypeOf('function'));
		rejectEdit(new TypeError('offline'));
		await vi.advanceTimersByTimeAsync(4500);
		expect(calls().filter((call) => !call.startsWith('GET'))).not.toContain(LOGOUT);
		await vi.advanceTimersByTimeAsync(600);
		await out;
		expect(calls().filter((call) => !call.startsWith('GET'))).toContain(LOGOUT);
		expect(window.location.href).toBe('/login');
	} finally {
		vi.useRealTimers();
	}
});

it('keeps transport failures for reload verification while releasing the live lock after the grace period or on pagehide', async () => {
	vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'], shouldAdvanceTime: true });
	try {
		const { out, sent, answer, swState } = await signOutWithSw();
		const plain = fetchMock.getMockImplementation()!;
		fetchMock.mockImplementation((url: string, init: RequestInit) =>
			url.endsWith('/logout') ? Promise.reject(new TypeError('network down')) : plain(url, init));
		answer(0);
		await sent(2);
		answer(1);
		await out;
		expect(swState.heldLiveLock).toBe(true);
		const marker = JSON.parse(kept.get(PENDING_SIGN_OUT_KEY)!);
		expect(marker).toMatchObject({
			path: '/v1/session/logout',
			from: 'first',
			gen: window.localStorage.getItem(AUTH_GENERATION_KEY),
			leftAt: expect.any(Number),
			dispatched: true
		});
		await vi.advanceTimersByTimeAsync(2100);
		expect(kept.has(PENDING_SIGN_OUT_KEY)).toBe(true);
		expect(swState.liveLockReleased).toBe(true);
	} finally {
		vi.useRealTimers();
	}

	newBrowser();
	vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'], shouldAdvanceTime: true });
	try {
		const { out, sent, answer, swState } = await signOutWithSw();
		const plain = fetchMock.getMockImplementation()!;
		fetchMock.mockImplementation((url: string, init: RequestInit) =>
			url.endsWith('/logout') ? Promise.reject(new TypeError('navigation aborted')) : plain(url, init));
		answer(0);
		await sent(2);
		answer(1);
		await out;
		expect(swState.heldLiveLock).toBe(true);
		window.dispatchEvent(new Event('pagehide'));
		await Promise.resolve();
		expect(swState.liveLockReleased).toBe(true);
		await vi.advanceTimersByTimeAsync(2100);
		expect(kept.has(PENDING_SIGN_OUT_KEY)).toBe(true);
	} finally {
		vi.useRealTimers();
	}
});

it('does not block a second afterEdits call when there are no pending edits', async () => {
	await loaded([row('a', 'Mix')]);
	const { afterEdits } = await import('./member-playlists.svelte.js');
	let finishFirst!: () => void;
	const first = afterEdits('/v1/session/logout', () => new Promise<boolean>((resolve) => {
		finishFirst = () => resolve(true);
	}));
	const second = vi.fn(async () => true);
	expect(await afterEdits('/v1/session/logout', second)).toBe(true);
	expect(second).toHaveBeenCalledOnce();
	finishFirst();
	expect(await first).toBe(true);
});

it('distinguishes outstanding writes from completed edits, failed edits, and cross-tab visibility events', async () => {
	const store = await loaded([row('a', 'Mix')]);
	const { afterEdits } = await import('./member-playlists.svelte.js');
	expect(store.answered()).toBeUndefined();

	let resolveEdit!: (reply: Response) => void;
	fetchMock.mockImplementationOnce(() => new Promise<Response>((resolve) => (resolveEdit = resolve)));
	const firstEdit = store.removeTrack('a', MBID(1));
	await vi.waitFor(() => expect(resolveEdit).toBeTypeOf('function'));
	expect(store.answered()).toBeDefined();
	resolveEdit(new Response(null, { status: 204 }));
	await firstEdit;
	expect(store.answered()).toBeUndefined();

	const onWait = vi.fn();
	let finishFirst!: () => void;
	const firstLogout = afterEdits('/v1/session/logout', () => new Promise<boolean>((resolve) => {
		finishFirst = () => resolve(true);
	}), undefined, onWait);
	expect(onWait).not.toHaveBeenCalled();
	expect(kept.has(PENDING_SIGN_OUT_KEY)).toBe(false);
	const secondLogout = vi.fn(async () => true);
	expect(await afterEdits('/v1/session/logout', secondLogout, undefined, onWait)).toBe(true);
	expect(secondLogout).toHaveBeenCalledOnce();
	expect(onWait).not.toHaveBeenCalled();
	finishFirst();
	expect(await firstLogout).toBe(true);

	fetchMock
		.mockResolvedValueOnce(Response.json({ code: 'internal', message: 'boom' }, { status: 500 }))
		.mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
	await store.update('a', { name: 'Mix 2' });
	expect(store.answered()).toBeUndefined();

	fetchMock
		.mockRejectedValueOnce(new TypeError('offline'))
		.mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
	await store.update('a', { name: 'Mix 3' });
	expect(store.answered()).toBeUndefined();

	window.dispatchEvent(Object.assign(new Event('storage'), { key: 'nntune.playlist.access.v1.change' }));
	expect(store.answered()).toBeUndefined();
	expect(await afterEdits('/v1/session/logout', async () => true, undefined, onWait)).toBe(true);
	expect(onWait).not.toHaveBeenCalled();

	let resolveNext!: (reply: Response) => void;
	fetchMock.mockImplementationOnce(() => new Promise<Response>((resolve) => (resolveNext = resolve)));
	const nextEdit = store.removeTrack('a', MBID(2));
	await vi.waitFor(() => expect(resolveNext).toBeTypeOf('function'));
	expect(store.answered()).toBeDefined();
	const logoutSpy = vi.fn(async () => true);
	const waitingLogout = afterEdits('/v1/session/logout', logoutSpy, undefined, onWait);
	expect(onWait).toHaveBeenCalledOnce();
	await turn();
	expect(logoutSpy).not.toHaveBeenCalled();
	resolveNext(new Response(null, { status: 204 }));
	await nextEdit;
	expect(await waitingLogout).toBe(true);
	expect(logoutSpy).toHaveBeenCalledOnce();
	expect(store.answered()).toBeUndefined();
});

it('does not let an old account write settling clear pendingWrites of a replacement account', async () => {
	const store = await loaded([row('a', 'Mix')]);
	let resolveOld!: (reply: Response) => void;
	fetchMock.mockImplementationOnce(() => new Promise<Response>((resolve) => (resolveOld = resolve)));
	const oldEdit = store.removeTrack('a', MBID(1));
	await vi.waitFor(() => expect(resolveOld).toBeTypeOf('function'));
	expect(store.answered()).toBeDefined();

	switchAccount(true);
	sessions = () => Response.json({ session_binding: 'theirs', same_member: false, ended: false });
	fetchMock.mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('b', 'Theirs')] }));
	await store.load();
	expect(store.answered()).toBeUndefined();

	let resolveNew!: (reply: Response) => void;
	fetchMock.mockImplementationOnce(() => new Promise<Response>((resolve) => (resolveNew = resolve)));
	const newEdit = store.removeTrack('b', MBID(2));
	await vi.waitFor(() => expect(resolveNew).toBeTypeOf('function'));
	expect(store.answered()).toBeDefined();

	resolveOld(new Response(null, { status: 204 }));
	await oldEdit;
	await turn();
	expect(store.answered()).toBeDefined();

	resolveNew(new Response(null, { status: 204 }));
	await newEdit;
	expect(store.answered()).toBeUndefined();
});

/** Whether the browser would ask before it leaves the page now. */
const asksToStay = () => !window.dispatchEvent(new Event('beforeunload', { cancelable: true }));
/** Edits get their answers only from the test. `answer` is for the oldest one of that method without any. */
const holdEdits = () => {
	const waiting: { method: string; reply: (reply: Response) => void }[] = [];
	fetchMock.mockImplementation((_, { method }) => method === 'GET' ? Promise.resolve(Response.json({ folders: [], playlists: [row('a', 'Mix')] })) : new Promise((reply) => waiting.push({ method, reply })));
	const answer = (method: string, reply = new Response(null, { status: 204 })) => waiting.splice(waiting.findIndex((edit) => edit.method === method), 1)[0]!.reply(reply);
	return { waiting: () => waiting.map(({ method }) => method).sort(), answer };
};

it('asks before the page is left only while an edit has no answer', async () => {
	const store = await loaded([row('a', 'Mix')]), { waiting, answer } = holdEdits();
	expect(asksToStay()).toBe(false);
	const edits = [store.removeTrack('a', MBID(1)), store.removeTrack('a', MBID(2)), store.create()];
	expect(asksToStay()).toBe(true);
	await vi.waitFor(() => expect(waiting()).toEqual(['DELETE', 'POST']));
	answer('DELETE');
	answer('POST', Response.json(row('b', 'New'), { status: 201 }));
	expect(await edits[0]).toBe(true);
	expect(await edits[2]).toMatchObject({ id: 'b', name: 'New' });
	// The second song waits for the first one, so only this page has it.
	await vi.waitFor(() => expect(waiting()).toEqual(['DELETE']));
	expect(asksToStay()).toBe(true);
	answer('DELETE', Response.json({ code: 'internal', message: 'no' }, { status: 500 }));
	expect(await edits[1]).toBe(false);
	expect(asksToStay()).toBe(false);
});

it('asks itself before a redirect, and a yes is for that redirect only', async () => {
	const { mayLeave } = await import('../billing/billingClient.js');
	const store = await loaded([row('a', 'Mix')]), { waiting, answer } = holdEdits(), confirm = vi.fn();
	Object.assign(window, { confirm });
	expect(await mayLeave()).toBe(true);
	expect(confirm).not.toHaveBeenCalled();
	const edits = [store.removeTrack('a', MBID(1)), store.removeTrack('a', MBID(2))];
	await vi.waitFor(() => expect(waiting()).toEqual(['DELETE']));
	confirm.mockReturnValueOnce(false).mockReturnValueOnce(true);
	expect(await mayLeave()).toBe(false);
	expect(asksToStay()).toBe(true);
	expect(await mayLeave()).toBe(true);
	// An answer between the yes and the redirect does not bring the question back.
	answer('DELETE');
	expect(await edits[0]).toBe(true);
	expect(asksToStay()).toBe(false);
	expect(asksToStay()).toBe(true);
	await vi.waitFor(() => expect(waiting()).toEqual(['DELETE']));
	answer('DELETE');
	expect(await edits[1]).toBe(true);
	expect(await mayLeave()).toBe(true);
	expect(confirm).toHaveBeenCalledTimes(2);
	void store.removeTrack('a', MBID(3));
	const { heldAccountSession } = await import('../auth-fence.js');
	// A yes that came to nothing does not silence the browser's own question.
	const check = vi.spyOn(heldAccountSession()!, 'run').mockResolvedValueOnce(undefined);
	confirm.mockReturnValueOnce(true);
	expect(await mayLeave()).toBe(false);
	expect(asksToStay()).toBe(true);
	check.mockRestore();
	confirm.mockImplementationOnce(() => { switchAccount(false); return true; });
	expect(await mayLeave()).toBe(false);
	// This tab has not heard of the other sign-in, but the edits are of an account that has gone.
	expect(asksToStay()).toBe(false);
});

it('does not ask for the edits of an account that has gone', async () => {
	const store = await loaded([row('a', 'Mix')]), { waiting, answer } = holdEdits();
	void store.removeTrack('a', MBID(1));
	await vi.waitFor(() => expect(waiting()).toEqual(['DELETE']));
	switchAccount();
	expect(asksToStay()).toBe(false);
	await store.load();
	void store.removeTrack('a', MBID(2));
	await vi.waitFor(() => expect(waiting()).toEqual(['DELETE', 'DELETE']));
	answer('DELETE');
	await turn();
	expect(asksToStay()).toBe(true);
	answer('DELETE');
	await vi.waitFor(() => expect(asksToStay()).toBe(false));
	// This edit is what tells the store that its account has gone.
	switchAccount(false);
	await store.removeTrack('a', MBID(3));
	expect(asksToStay()).toBe(false);
	expect(waiting()).toEqual([]);
});

it('does not ask while it sends old playlists, which the browser keeps until the account has them', async () => {
	legacy.list = [{ id: 'local-1', title: 'Old mix', trackIds: [MBID(1)] }];
	const { waiting, answer } = holdEdits();
	const { memberPlaylists } = await import('./member-playlists.svelte.js');
	await memberPlaylists.load();
	await vi.waitFor(() => expect(waiting()).toEqual(['POST']));
	expect(asksToStay()).toBe(false);
	answer('POST', Response.json({ playlists: [{ local_id: 'local-1', id: 'a', track_count: 1 }] }));
	await vi.waitFor(() => expect(legacy.dropped).toEqual([['local-1']]));
});

it('clears the beforeunload leave guard on pagehide handoff', async () => {
	const { out, answer } = await signOutAfterEdits();
	expect(asksToStay()).toBe(true);
	window.dispatchEvent(new Event('pagehide'));
	expect(asksToStay()).toBe(false);
	window.dispatchEvent(new Event('pageshow'));
	await out;
	answer(0);
});

it('clears the beforeunload leave guard when sign-out finishes at the 5-second cap', async () => {
	vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'], shouldAdvanceTime: true });
	try {
		const capped = await signOutAfterEdits();
		expect(asksToStay()).toBe(true);
		await vi.advanceTimersByTimeAsync(5500);
		await capped.out;
		expect(asksToStay()).toBe(false);
		expect(window.location.href).toBe('/login');
	} finally {
		vi.useRealTimers();
	}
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

/** Makes one playlist per request key, as the API does. `loses` says which answers do not arrive. */
function keepsKeys(loses: { reply: boolean; list: boolean }) {
	const made = new Map<string, ReturnType<typeof row>>();
	fetchMock.mockImplementation(async (url: string, { method, body }: RequestInit) => {
		if (method === 'POST') {
			const { name = 'Mix (copy)', request_key } = JSON.parse(body as string);
			if (!made.has(request_key)) made.set(request_key, row(`made-${made.size + 1}`, name));
			if (loses.reply) throw new TypeError('Failed to fetch');
			return Response.json(made.get(request_key), { status: 201 });
		}
		if (method !== 'GET') return method === 'PATCH' ? Response.json(row('a', 'Trip')) : new Response(null, { status: 204 });
		if (loses.list) throw new TypeError('Failed to fetch');
		return Response.json({ folders: [], playlists: [...made.values(), row('a', 'Mix')] });
	});
	return made;
}

it.each([
	['Create', (store: typeof memberPlaylists) => store.create()],
	['Duplicate', (store: typeof memberPlaylists) => store.duplicate('a')]
])('%s makes one playlist when it is pressed again after its reply and the list were lost, and another one after that', async (_, press) => {
	const store = await loaded([row('a', 'Mix')]), loses = { reply: true, list: true }, made = keepsKeys(loses);
	expect(await press(store)).toBeUndefined();
	expect(await press(store)).toBeUndefined();
	expect(store.playlists.map(({ id }) => id)).toEqual(['a']);
	loses.reply = loses.list = false;
	expect((await press(store))?.id).toBe('made-1');
	expect([...made.values()].map(({ id }) => id)).toEqual(['made-1']);
	expect((await press(store))?.id).toBe('made-2');
	expect(store.playlists.map(({ id }) => id)).toEqual(['made-2', 'made-1', 'a']);
});

it.each(['reload', 'switch', 'full storage', 'unrelated playlist', '422', '503', '408', '429', '401'])('retries unanswered creates across %s', async (scenario) => {
	let store = await loaded();
	if (scenario === 'full storage') vi.spyOn(window.sessionStorage, 'setItem').mockImplementation(() => { throw new DOMException('full', 'QuotaExceededError'); });
	if (Number(scenario)) fetchMock.mockResolvedValueOnce(Response.json({}, { status: Number(scenario) }));
	else fetchMock.mockRejectedValueOnce(new TypeError('Failed to fetch'));
	const playlists = scenario === 'unrelated playlist' ? [row('other', 'Travel')] : [];
	fetchMock.mockResolvedValueOnce(Response.json({ folders: [], playlists }));
	await store.create({ name: 'Mix' });
	const original = bodyOf(1).request_key;
	expect(original).toBeTruthy();
	if (scenario === 'switch') {
		switchAccount(false);
		prove('other', 'first+');
	}
	if (scenario === 'reload' || scenario === 'switch') {
		vi.resetModules();
		store = await loaded();
	}
	fetchMock.mockResolvedValueOnce(Response.json(row('b', 'Mix'), { status: 201 }));
	expect((await store.create({ name: 'Mix' }))?.id).toBe('b');
	const retry = bodyOf(calls().length - 1).request_key;
	if (scenario === 'switch' || scenario === '422') expect(retry).not.toEqual(original);
	else expect(retry).toEqual(original);
});

it('makes a second copy when the first one showed up in the list after its reply was lost', async () => {
	const store = await loaded([row('a', 'Mix')]), loses = { reply: true, list: false };
	keepsKeys(loses);
	await store.duplicate('a');
	expect(store.playlists.map(({ id }) => id)).toEqual(['made-1', 'a']);
	loses.reply = false;
	expect((await store.duplicate('a'))?.id).toBe('made-2');
});

it('keeps the duplicate key for an existing copy and a new copy with different tracks', async () => {
	const rows = [row('a', 'Mix'), row('old', 'Mix (copy)')];
	const store = await loaded(rows);
	fetchMock.mockRejectedValueOnce(new TypeError('Failed to fetch'))
		.mockResolvedValueOnce(Response.json({ folders: [], playlists: [...rows, row('other', 'Mix (copy)', { track_count: 2 })] }));
	await store.duplicate('a');
	fetchMock.mockResolvedValueOnce(Response.json(row('b', 'Mix (copy)'), { status: 201 }));
	await store.duplicate('a');
	expect(bodyOf(3).request_key).toBe(bodyOf(1).request_key);
});

it('restores a duplicate retry after editing the source and reloading', async () => {
	const store = await loaded([row('a', 'Mix')]), loses = { reply: true, list: true };
	const made = keepsKeys(loses);
	await store.update('a', { name: 'Trip' });
	await store.duplicate('a');
	vi.resetModules();
	const fresh = await loaded([row('a', 'Trip')]);
	loses.reply = false;
	expect((await fresh.duplicate('a'))?.id).toBe('made-1');
	expect(made.size).toBe(1);
});

it('makes two copies when Duplicate is pressed twice before the first answer', async () => {
	const store = await loaded([row('a', 'Mix')]), made = keepsKeys({ reply: false, list: false });
	await Promise.all([store.duplicate('a'), store.duplicate('a')]);
	expect(made.size).toBe(2);
});

const rename = (store: typeof memberPlaylists) => store.update('a', { name: 'Trip' });
it.each([
	['a song was removed', (store: typeof memberPlaylists) => store.removeTrack('a', MBID(2))],
	['the songs were reordered', (store: typeof memberPlaylists) => store.reorderTracks('a', [MBID(2), MBID(1)])],
	['it was renamed', rename]
])('makes a new copy when %s after a Duplicate that got no answer', async (_, edit) => {
	const store = await loaded([row('a', 'Mix')]), loses = { reply: true, list: true };
	keepsKeys(loses);
	await store.duplicate('a');
	loses.reply = false;
	expect(await edit(store)).toBe(true);
	expect((await store.duplicate('a'))?.id).toBe('made-2');
});

it('makes a new copy when Duplicate is pressed again before the edit is answered', async () => {
	const store = await loaded([row('a', 'Mix')]), loses = { reply: true, list: true };
	keepsKeys(loses);
	await store.duplicate('a');
	loses.reply = false;
	const [, copy] = await Promise.all([rename(store), store.duplicate('a')]);
	expect(copy?.id).toBe('made-2');
	expect(calls().slice(-2)).toEqual(['PATCH /v1/me/playlists/a', 'POST /v1/me/playlists/a/duplicate']);
});

it('makes a new copy when the edit was made before the first Duplicate failed', async () => {
	const store = await loaded([row('a', 'Mix')]), loses = { reply: true, list: true };
	keepsKeys(loses);
	await Promise.all([store.duplicate('a'), rename(store)]);
	loses.reply = false;
	expect((await store.duplicate('a'))?.id).toBe('made-2');
	expect(calls().filter((call) => !call.startsWith('GET'))).toEqual(
		['POST /v1/me/playlists/a/duplicate', 'PATCH /v1/me/playlists/a', 'POST /v1/me/playlists/a/duplicate']);
});

it('does not keep the key of a failed create for the next account', async () => {
	const store = await loaded(), made = keepsKeys({ reply: true, list: true });
	await store.create({ name: 'Mix' });
	switchAccount();
	await store.create({ name: 'Mix' });
	expect(made.size).toBe(2);
});

it('moves device-local playlists to the account once the list has loaded, and drops them only after it says yes', async () => {
	prove();
	legacy.list = [{ id: 'local-1', title: 'Old mix', trackIds: [MBID(1), MBID(1), 'queue-id'] }];
	fetchMock.mockResolvedValueOnce(Response.json({ folders: [], playlists: [] })).mockResolvedValueOnce(new Response(null, { status: 500 }));
	const { memberPlaylists } = await import('./member-playlists.svelte.js');
	await memberPlaylists.load();
	await vi.waitFor(() => expect(calls()).toHaveLength(2));
	expect(bodyOf(1)).toEqual({ session_binding: expect.any(String), playlists: [{ local_id: 'local-1', name: 'Old mix', track_mbids: [MBID(1), MBID(1)] }] });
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

it.each([undefined, 1])('keeps repeats when an older import returns track_count %s', async (track_count) => {
	prove();
	legacy.list = [{ id: 'local-1', title: 'Old mix', trackIds: [MBID(1), MBID(1)] }];
	const warning = vi.spyOn(console, 'warn').mockImplementation(() => {});
	fetchMock.mockResolvedValueOnce(Response.json({ folders: [], playlists: [] }))
		.mockResolvedValueOnce(Response.json({ playlists: [{ local_id: 'local-1', id: 'p', track_count }] }));
	const { memberPlaylists } = await import('./member-playlists.svelte.js');
	await memberPlaylists.load();
	await vi.waitFor(() => expect(calls().length).toBeGreaterThanOrEqual(2));
	await turn();
	expect(legacy.dropped).toEqual([]);
	expect(warning).toHaveBeenCalled();
	warning.mockRestore();
});

it('retires a deleted rollback copy alongside a newly confirmed playlist', async () => {
	prove();
	legacy.list = [{ id: 'old', title: 'Deleted', trackIds: [MBID(1)] }, { id: 'local-1', title: 'Old mix', trackIds: [] }];
	fetchMock.mockResolvedValueOnce(Response.json({ folders: [], playlists: [] }))
		.mockResolvedValueOnce(Response.json({ playlists: [{ local_id: 'old', deleted: true }, { local_id: 'local-1', id: 'p', track_count: 0 }] }))
		.mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('p', 'Old mix')] }));
	const { memberPlaylists } = await import('./member-playlists.svelte.js');
	await memberPlaylists.load();
	await vi.waitFor(() => expect(legacy.dropped).toEqual([['old', 'local-1']]));
	await vi.waitFor(() => expect(memberPlaylists.playlists.map(({ name }) => name)).toEqual(['Old mix']));
});

it('drops the device-local playlists after the account confirms them', async () => {
	prove();
	legacy.list = [{ id: 'local-1', title: 'Old mix', trackIds: [] }];
	fetchMock.mockResolvedValueOnce(Response.json({ folders: [], playlists: [] }))
		.mockResolvedValueOnce(Response.json({ playlists: [{ local_id: 'local-1', id: 'p', track_count: 0 }] }))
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
	expect(bodyOf(2)).toEqual({ name: 'Evening', track_mbids: [MBID(5), MBID(6)] });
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
	expect(bodyOf(1)).toEqual({ name: 'Liked Songs 3', track_mbids: [MBID(2), MBID(1)], request_key: expect.any(String) });
	expect(calls()).toEqual(['GET /v1/me/playlists', 'POST /v1/me/playlists']);
});

const lost = async () => { throw new TypeError('Failed to fetch'); };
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
		if (init.method === 'POST') stored = [...stored, ...(JSON.parse(init.body!).tracks ?? JSON.parse(init.body!).track_mbids.map((track_mbid: string) => ({ track_mbid }))).map((song: { track_mbid: string }) => ({ id: song.track_mbid, ...song }))];
		if (init.method === 'DELETE') stored = entries;
		if (init.method === 'PUT') {
			const order: string[] = JSON.parse(init.body!).track_mbids;
			if (refuse || order.length !== stored.length || !stored.every(({ id }) => order.includes(id))) return Response.json({ code: 'conflict', message: 'the list has changed' }, { status: 409 });
			stored = order.map((id) => stored.find((entry) => entry.id === id)!);
		}
		if (init.method === 'PUT') return new Response(null, { status: 204 });
		if (path === '/v1/me/playlists') return Response.json({ folders: [], playlists: [row('a', 'Road', { track_count: stored.length })] });
		return Response.json({ ...row('a', 'Road'), track_mbids: stored.filter(({ id, track_mbid }) => id === track_mbid).map(({ id }) => id), entries: stored, added_mbids: suggested.map(s => s.mbid) });
	});
	await store.read('a');
	const { clearToasts } = await import('../shell/toasts.js');
	clearToasts();
	const { enhancePlaylist } = await import('../catalogue/radio.js'), { listener } = await import('../listener/index.svelte.js');
	await enhancePlaylist((await listener.acquire())!, 'a');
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
	expect(messages).toEqual(['Enhanced with 2 songs.']);
	undo!.run();
	await vi.waitFor(() => expect(stored()).toEqual(entries));
});

it('Enhance says the songs were only added when their new order is refused', async () => {
	const { stored, messages, undo } = await enhanced(imported, true);
	expect(stored().slice(0, imported.length)).toEqual(imported);
	expect(messages).toEqual(['We couldn’t save the new order.', 'Added 2 songs.']);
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
	await (await import('./playlist-menu.js')).createFolder();
	expect(playlistDialogs.request?.kind).toBe('folder');
	switchAccount();
	expect(playlistDialogs.request).toBeNull();
});

it('makes no playlist from the Liked Songs of the account before', async () => {
	fetchMock.mockImplementationOnce(lost);
	const { memberPlaylists: store } = await import('./member-playlists.svelte.js'), { playlistFromLiked } = await import('./playlist-menu.js');
	await store.load();
	fetchMock.mockImplementationOnce(hanging);
	const made = playlistFromLiked([MBID(1)]);
	await turn();
	fetchMock.mockImplementation(theirs);
	switchAccount();
	await made;
	expect(calls()).toEqual(['GET /v1/me/playlists', 'GET /v1/me/playlists']);
	await store.load();
	fetchMock.mockImplementation(async () => Response.json(row('c', 'Liked Songs'), { status: 201 }));
	await playlistFromLiked([MBID(2)]);
	expect(bodyOf(3)).toEqual({ name: 'Liked Songs', track_mbids: [MBID(2)], request_key: expect.any(String) });
});

it.each(['starts', 'asks for songs', 'saves the new order', 'is done'])('says nothing more about an Enhance when another account signs in as it %s', async (moment) => {
	const store = await loaded([row('a', 'Mix')]), song = { mbid: MBID(2), track_id: MBID(2), title: 'Song', artist: 'Artist', available: true };
	fetchMock.mockImplementation(async (url: string, { method = 'GET' }: RequestInit) => {
		if (moment === (url.includes('/v1/radio') ? 'asks for songs' : method === 'PUT' && 'saves the new order')) switchAccount();
		if (method === 'POST' && url.endsWith('/tracks')) {
			return Response.json({ ...row('a', 'Mix', { track_count: 2 }), track_mbids: [MBID(1), MBID(2)], added_mbids: [MBID(2)] });
		}
		if (method !== 'GET') return new Response(null, { status: 204 });
		return Response.json(url.includes('/v1/radio') ? { items: [song] } : { ...row('a', 'Mix'), track_mbids: [MBID(1)], folders: [], playlists: [row('a', 'Mix')] });
	});
	await store.read('a');
	await import('../catalogue/radio.js');
	(await import('../catalogue/radio-actions.js')).enhanceAction((await (await import('../listener/index.svelte.js')).listener.acquire())!, 'a').run!();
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

it.each<[string, (menu: typeof import('./playlist-menu.js')) => unknown]>([
	['Create playlist', ({ createPlaylistAndOpen }) => createPlaylistAndOpen()],
	['Make this a playlist', ({ playlistFromLiked }) => playlistFromLiked([MBID(1)])]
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
	['Make this a playlist', ({ playlistFromLiked }) => () => playlistFromLiked([MBID(1)])]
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
	fetchMock.mockImplementation(async (_, { method }: RequestInit) => method === 'GET' ? theirs() : Response.json({ playlists: [{ local_id: 'local-2', id: 'p', track_count: 1 }] }));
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
	['is a 404', answers(404), 'not saved', (failed) => [failed]],
	['is a 404', answers(404), 'unreadable', (_, unsure) => [unsure]],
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

/** One playlist on a server that stores an edit, or not, before it gives `answer`. `read` is false while the playlist itself cannot be read. */
async function storing(answer: () => Promise<Response>, { stores = true, read = true } = {}) {
	const cover_url = '/v1/playlist-covers/a/1';
	let found = row('a', 'Mix', { cover_url, folder_id: 'old', track_count: 3, track_mbids: [MBID(1), MBID(2), MBID(3)] }) as ReturnType<typeof row> & { track_mbids: string[] };
	const copies: object[] = [], folders = [{ id: 'old', name: 'Old' }, { id: 'new', name: 'New' }];
	const store = await loaded([found], folders), server = { answer, stores, read, list: true };
	fetchMock.mockImplementation(async (url: string, { method, body }: RequestInit) => {
		if (method === 'GET' && !url.endsWith('/a')) return server.list ? Response.json({ folders, playlists: [...copies, found] }) : lost();
		if (method === 'GET') return server.read ? Response.json(found) : lost();
		if (!server.stores) return server.answer();
		if (url.includes('/tracks/order')) {
			if (url.includes('?') && !orderFrom(...found.track_mbids).endsWith(url.split('?')[1]!)) return Response.json({ code: 'conflict' }, { status: 409 });
			found = { ...found, track_mbids: JSON.parse(body as string).track_mbids };
			return new Response(null, { status: 204 });
		}
		if (method === 'POST') copies.push(row('copy', 'Mix (copy)'));
		if (method === 'PATCH') found = { ...found, ...JSON.parse(body as string) };
		if (url.endsWith('/cover')) found = { ...found, cover_url: method === 'PUT' ? '/v1/playlist-covers/a/2' : null } as typeof found;
		if (url.includes('/tracks/')) {
			const track_mbids = found.track_mbids.filter((mbid) => !url.endsWith(mbid));
			found = { ...found, track_mbids, track_count: track_mbids.length };
		}
		return server.answer();
	});
	await store.read('a');
	/** What another device saves. */
	const elsewhere = (change: object) => void (found = { ...found, ...change });
	return { store, server, elsewhere, songs: () => found.track_mbids, said: async () => (await toasts()).map(({ message, requestId }) => message || requestId) };
}
const sentEdits = () => calls().filter((call) => !call.startsWith('GET '));

/** Edits of which a read of the playlist shows that they were saved, what it then has, and what is said of one that failed or may have. */
const SHOWN: [string, (store: typeof memberPlaylists) => Promise<boolean>, object, string, string][] = [
	['a removed song', (store) => store.removeTrack('a', MBID(1)), { track_count: 2 }, 'We couldn’t remove that song.', 'We couldn’t check whether that song was removed.'],
	['a rename', (store) => store.update('a', { name: 'Trip' }), { name: 'Trip' }, 'We couldn’t save that change.', 'We couldn’t check whether that change was saved.'],
	['a move to a folder', (store) => store.update('a', { folder_id: 'new' }), { folder_id: 'new' }, 'We couldn’t save that change.', 'We couldn’t check whether that change was saved.'],
	['a move out of a folder', (store) => store.update('a', { folder_id: null }), { folder_id: null }, 'We couldn’t save that change.', 'We couldn’t check whether that change was saved.'],
	['a removed cover', (store) => store.setCover('a', null), { cover_url: null }, 'We couldn’t save the cover.', 'We couldn’t check whether the cover was saved.']
];
/** Edits of which no read shows that they were saved, and what the list then has. */
const UNSHOWN: [string, (store: typeof memberPlaylists) => Promise<unknown>, object, string, string][] = [
	['a new cover', (store) => store.setCover('a', new Blob(['cover'])), { id: 'a', cover_url: '/v1/playlist-covers/a/2' }, 'We couldn’t save the cover.', 'We couldn’t check whether the cover was saved.'],
	['a duplicate', (store) => store.duplicate('a'), { id: 'copy' }, 'We couldn’t duplicate that playlist.', 'We couldn’t check whether that playlist was duplicated.']
];
const UNANSWERED: [string, () => Promise<Response>][] = [['is lost', lost], ['is a 503', answers(503)], ['cannot be read', async () => new Response('<p>', { status: 200, headers: { 'content-type': 'application/json' } })]];

it.each(SHOWN.flatMap(([name, edit, shows]) => UNANSWERED.map(([reply, answer]) => ({ name, edit, shows, reply, answer }))))(
	'says nothing of $name that was saved when its answer $reply', async ({ edit, shows, answer }) => {
		const { store, said } = await storing(answer);
		expect(await edit(store)).toBe(true);
		expect(store.get('a')).toMatchObject(shows);
		expect(await said()).toEqual([]);
		expect(sentEdits()).toHaveLength(1);
	});

it.each(UNSHOWN)('says that it could not check %s, and shows what was saved, when its answer is lost', async (_, edit, shows, __, unsure) => {
	const { store, said } = await storing(lost);
	expect(await edit(store)).toBeFalsy();
	expect(store.playlists).toContainEqual(expect.objectContaining(shows));
	expect(await said()).toEqual([unsure]);
	expect(sentEdits()).toHaveLength(1);
});

it.each([...SHOWN, ...UNSHOWN])('tells %s that failed from one that may still be saved', async (_, edit, __, failed, unsure) => {
	const { store, server, said } = await storing(answers(403), { stores: false });
	await edit(store);
	expect(await said()).toEqual([failed]);
	server.answer = answers(404);
	await edit(store);
	expect(await said()).toEqual([failed, failed]);
	expect((await toasts()).at(-1)?.requestId).toBe(CODE);
	server.answer = lost;
	await edit(store);
	server.read = false;
	await edit(store);
	expect(await said()).toEqual([failed, failed, unsure, unsure]);
	expect(sentEdits()).toHaveLength(4);
});

it('keeps both songs out when the first of two removals was saved and its answer is lost', async () => {
	const { store, said } = await storing(async () => sentEdits().length === 1 ? lost() : new Response(null, { status: 204 }));
	const seen: (readonly string[] | undefined)[] = [];
	const removals = [1, 2].map((n) => store.removeTrack('a', MBID(n)).finally(() => seen.push(store.tracksOf('a'))));
	expect(await Promise.all(removals)).toEqual([true, true]);
	expect(seen).toEqual([[MBID(3)], [MBID(3)]]);
	expect(store.get('a')?.track_count).toBe(1);
	expect(await said()).toEqual([]);
});

it('lets the server refuse a move after a removal without an answer only when another device was first', async () => {
	const [one, two, three] = [1, 2, 3].map(MBID) as [string, string, string];
	const { store, server, elsewhere, songs, said } = await storing(lost);
	// Another device has removed the song already.
	server.answer = answers(404);
	elsewhere({ track_mbids: [two, three], track_count: 2 });
	expect(await store.removeTrack('a', one)).toBe(true);
	expect(await store.reorderTracks('a', [three, two])).toBe(true);
	expect(songs()).toEqual([three, two]);
	expect(await said()).toEqual([]);

	elsewhere({ track_mbids: [one, two, three], track_count: 3 });
	await store.read('a');
	server.answer = lost;
	expect(await store.removeTrack('a', one)).toBe(true);
	elsewhere({ track_mbids: [three, two] });
	expect(await store.reorderTracks('a', [two, three])).toBe(false);
	expect(songs()).toEqual([three, two]);
	expect(await said()).toEqual(['We couldn’t save the new order.']);
});

it.each([['refuses', [3, 2, 4], false], ['saves', [2, 3, 4], true]] as const)('%s a move that waits behind a removal without an answer when another device left the order %j', async (_, theirs, saved) => {
	const { store, server, elsewhere, songs } = await storing(lost), mine = [4, 2, 3].map(MBID);
	elsewhere({ track_mbids: [1, 2, 3, 4].map(MBID), track_count: 4 });
	await store.read('a');
	server.answer = async () => {
		elsewhere({ track_mbids: theirs.map(MBID), track_count: 3 });
		return lost();
	};
	expect(await Promise.all([store.removeTrack('a', MBID(1)), store.reorderTracks('a', mine)])).toEqual([true, saved]);
	expect(songs()).toEqual(saved ? mine : theirs.map(MBID));
	expect(sentEdits().at(-1)).toBe(orderFrom(...[2, 3, 4].map(MBID)));
});

it.each(SHOWN)('shows what another device changed when a read finds %s saved', async (_, edit, shows) => {
	const { store, elsewhere, songs, said } = await storing(lost);
	elsewhere({ is_public: true, description: 'Theirs', track_mbids: [MBID(3), MBID(2), MBID(1)] });
	expect(await edit(store)).toBe(true);
	expect(store.get('a')).toMatchObject({ ...shows, is_public: true, description: 'Theirs' });
	expect(store.get('a')?.pending).toBeUndefined();
	expect(store.tracksOf('a')).toEqual(songs());
	expect(await said()).toEqual([]);
});

it.each([true, false])('says Private no more once a read finds a playlist public, and keeps the edit behind it: the next read works is %s', async (works) => {
	const { store, server, elsewhere } = await storing(lost);
	let release = () => {};
	server.answer = async () => {
		if (sentEdits().length === 1) return lost();
		await new Promise<void>((resolve) => (release = resolve));
		return Response.json(row('a', 'Trip 2'));
	};
	elsewhere({ is_public: true });
	const first = store.update('a', { name: 'Trip' }), second = store.update('a', { name: 'Trip 2' });
	expect(await first).toBe(true);
	await vi.waitFor(() => expect(sentEdits()).toHaveLength(2));
	expect(store.get('a')).toMatchObject({ name: 'Trip 2', pending: 'Visibility unknown' });
	server.read = works;
	release();
	expect(await second).toBe(true);
	await vi.waitFor(() => expect(store.get('a')?.pending).toBeUndefined());
	expect(store.get('a')).toMatchObject({ name: 'Trip 2', is_public: true });
});

it.each<[string, () => Promise<Response>]>([['is lost', lost], ['arrives', async () => new Response(null, { status: 204 })]])('shows no cover after a removal whose answer %s, also when the library cannot be read again', async (_, answer) => {
	const { store, server, said } = await storing(answer);
	server.list = false;
	expect(await store.setCover('a', null)).toBe(true);
	expect(store.get('a')?.cover_url).toBeNull();
	expect(await said()).toEqual([]);
});

it('says that a duplicate failed when it was not sent, and that it could not check one that was', async () => {
	const { store, said } = await storing(lost), { navigator } = globalThis;
	vi.stubGlobal('navigator', {});
	await store.duplicate('a');
	expect(sentEdits()).toEqual([]);
	expect(await said()).toEqual(['We couldn’t duplicate that playlist.']);
	vi.stubGlobal('navigator', navigator);
	await store.duplicate('a');
	expect(await said()).toEqual(['We couldn’t duplicate that playlist.', 'We couldn’t check whether that playlist was duplicated.']);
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

it('preserves folder dialog initial name with empty fallback and enforces owner checks', async () => {
	await loaded([], [{ id: 'f1', name: 'Road trips' }]);
	const { playlistDialogs } = await import('./playlist-dialogs.svelte.js');
	const { listener } = await import('../listener/index.svelte.js');
	const owner = await listener.acquire();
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

	await loaded([row('a', 'A Secret Mix')]);
	const { createPlaylistAndOpen } = await import('./playlist-menu.js');
	const { listener } = await import('../listener/index.svelte.js');
	const staleOwner = await listener.acquire();
	expect(staleOwner).toBeTruthy();

	switchAccount();
	await createPlaylistAndOpen(undefined, staleOwner);
	expect(calls()).toEqual(['GET /v1/me/playlists']);
	expect(went).toEqual([]);

	fetchMock
		.mockResolvedValueOnce(Response.json({ folders: [], playlists: [] }))
		.mockResolvedValueOnce(Response.json(row('b1', 'My playlist #1'), { status: 201 }));
	await createPlaylistAndOpen(undefined, null);
	expect(calls()).toEqual(['GET /v1/me/playlists', 'GET /v1/me/playlists', 'POST /v1/me/playlists']);
	expect(bodyOf(2)).toEqual({ name: 'My playlist #1', request_key: expect.any(String) });
	expect(went).toEqual(['/playlist/b1']);
});

it('waits for sign-in before capturing a playlist session', async () => {
	const { memberPlaylists: store } = await import('./member-playlists.svelte.js');
	const release = Promise.withResolvers<void>();
	const lock = vi.spyOn(navigator.locks, 'request').mockImplementationOnce(() => release.promise);
	fetchMock.mockImplementation(theirs);
	expect(store.state).toEqual({ kind: 'idle' });
	const pending = store.load();
	await turn();
	expect(store.state).toEqual({ kind: 'loading' });
	expect(lock).toHaveBeenCalledWith(AUTH_LOCK, { mode: 'shared' }, expect.any(Function));
	expect(calls()).toEqual([]);
	release.resolve();
	await pending;
	expect(store.state).toEqual({ kind: 'loaded', folders: [], playlists: [row('b', 'Theirs')] });
});

it('retries capture when the generation rotates and clears a failed capture on a new sign-in', async () => {
	const { memberPlaylists: store } = await import('./member-playlists.svelte.js');
	const request = navigator.locks.request;
	const lock = vi.spyOn(navigator.locks, 'request').mockImplementationOnce(request).mockImplementationOnce(async () => {
		switchAccount(false);
		return undefined;
	});
	fetchMock.mockImplementation(theirs);
	await store.load();
	expect(store.state.kind).toBe('loaded');
	expect(calls()).toEqual(['GET /v1/me/playlists']);
	switchAccount();
	lock.mockImplementationOnce(request).mockResolvedValueOnce(undefined);
	await store.load();
	expect(store.state).toMatchObject({ kind: 'failed', reason: 'error' });
	switchAccount();
	expect(store.state).toEqual({ kind: 'idle' });
});

it('distinguishes an expired session from a server failure and keeps the request reference', async () => {
	const { memberPlaylists: store } = await import('./member-playlists.svelte.js');
	fetchMock.mockResolvedValueOnce(Response.json({}, { status: 401 }))
		.mockResolvedValueOnce(Response.json({}, { status: 500, headers: { 'x-request-id': 'deadbeef01234567' } }));
	await store.load();
	expect(store.state).toEqual({ kind: 'failed', reason: 'auth' });
	await store.load();
	expect(store.state).toEqual({ kind: 'failed', reason: 'error', reference: 'deadbeef01234567' });
});

it('does not initialize a missing generation after invalidation and recovers on sign-in', async () => {
	const store = await loaded();
	window.localStorage.setItem(AUTH_GENERATION_KEY, '');
	window.dispatchEvent(Object.assign(new Event('storage'), { key: AUTH_GENERATION_KEY }));
	await store.load();
	expect(store.state).toEqual({ kind: 'failed', reason: 'auth' });
	expect(window.localStorage.getItem(AUTH_GENERATION_KEY)).toBe('');
	expect(calls()).toHaveLength(1);
	switchAccount();
	fetchMock.mockImplementation(theirs);
	await store.load();
	expect(store.state.kind).toBe('loaded');
});

it('keeps a saved mix discoverable by name after the library fails to load', async () => {
	const { memberPlaylists: store } = await import('./member-playlists.svelte.js');
	const mix = row('a', 'Daily Mix 1', { track_count: 1 });
	fetchMock.mockResolvedValueOnce(Response.json({}, { status: 500 }))
		.mockResolvedValueOnce(Response.json(mix, { status: 201 }));
	await store.load();
	expect(await store.create({ name: mix.name, tracks: [MBID(1)] })).toEqual(mix);
	expect(calls()).toEqual(['GET /v1/me/playlists', 'POST /v1/me/playlists']);
	expect(store.state).toMatchObject({ kind: 'failed', reason: 'error' });
	expect(store.playlists.find((playlist) => playlist.name === mix.name)).toEqual(mix);
});

it.each([{ release_mbid: MBID(3) }, { track_id: MBID(4) }])('reports a rejected edition without retrying as a recording %o', async (edition) => {
	const store = await loaded([row('a', 'Mix')]);
	const tracks = [{ track_mbid: MBID(2), ...edition }];
	const first = calls().length;
	fetchMock.mockResolvedValueOnce(Response.json({ code: 'validation_failed', message: 'invalid request body' }, { status: 422 }))
		.mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('a', 'Mix')] }));
	expect(await store.add('a', tracks)).toBe(false);
	expect(bodyOf(first)).toEqual({ tracks });
	expect(calls().slice(first).filter((call) => call.startsWith('POST'))).toHaveLength(1);
	expect((await toasts()).at(-1)?.message).toBe('This edition couldn’t be saved. Please try again later.');
});

it('keeps why the plan closed the list, and forgets it once the list opens again', async () => {
	const { status, body } = (JSON.parse(contractRaw) as { refusals: Record<string, { status: number; body: unknown }> }).refusals['lapsed']!;
	fetchMock.mockResolvedValueOnce(Response.json(body, { status }));
	const { memberPlaylists } = await import('./member-playlists.svelte.js');
	await memberPlaylists.load();
	expect(memberPlaylists.paywall).toMatchObject({ headline: 'Your subscription has lapsed', ctaHref: '/account/billing' });
	fetchMock.mockResolvedValueOnce(Response.json({ folders: [], playlists: [row('a', 'Road')] }));
	await memberPlaylists.load();
	expect(memberPlaylists.paywall).toBeNull();
	expect(memberPlaylists.playlists.map(({ id }) => id)).toEqual(['a']);
});

it.each([[500, 'internal'], [429, 'rate_limited']])('reports no plan refusal when the list fails with %i', async (status, code) => {
	fetchMock.mockResolvedValueOnce(Response.json({ code, message: 'no' }, { status }));
	const { memberPlaylists } = await import('./member-playlists.svelte.js');
	await memberPlaylists.load();
	expect(memberPlaylists.status).toBe('error');
	expect(memberPlaylists.paywall).toBeNull();
});
