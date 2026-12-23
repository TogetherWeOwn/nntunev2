import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { AUTH_GENERATION_KEY, SESSION_BINDING_HEADER } from '../auth-fence.js';
import { invalidateLibraryCache, LIBRARY_AUTH_CONTEXT_KEY, LIBRARY_OWNER_KEY, LIBRARY_SAVED_KEY, PLAYLIST_ACCESS_KEY } from './cache.js';
vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: 'https://api.example.test' }));
vi.mock('$app/navigation', () => ({ goto: async () => {} }));

/** Characters that `local` can hold, and a key that it refuses to write. */
let most: number, refused: string | undefined;
const size = (all: object) => Object.entries(all).reduce((sum, [key, value]) => sum + key.length + value.length, 0);
/** Storage whose keys are its own properties, as in a browser. */
function storage(): Storage {
	return Object.create({
		getItem(key: string) { return Object.hasOwn(this, key) ? (this as never)[key] : null; },
		setItem(key: string, value: string) {
			if (this as never === local && ((refused && key.startsWith(refused)) || size({ ...this as object, [key]: value }) > Math.max(most, size(this)))) throw new DOMException('Full', 'QuotaExceededError');
			(this as never as Record<string, string>)[key] = value;
		},
		removeItem(key: string) { delete (this as never as Record<string, string>)[key]; }
	});
}
/** Stores a change of `id` to public without an answer, as another tab does. */
function left(id: string, by = '?'.repeat(43), name = 'another tab') { local.setItem(`${PLAYLIST_ACCESS_KEY}.${name}`, JSON.stringify([id, 0, 1, by, 0])); }
const changes = () => Object.keys(local).filter((key) => key.startsWith(PLAYLIST_ACCESS_KEY)).map((key) => local.getItem(key)!);
/** Another tab has stored a change or its end. */
const tell = (to: EventTarget = window) => to.dispatchEvent(Object.assign(new Event('storage'), { key: `${PLAYLIST_ACCESS_KEY}.another tab` }));
type Member = 'A' | 'B';
type SavedRow = { kind: string; id: string; title: string; pinned_at: number | null };
type Row = { id: string; owner: Member; is_public: boolean };
const UNSURE = 'Visibility unknown';
let local: Storage, rows: Row[], signIn: { of: Member; name: string }, signIns: Map<string, Member>;
let api: 'new' | 'today' | 'once' | 'down', lost: boolean, late: (() => void)[];
/** Old playlists that the server was sent, by whom, and whether it takes them. */
let sent: { by: Member; local_id: string; name: string; track_mbids: string[] }[], takes: boolean;
/** The imported playlists of each member. The server keeps one of each `local_id`. */
let kept: { of: Member; local_id: string; track_mbids: string[] }[];
/** The saved library that each member has on the server, and what the next answer about it, or to an import, says. */
let library: { of: Member; row: object }[], answers: string[];
/** Runs when a request reaches the server, before that looks at the cookie, and again before the answer leaves. */
let arrives: ((request: string) => (() => void) | void) | undefined;
/** Lets the server send the list of playlists that it made before this ran out. */
let held: Promise<void> | undefined;

const view = ({ id, is_public }: Row) => ({ id, name: id, description: '', is_public, folder_id: null, track_count: 0, cover_url: null, updated_at: 1 });
/** Every change reaches the server only when `late` runs. Its reply is lost at once, or still to come. */
async function server(url: string, { method = 'GET', headers, body }: RequestInit): Promise<Response> {
	const path = url.replace('https://api.example.test', ''), leaves = arrives?.(`${method} ${path}`);
	try { return await answer(path, method, headers, body); } finally { leaves?.(); }
}
async function answer(path: string, method: string, headers: HeadersInit | undefined, body: BodyInit | null | undefined): Promise<Response> {
	const { of, name } = signIn, id = path.match(/^\/v1\/me\/playlists\/(\w+)$/)?.[1];
	if (path === '/v1/me/likes/session') {
		const earlier = new Headers(headers).get(SESSION_BINDING_HEADER);
		if (api === 'down') return Response.json({}, { status: 503 });
		const same = earlier && api !== 'today' && { same_member: signIns.get(earlier) === of };
		if (api === 'once') api = 'down';
		return Response.json({ session_binding: name, ...same });
	}
	if (path === '/v1/me/playlists/import') {
		const { session_binding, playlists } = JSON.parse(body as string);
		const status = api === 'today' && session_binding !== undefined ? 422 : session_binding !== undefined && session_binding !== name ? 412 : takes ? 200 : 503;
		answers.push(`${of} ${status}`);
		if (status === 422 || status === 412) return Response.json({}, { status });
		sent.push(...playlists.map((playlist: object) => ({ by: of, ...playlist })));
		if (takes) for (const { local_id, track_mbids } of playlists) if (!kept.some((row) => row.of === of && row.local_id === local_id)) kept.push({ of, local_id, track_mbids });
		return Response.json({}, { status });
	}
	const own = () => Response.json({ items: library.filter((entry) => entry.of === of).map(({ row }) => row), ...(api !== 'today' && { session_binding: name }) });
	if (path === '/v1/me/library') return own();
	if (path === '/v1/me/library/import') {
		const { session_binding, items } = JSON.parse(body as string), status = session_binding === undefined ? 200 : api === 'today' ? 422 : session_binding === name ? 200 : 412;
		answers.push(`${of} ${status}`);
		if (status !== 200) return Response.json({}, { status });
		library.push(...items.map((row: object) => ({ of, row: { pinned_at: null, ...row } })));
		return own();
	}
	const one = path.match(/^\/v1\/me\/library\/(\w+)\/([\w-]+)(\/pin)?$/);
	if (one) {
		const named = new Headers(headers).get(SESSION_BINDING_HEADER), at = library.findIndex((entry) => entry.of === of && (entry.row as SavedRow).id === one[2]);
		const status = api !== 'today' && named && named !== name ? 412 : 200;
		answers.push(`${of} ${status}`);
		if (status !== 200) return Response.json({}, { status });
		const change = body ? JSON.parse(body as string) : {}, before = library[at]?.row;
		const row = { kind: one[1], id: one[2], title: '', subtitle: '', art_path: null, saved_at: 1, pinned_at: null, ...before, ...(one[3] ? { pinned_at: change.pinned ? 1 : null } : change) };
		if (at >= 0) library.splice(at, 1);
		if (method !== 'DELETE') library.push({ of, row });
		return Response.json(row);
	}
	const row = rows.find((row) => row.id === id && row.owner === of);
	if (method === 'PATCH') return new Promise((resolve, reject) => {
		late.push(() => resolve(Response.json(view(Object.assign(row!, JSON.parse(body as string))))));
		if (lost) reject(new TypeError('Failed to fetch'));
	});
	if (id) return row ? Response.json({ ...view(row), track_mbids: [] }) : Response.json({}, { status: 404 });
	if (method === 'POST' && path === '/v1/me/playlists') {
		rows.push({ id: 'made', owner: of, is_public: false });
		return Response.json(view(rows.at(-1)!), { status: 201 });
	}
	if (path === '/v1/me/playlists') {
		const list = Response.json({ folders: [], playlists: rows.filter(({ owner }) => owner === of).map(view) }), hold = held;
		held = undefined;
		await hold;
		return list;
	}
	return Response.json({ items: [] });
}

let tab: Storage;
/** A new tab, or this one after a reload, with nothing in memory. */
async function open(session = storage()) {
	vi.resetModules();
	vi.stubGlobal('window', Object.assign(new EventTarget(), { localStorage: local, sessionStorage: (tab = session) }));
	vi.stubGlobal('sessionStorage', session);
	const { memberPlaylists: store } = await import('./member-playlists.svelte.js');
	await store.load();
	return store;
}
type Store = Awaited<ReturnType<typeof open>>;
/** As when the page also shows saved albums, which makes it ask whose the sign-in is. */
async function openNamed() {
	const store = await open();
	await (await import('./scope.js')).ensureLibraryScope();
	if (api !== 'down') expect(local.getItem(LIBRARY_OWNER_KEY)).toContain(signIn.name);
	return store;
}
const says = (store: Store, id = 'mix') => { const row = store.get(id); return row && (row.pending ?? (row.is_public ? 'Public' : 'Private')); };
const stored = () => JSON.stringify([local, tab]);
const named = (of: Member) => {
	const name = `${String.fromCharCode(97 + signIns.size).repeat(42)}A`;
	signIns.set(name, of);
	return { of, name };
};
/** Without `finished`, only the cookie arrives, and the page that asked for it never runs again. */
async function signsIn(of: Member, finished = true) {
	local.setItem(AUTH_GENERATION_KEY, crypto.randomUUID());
	signIn = named(of);
	window.dispatchEvent(Object.assign(new Event('storage'), { key: AUTH_GENERATION_KEY }));
	if (finished) await invalidateLibraryCache('sign-in');
}
/** A asks for Make public and gets no answer. */
async function unanswered(how = 'the reply is lost') {
	const store = await openNamed();
	lost = how === 'the reply is lost';
	const done = store.update('mix', { is_public: true });
	if (lost) await done;
	else await vi.waitFor(() => expect(late).toHaveLength(1));
	expect(says(store)).toBe(lost ? UNSURE : 'Making public…');
	return store;
}

beforeEach(() => {
	[most, refused, local] = [Infinity, undefined, storage()];
	rows = [{ id: 'mix', owner: 'A', is_public: false }, { id: 'road', owner: 'A', is_public: false }, { id: 'theirs', owner: 'B', is_public: false }];
	[signIns, api, lost, late] = [new Map(), 'new', true, []];
	[sent, takes, held] = [[], true, undefined];
	[kept, library, answers, arrives] = [[], [], [], undefined];
	signIn = named('A');
	vi.stubGlobal('caches', { keys: async () => [] });
	vi.stubGlobal('navigator', { locks: { request: async (name: string, options: LockOptions | LockGrantedCallback<unknown>, work = options as LockGrantedCallback<unknown>) => work({ name, mode: 'shared' }) } });
	vi.stubGlobal('fetch', server);
});
afterEach(() => vi.unstubAllGlobals());

const WAYS = ['the reply is lost', 'the reply is still to come'].flatMap((how) => [true, false].flatMap((finished) => ['the open tab', 'a new tab'].map((where) => ({
	how, finished, where, when: finished ? 'a sign-in' : 'a sign-in whose own page is gone'
}))));
it.each(WAYS)('doubts a Make public in $where after $when of the same member, until it lands, when $how', async ({ how, finished, where }) => {
	let store = await unanswered(how);
	await signsIn('A', finished);
	if (where === 'a new tab') store = await open();
	else await store.load();
	expect([says(store), says(store, 'road')]).toEqual([UNSURE, 'Private']);
	expect(says(await open(tab))).toBe(UNSURE);
	late[0]!();
	await store.read('mix');
	expect(says(store)).toBe('Public');
	expect(says(await open())).toBe('Public');
});

it.each(WAYS)('leaves nothing of it in $where after $when of another member, when $how', async ({ how, finished, where }) => {
	let store = await unanswered(how);
	const was = signIn.name;
	await signsIn('B', finished);
	if (where === 'a new tab') store = await open();
	else await store.load();
	expect(store.playlists.map(({ id }) => id)).toEqual(['theirs']);
	expect(says(store, 'theirs')).toBe('Private');
	expect(stored()).not.toMatch(/mix/);
	expect(stored()).not.toContain(was);
});

it('says so for every playlist while the server cannot name the sign-in, then only for the one it is about', async () => {
	await unanswered();
	await signsIn('A');
	api = 'down';
	const store = await open();
	expect([says(store), says(store, 'road')]).toEqual([UNSURE, UNSURE]);
	api = 'new';
	await store.read('road');
	expect([says(store), says(store, 'road')]).toEqual([UNSURE, 'Private']);
});

it('leaves nothing for another member who signs in while the server could name neither', async () => {
	await unanswered();
	await signsIn('A');
	api = 'down';
	await open();
	await signsIn('B');
	await open();
	api = 'new';
	const store = await open();
	expect(says(store, 'theirs')).toBe('Private');
	expect(stored()).not.toMatch(/mix/);
});

it('keeps the doubts of two sign-ins in a row, and warns that one could still undo Make private', async () => {
	await unanswered();
	await signsIn('A');
	let store = await open();
	await store.update('road', { is_public: true });
	await signsIn('A', false);
	store = await open();
	expect([says(store), says(store, 'road')]).toEqual([UNSURE, UNSURE]);
	lost = false;
	const made = store.update('mix', { is_public: false });
	await vi.waitFor(() => expect(late).toHaveLength(3));
	late[2]!();
	expect(await made).toBe(true);
	expect(says(store)).toBe(UNSURE);
	expect((await import('../shell/toasts.js')).readToasts().at(-1)?.message).toBe('That change was saved, but an earlier one could still undo it.');
	late[0]!();
	await store.read('mix');
	expect(says(store)).toBe('Public');
});

it.each(['A', 'B'] as const)('keeps a change of A that the server was not asked about apart when one of %s lands', async (who) => {
	const own = who === 'A' ? 'mix' : 'theirs', [first, second] = [named(who).name, named('A').name];
	await open();
	await signsIn(who);
	left(own, first, 'one');
	left('road', second, 'two');
	api = 'once';
	const store = await open();
	expect(says(store, own)).toBe(UNSURE);
	rows.find(({ id }) => id === own)!.is_public = true;
	await store.read(own);
	expect(changes()).toEqual([JSON.stringify(['road', 0, 1, second, 0])]);
	api = 'new';
	await store.read(own);
	expect(says(store, own)).toBe('Public');
	if (who === 'A') expect(says(store, 'road')).toBe(UNSURE);
	else expect(stored()).not.toMatch(/road/);
});

it('knows whose it is by the entry alone, when a clean-up was cut off after it had removed the owner', async () => {
	await unanswered();
	local.removeItem(LIBRARY_OWNER_KEY);
	await signsIn('A', false);
	expect(says(await open())).toBe(UNSURE);
});

it('takes it over when Home names the sign-in first', async () => {
	await unanswered();
	await signsIn('A');
	vi.stubGlobal('sessionStorage', Object.assign(window, { sessionStorage: (tab = storage()) }).sessionStorage);
	const { createLibraryRefresher } = await import('./refresh.js');
	const home = createLibraryRefresher({ sessionStorage: () => tab, invalidateLibraryCache });
	await home.refresh(async () => Response.json({ items: [] }, { headers: { [SESSION_BINDING_HEADER]: signIn.name } }));
	home.dispose();
	api = 'down';
	expect(says(await open(tab))).toBe(UNSURE);
	expect(stored()).not.toContain([...signIns.keys()][0]);
});

it.each([['a sign-out', undefined], ['a 401', 401]])('leaves nothing after %s, also of what waits', async (_, why) => {
	for (const waits of [false, true]) {
		await unanswered();
		if (waits) await signsIn('A');
		expect(stored()).toMatch(/mix/);
		await invalidateLibraryCache(why);
		expect(stored()).not.toMatch(/mix/);
	}
});

it.each(['A', 'B'] as const)('goes by the list of playlists when the API does not say whose the earlier sign-in was and %s signs in', async (who) => {
	await unanswered();
	api = 'today';
	await signsIn(who);
	const store = await open();
	await (await import('./scope.js')).ensureLibraryScope();
	expect(says(store)).toBe(who === 'A' ? UNSURE : undefined);
	if (who === 'B') expect(stored()).not.toMatch(/mix/);
	expect((await import('./cache.js')).ownerInDoubt()).toBe(false);
});

/** How A's change came to be stored without the name of the sign-in, or with it. */
const STORED: Record<string, () => Promise<unknown>> = {
	'with the name of the sign-in': unanswered,
	'while the server could not name the sign-in, which it did later': async () => {
		api = 'down';
		await unanswered();
		api = 'new';
		await openNamed();
	},
	'by the version before': async () => {
		await unanswered();
		Object.keys(local).filter((key) => key.startsWith(PLAYLIST_ACCESS_KEY)).forEach((key) => local.removeItem(key));
		local.setItem(PLAYLIST_ACCESS_KEY, `[["mix",[false,["${crypto.randomUUID()}",true]]]]`);
	}
};
const FULL = Object.keys(STORED).flatMap((how) => [0, 45, 46, 200].flatMap((free) => [true, false].map((finished) => ({ how, free, finished, when: finished ? 'a sign-in' : 'a sign-in whose own page is gone' }))));

/** B sees only B's playlist, and nothing of A is stored: at once, after B changes something, and in a new tab after that. */
async function nothingOfA() {
	let store = await open();
	expect(store.playlists.map(({ id }) => id)).toEqual(['theirs']);
	expect(says(store, 'theirs')).toBe('Private');
	expect(stored()).not.toMatch(/mix/);
	[most, refused, lost] = [Infinity, undefined, true];
	await store.update('theirs', { is_public: true });
	expect(stored()).not.toMatch(/mix/);
	store = await open();
	expect(says(store, 'theirs')).toBe(UNSURE);
	expect(stored()).not.toMatch(/mix/);
}

it.each(FULL)('gives another member nothing after $when with $free characters free, when a change was stored $how', async ({ how, free, finished }) => {
	await STORED[how]!();
	most = size(local) + free;
	await signsIn('B', finished);
	await nothingOfA();
});

it.each(FULL)('keeps the doubt of the same member after $when with $free characters free, when a change was stored $how', async ({ how, free, finished }) => {
	await STORED[how]!();
	most = size(local) + free;
	await signsIn('A', finished);
	const store = await open();
	if (how === 'by the version before' && !free) {
		// That version left no place for a name. Until one fits, nobody can tell this change from one of another account.
		expect([says(store), says(store, 'road')]).toEqual([UNSURE, UNSURE]);
		most = Infinity;
		await store.read('road');
	}
	expect([says(store), says(store, 'road')]).toEqual([UNSURE, 'Private']);
	late[0]!();
	await store.read('mix');
	expect(says(store)).toBe('Public');
});

it('gives another member nothing when only the cookie arrives of a sign-in that A changed something in, and the server could name neither until then', async () => {
	await open();
	local.setItem(AUTH_GENERATION_KEY, crypto.randomUUID());
	local.removeItem(LIBRARY_OWNER_KEY);
	api = 'down';
	await unanswered();
	[signIn, api] = [named('B'), 'new'];
	await nothingOfA();
});

it('removes what a tab of the account before stores late, also while another member has the library open', async () => {
	await openNamed();
	await signsIn('B');
	const store = await openNamed();
	left('mix');
	tell();
	await vi.waitFor(() => expect(stored()).not.toMatch(/mix/));
	expect(says(store, 'theirs')).toBe('Private');
	await nothingOfA();
});

it.each(['A', 'B'] as const)('stays safe when the browser refuses to store whose the change is and %s signs in', async (who) => {
	await unanswered();
	await signsIn(who);
	refused = PLAYLIST_ACCESS_KEY;
	if (who === 'B') return nothingOfA();
	const store = await open();
	expect([says(store), says(store, 'road')]).toEqual([UNSURE, UNSURE]);
	expect(await store.update('road', { is_public: true })).toBe(false);
	expect(late).toHaveLength(1);
	refused = undefined;
	await store.read('road');
	expect([says(store), says(store, 'road')]).toEqual([UNSURE, 'Private']);
});

it('says so in the tab that made a change it could not store, and gives another member nothing of it', async () => {
	await open();
	most = size(local);
	await unanswered();
	await signsIn('B');
	await nothingOfA();
});

it('keeps the earlier change at whatever write a tab dies while it stores the next one', async () => {
	const store = await unanswered(), moments: Record<string, string>[] = [], methods = Object.getPrototypeOf(local), { setItem, removeItem } = methods;
	methods.setItem = function (...write: [string, string]) { setItem.apply(this, write); moments.push({ ...this }); };
	methods.removeItem = function (key: string) { removeItem.call(this, key); moments.push({ ...this }); };
	await store.update('road', { is_public: true });
	expect(JSON.stringify(moments.at(-1))).toMatch(/mix.*road/);
	for (const left of moments) {
		local = Object.assign(storage(), left);
		expect(says(await open())).toBe(UNSURE);
	}
});

it('forgets a change to a playlist that is gone', async () => {
	await unanswered();
	rows = rows.filter(({ id }) => id !== 'mix');
	await open();
	expect(stored()).not.toMatch(/mix/);
});

const track = (letter: string) => `${letter.repeat(8)}-0000-4000-8000-000000000000`;
/** As the version stored it that kept playlists in the browser, with songs that repeat. */
const OLD = { kind: 'playlist', id: 'old', title: 'Old of A', subtitle: 'Playlist', artPath: null, savedAt: 1, trackIds: ['c', 'a', 'c', 'b', 'a'].map(track) };
const SENT = { local_id: 'old', name: 'Old of A', track_mbids: ['c', 'a', 'b'].map(track) };
/** What this tab offers to send, once it had the time to. */
async function offered() {
	const { saved } = await import('./saved.svelte.js');
	await saved.settled();
	await new Promise((resolve) => setTimeout(resolve));
	return saved.legacyPlaylists.map(({ id, title, trackIds }) => ({ id, title, trackIds }));
}
/** A has an old playlist that the server did not take. If the upload is lost, this browser does not know that. */
async function unsent(loses = false) {
	await openNamed();
	const context = tab.getItem(LIBRARY_AUTH_CONTEXT_KEY);
	local.setItem(`${LIBRARY_SAVED_KEY}.${context}`, JSON.stringify([{ kind: 'album', id: 'x', title: 'Album of A', subtitle: '', artPath: null, savedAt: 1 }, OLD]));
	takes = false;
	const uploads: string[] = [];
	if (loses) arrives = (request) => { if (request.endsWith('/import')) throw new TypeError(`Failed to fetch ${uploads.push(request)}`); };
	await open(tab);
	await vi.waitFor(() => expect([sent, uploads.length]).toEqual([loses ? [] : [{ by: 'A', ...SENT }], +loses]));
	sent = [];
}
const UNSENT = [0, 1, 100, 300, 5000].flatMap((free) => ['the open tab', 'a new tab'].flatMap((where) => [true, false].map((finished) => ({
	free, where, finished, when: finished ? 'a sign-in' : 'a sign-in whose own page is gone'
}))));

it.each(UNSENT.flatMap((way) => [false, true].map((loses) => ({ ...way, loses, it: loses ? 'was lost on its way' : 'was not taken' }))))('keeps an old playlist that $it for the same member in $where after $when with $free characters free, and sends it once', async ({ free, where, finished, loses }) => {
	await unsent(loses);
	most = size(local) + free;
	await signsIn('A', finished);
	await open(where === 'a new tab' ? undefined : tab);
	const kept = [{ id: OLD.id, title: OLD.title, trackIds: OLD.trackIds }];
	expect(await offered()).toEqual(kept);
	await open();
	expect(await offered()).toEqual(kept);
	expect(stored()).not.toMatch(/Album of A/);
	[sent, takes, arrives] = [[], true, undefined];
	await open();
	await vi.waitFor(() => expect(stored()).not.toMatch(/Old of A/));
	expect(sent).toEqual([{ by: 'A', ...SENT }]);
	await open();
	expect(await offered()).toEqual([]);
	expect(sent).toHaveLength(1);
});

it.each(UNSENT)('gives another member no old playlist in $where after $when with $free characters free', async ({ free, where, finished }) => {
	await unsent();
	most = size(local) + free;
	await signsIn('B', finished);
	takes = true;
	await open(where === 'a new tab' ? undefined : tab);
	expect(await offered()).toEqual([]);
	expect(stored()).not.toMatch(/of A/);
	await signsIn('A', finished);
	await open();
	expect(await offered()).toEqual([]);
	expect(sent).toEqual([]);
});

it('keeps an old playlist out of sight while the storage has no room to name the next sign-in, and sends it once when it has', async () => {
	await unsent();
	most = size(local);
	await signsIn('A');
	local.setItem('other', 'x'.repeat(most - size(local) - 'other'.length));
	await open();
	expect(await offered()).toEqual([]);
	expect(stored()).toMatch(/Old of A/);
	[most, takes] = [Infinity, true];
	await open();
	await vi.waitFor(() => expect(stored()).not.toMatch(/Old of A/));
	expect(sent).toEqual([{ by: 'A', ...SENT }]);
});

it.each(['A', 'B'] as const)('keeps an old playlist for the same member only when it waits through two sign-ins in a full storage, and %s is the second', async (who) => {
	await unsent();
	most = size(local);
	await signsIn('A');
	await signsIn(who);
	takes = true;
	await open();
	await vi.waitFor(() => expect(stored()).not.toMatch(/of A/));
	expect(sent).toEqual(who === 'A' ? [{ by: 'A', ...SENT }] : []);
});

/** Another tab of the same browser, open next to this one. What the first one stores reaches this one's storage at once, and its event only when `hears` runs. */
async function openNext(ready = true) {
	const first = { window, tab, sessionStorage };
	vi.resetModules();
	const next = Object.assign(new EventTarget(), { localStorage: local, sessionStorage: storage() });
	vi.stubGlobal('window', next);
	vi.stubGlobal('sessionStorage', next.sessionStorage);
	const { memberPlaylists: store } = await import('./member-playlists.svelte.js');
	const loaded = store.load();
	if (ready) await loaded;
	return {
		store, loaded,
		hears: () => tell(next),
		back: () => { vi.stubGlobal('window', first.window); vi.stubGlobal('sessionStorage', first.sessionStorage); tab = first.tab; }
	};
}

it.each([true, false].flatMap((heard) => [true, false].map((reads) => ({ heard, reads, event: heard ? 'arrives' : 'is late', also: reads ? ', which reads another playlist first' : '' }))))(
	'keeps a Make public of a new playlist in every tab when an older list reaches another tab$also and the storage event $event', async ({ heard, reads }) => {
		const store = await openNamed(), list = Promise.withResolvers<void>();
		held = list.promise;
		const other = await openNext(false);
		await vi.waitFor(() => expect(held).toBeUndefined());
		await store.create({ name: 'New' });
		await store.update('made', { is_public: true });
		expect(says(store, 'made')).toBe(UNSURE);
		if (heard) other.hears();
		if (reads) await other.store.read('road');
		list.resolve();
		await other.loaded;
		if (heard) expect(says(other.store, 'made')).toBe(UNSURE);
		expect([undefined, UNSURE]).toContain(says(other.store, 'made'));
		expect(changes().join()).toMatch(/made/);
		await store.read('road');
		expect(says(store, 'made')).toBe(UNSURE);
		expect(says(await open(), 'made')).toBe(UNSURE);
	});

it.each(['a list', 'one playlist'])('doubts in this tab what another one asked for while %s was on its way, before the storage event arrives', async (what) => {
	await openNamed();
	const other = await openNext(), { fetch } = globalThis, reply = Promise.withResolvers<void>();
	let asked = false;
	vi.stubGlobal('fetch', async (...ask: Parameters<typeof server>) => {
		const answer = await server(...ask);
		if (!asked && ask[0].endsWith(what === 'a list' ? '/me/playlists' : '/mix')) { asked = true; await reply.promise; }
		return answer;
	});
	if (what === 'a list') await signsIn('A', false);
	const reading = what === 'a list' ? other.store.load() : other.store.read('mix');
	await vi.waitFor(() => expect(asked).toBe(true));
	vi.stubGlobal('fetch', fetch);
	left('mix', signIn.name);
	reply.resolve();
	await reading;
	expect([says(other.store), says(other.store, 'road')]).toEqual([UNSURE, 'Private']);
});

/** Two tabs run at the same time, and what one stores reaches the other one's view of the storage a moment later. */
it.each(['first', 'second'].flatMap((lands) => [true, false].map((answered) => ({ lands, answered, its: answered ? 'gets its answer' : 'gets no answer' }))))(
	'keeps a change without an answer that a tab stores while another one, whose write lands $lands, $its', async ({ lands, answered }) => {
		await openNamed();
		const store = await open(tab), views = [local, Object.assign(storage(), local)], writes: ((to: Storage) => void)[][] = [[], []];
		views.forEach((view, at) => {
			const methods = Object.getPrototypeOf(view), { setItem, removeItem } = methods;
			methods.setItem = function (key: string, value: string) { setItem.call(this, key, value); writes[at]!.push((to) => to.setItem(key, value)); };
			methods.removeItem = function (key: string) { removeItem.call(this, key); writes[at]!.push((to) => to.removeItem(key)); };
		});
		const start = { ...local }, first = window;
		local = views[1]!;
		const other = await openNext(), second = window;
		other.back();
		local = views[0]!;
		lost = !answered;
		const made = store.update('mix', { is_public: true });
		await vi.waitFor(() => expect(late).toHaveLength(1));
		if (answered) late[0]!();
		expect(await made).toBe(answered);
		[local, lost] = [views[1]!, true];
		vi.stubGlobal('window', second);
		await other.store.update('road', { is_public: true });
		local = Object.assign(storage(), start);
		for (const write of (lands === 'first' ? writes : writes.toReversed()).flat()) write(local);
		for (const [at, page] of [first, second].entries()) {
			vi.stubGlobal('window', Object.assign(page, { localStorage: local }));
			tell(page);
			const shown = at ? other.store : store;
			await vi.waitFor(() => expect([says(shown), says(shown, 'road')]).toEqual([answered ? 'Public' : UNSURE, UNSURE]));
		}
		const next = await open();
		expect([says(next), says(next, 'road')]).toEqual([answered ? 'Public' : UNSURE, UNSURE]);
	});

/** How the cookie of someone else comes into the browser. */
const COMES: Record<string, (of: Member) => unknown> = {
	'a sign-in': signsIn, 'a sign-in whose own page is gone': (of) => signsIn(of, false), 'only a cookie': (of) => (signIn = named(of))
};
const LEAVES: Record<string, () => unknown> = {
	'stays signed in': () => {}, 'signs out': () => invalidateLibraryCache(), 'is signed out by the server': () => invalidateLibraryCache(401)
};
const BACK = Object.keys(COMES).flatMap((how) => Object.keys(LEAVES).flatMap((leaves) => [0, 200].map((free) => ({ how, leaves, free }))));

it.each(BACK)('doubts a change of A again when A is back after B, who comes with $how and $leaves, with $free characters free', async ({ how, leaves, free }) => {
	await unanswered();
	const { name } = signIn;
	most = size(local) + free;
	await COMES[how]!('B');
	let store = await open();
	expect([store.playlists.map(({ id }) => id), says(store, 'theirs')]).toEqual([['theirs'], 'Private']);
	expect(stored()).not.toMatch(new RegExp(`mix|${name}`));
	await LEAVES[leaves]!();
	await COMES[how]!('A');
	store = await open();
	expect([says(store), says(store, 'road')]).toEqual([UNSURE, 'Private']);
	expect((await import('./cache.js')).ownerInDoubt()).toBe(false);
	late[0]!();
	await store.read('mix');
	expect([says(store), changes()]).toEqual(['Public', []]);
});

it.each(['signs out', 'is signed out by the server'])('doubts it too if the server could never say who B was, and B %s', async (leaves) => {
	await unanswered();
	await signsIn('B');
	api = 'down';
	await open();
	await LEAVES[leaves]!();
	expect(stored()).not.toMatch(/mix/);
	api = 'new';
	await signsIn('A');
	const store = await open();
	expect([says(store), says(store, 'road')]).toEqual([UNSURE, 'Private']);
});

it.each(['A', 'B'] as const)('doubts it again after A, back after a sign-in of %s, has signed out and in, because the sign-in that sent it goes on', async (between) => {
	await unanswered();
	await signsIn(between);
	await open();
	await signsIn('A');
	expect(says(await open())).toBe(UNSURE);
	await invalidateLibraryCache();
	expect(stored()).not.toMatch(/mix/);
	await signsIn('A');
	const store = await open();
	expect([says(store), says(store, 'road')]).toEqual([UNSURE, 'Private']);
});

it.each(['signs out', 'is signed out by the server'])('does not store an earlier change again when the answer to a later one comes after A %s', async (leaves) => {
	const store = await unanswered();
	lost = false;
	const made = store.update('mix', { is_public: false });
	await vi.waitFor(() => expect(late).toHaveLength(2));
	await LEAVES[leaves]!();
	late[1]!();
	await made;
	expect(stored()).not.toMatch(/mix/);
});

it('keeps a change apart from a key with a longer name and from an entry that nobody can read', async () => {
	const other = `${PLAYLIST_ACCESS_KEY}0`;
	local.setItem(other, 'not an entry');
	local.setItem(`${PLAYLIST_ACCESS_KEY}.broken`, '{');
	await unanswered();
	expect(says(await open())).toBe(UNSURE);
	await signsIn('B');
	const store = await open();
	expect([says(store, 'theirs'), stored()]).toEqual(['Private', expect.not.stringMatching(/mix/)]);
	await invalidateLibraryCache();
	expect([local.getItem(other), Object.keys(local).includes(`${PLAYLIST_ACCESS_KEY}.broken`)]).toEqual(['not an entry', false]);
});

it('knows what became of a change once the one who sent it has signed out', async () => {
	await unanswered();
	await invalidateLibraryCache();
	expect(changes()).toEqual([]);
});

it('doubts it from every list while the server names nobody', async () => {
	await unanswered();
	await signsIn('B');
	await openElsewhere();
	await signsIn('A');
	api = 'down';
	for (const session of [undefined, undefined, tab]) expect(says(await open(session))).toBe(UNSURE);
});

it('doubts it from the page of that playlist too, and forgets it after a day', async () => {
	await unanswered();
	await signsIn('B');
	await openElsewhere();
	const left = { ...local }, time = Date.now();
	for (const hours of [23, 25]) {
		local = Object.assign(storage(), left);
		await signsIn('A');
		vi.spyOn(Date, 'now').mockReturnValue(time + hours * 3_600_000);
		vi.resetModules();
		vi.stubGlobal('window', Object.assign(new EventTarget(), { localStorage: local, sessionStorage: (tab = storage()) }));
		vi.stubGlobal('sessionStorage', tab);
		const { memberPlaylists: store } = await import('./member-playlists.svelte.js');
		await (await import('./scope.js')).ensureLibraryScope();
		await store.read('mix');
		expect([says(store), changes().length]).toEqual(hours < 24 ? [UNSURE, 1] : ['Private', 0]);
		// The saved library is hidden while it is in doubt whose it is.
		expect((await import('./cache.js')).ownerInDoubt()).toBe(false);
		vi.restoreAllMocks();
	}
});

it('keeps the changes of two members apart while they take turns', async () => {
	await unanswered();
	for (const [who, mine] of [['B', 'theirs'], ['A', 'mix'], ['B', 'theirs'], ['A', 'mix']] as const) {
		await signsIn(who);
		const store = await open();
		if (late.length === 1) await store.update('theirs', { is_public: true });
		expect(store.playlists.filter(({ pending }) => pending).map(({ id }) => id)).toEqual([mine]);
		expect(stored()).not.toMatch(who === 'A' ? /theirs/ : /mix/);
	}
});

/** Every entry that a tab stores from now on. */
function writes() {
	const { setItem } = Object.getPrototypeOf(local), entries: unknown[][] = [];
	Object.getPrototypeOf(local).setItem = function (key: string, value: string) { if (key.startsWith(PLAYLIST_ACCESS_KEY)) entries.push(JSON.parse(value)); setItem.call(this, key, value); };
	return entries;
}

/** The cookie of B arrives, and nothing else in the browser says so. */
const onlyCookie = () => (signIn = named('B'));

it.each([true, false])('gives B nothing of A in a tab that A left when only the cookie of B arrives, with a change of A without an answer: %s', async (doubt) => {
	if (doubt) await unanswered();
	else await openNamed();
	onlyCookie();
	const store = await open(tab);
	expect(store.playlists.map(({ id }) => id)).toEqual(['theirs']);
	expect(stored()).not.toMatch(/mix/);
	lost = true;
	await store.update('theirs', { is_public: true });
	expect(says(store, 'theirs')).toBe(UNSURE);
	const { name } = signIn;
	expect(stored()).toContain(name);
	await signsIn('B');
	expect(says(await open(), 'theirs')).toBe(UNSURE);
	expect(stored()).not.toContain(name);
});

it('leaves A nothing of a change that B made in a tab that A left, when only the cookie of B had arrived', async () => {
	await openNamed();
	onlyCookie();
	const store = await open(tab);
	await store.update('theirs', { is_public: true });
	await signsIn('A');
	await open(storage());
	await (await import('./scope.js')).ensureLibraryScope();
	expect(stored()).not.toMatch(/theirs/);
});

it('does not take a change to a playlist of A for one of B when the cookie of B arrives while A\'s playlists are open', async () => {
	const store = await openNamed();
	await store.read('mix');
	onlyCookie();
	vi.stubGlobal('fetch', async (...ask: Parameters<typeof server>) => { if (ask[1].method === 'PATCH') throw new TypeError('Failed to fetch'); return server(...ask); });
	const written = writes();
	await store.update('mix', { is_public: true });
	vi.stubGlobal('fetch', server);
	expect(written).toContainEqual(['mix', expect.any(Number), expect.any(Number), expect.anything(), 0]);
	expect(written).not.toContainEqual(['mix', expect.any(Number), expect.any(Number), signIn.name, expect.any(Number)]);
	await open();
	expect(stored()).not.toMatch(/mix/);
});

it('does not store a change of A for B when another tab learns of B just before it is stored', async () => {
	const store = await unanswered(), first = { window, tab, sessionStorage }, reply = Promise.withResolvers<void>();
	let reading = false;
	vi.stubGlobal('fetch', async (...ask: Parameters<typeof server>) => {
		const answer = await server(...ask);
		if (ask[0].endsWith('/mix') && ask[1].method !== 'PATCH' && !reading) { reading = true; await reply.promise; }
		return answer;
	});
	const change = store.update('mix', { is_public: false });
	await vi.waitFor(() => expect(reading).toBe(true));
	onlyCookie();
	await openElsewhere();
	vi.stubGlobal('window', first.window);
	vi.stubGlobal('sessionStorage', first.sessionStorage);
	const written = writes();
	reply.resolve();
	await change;
	expect(written).toContainEqual(['mix', expect.any(Number), expect.any(Number), expect.anything(), 0]);
	expect(written).not.toContainEqual(['mix', expect.any(Number), expect.any(Number), signIn.name, expect.any(Number)]);
	await openElsewhere();
	expect(stored()).not.toMatch(/mix/);
});

it.each(['a new tab', 'the first page after a sign-in'])('hides nothing of the library in %s while a change is on its way', async (where) => {
	if (where === 'a new tab') await openNamed();
	const store = await openNamed();
	lost = false;
	const made = store.update('mix', { is_public: true });
	await vi.waitFor(() => expect(late).toHaveLength(1));
	expect(changes().join()).toMatch(/mix/);
	expect((await import('./cache.js')).ownerInDoubt()).toBe(false);
	late[0]!();
	expect(await made).toBe(true);
});

it.each([true, false])('does not send an old playlist of A as B when only the cookie of B arrives, and its record names A: %s', async (names) => {
	await unsent();
	if (!names) for (const key of Object.keys(local)) if (key.startsWith(`${LIBRARY_SAVED_KEY}.`)) local.setItem(key, JSON.stringify([OLD]));
	takes = true;
	onlyCookie();
	await open(tab);
	await offered();
	await vi.waitFor(() => expect(stored()).not.toMatch(/Old of A/));
	expect(sent).toEqual([]);
});

it('keeps an old playlist in the browser while the server cannot say who is signed in, and sends it once when it can', async () => {
	await unsent();
	[takes, api] = [true, 'down'];
	await open(tab);
	expect(await offered()).toHaveLength(1);
	expect(sent).toEqual([]);
	api = 'new';
	await open(tab);
	await vi.waitFor(() => expect(sent).toEqual([{ by: 'A', ...SENT }]));
});

/** A page that shows no playlists, such as `/now-playing`. */
async function openElsewhere(session = storage()) {
	vi.resetModules();
	vi.stubGlobal('window', Object.assign(new EventTarget(), { localStorage: local, sessionStorage: (tab = session) }));
	vi.stubGlobal('sessionStorage', session);
	await (await import('./scope.js')).ensureLibraryScope();
}

it('takes a change that was stored late, without a name, for nobody\'s, and removes it on the next page of B that shows no playlists', async () => {
	await openNamed();
	await signsIn('B');
	await openElsewhere();
	left('mix');
	expect((await import('./cache.js')).ownerInDoubt()).toBe(true);
	await openElsewhere(tab);
	expect(stored()).not.toMatch(/mix/);
	expect((await import('./cache.js')).ownerInDoubt()).toBe(false);
});

it.each(['A', 'B'] as const)('finds out by the playlists of %s whose a change is that was made while the server could name nobody, on a page that shows none', async (who) => {
	local.setItem(AUTH_GENERATION_KEY, crypto.randomUUID());
	api = 'down';
	await unanswered();
	[signIn, api] = [named(who), 'new'];
	await openElsewhere();
	if (who === 'B') return expect(stored()).not.toMatch(/mix/);
	const store = await open(tab);
	expect([says(store), says(store, 'road')]).toEqual([UNSURE, 'Private']);
});

it('keeps such a change through a sign-in of the same member', async () => {
	api = 'down';
	await unanswered();
	api = 'new';
	await signsIn('A');
	const store = await open();
	expect([says(store), says(store, 'road')]).toEqual([UNSURE, 'Private']);
});

it('keeps such a change until the server says which playlists the one who is signed in has', async () => {
	api = 'down';
	await unanswered();
	api = 'new';
	vi.stubGlobal('fetch', async (...ask: Parameters<typeof server>) => ask[0].endsWith('/me/playlists') ? Response.json({}, { status: 503 }) : server(...ask));
	await openElsewhere();
	expect((await import('./cache.js')).ownerInDoubt()).toBe(true);
	vi.stubGlobal('fetch', server);
	const store = await open(tab);
	expect([says(store), says(store, 'road')]).toEqual([UNSURE, 'Private']);
});

it('keeps a change to a new playlist that another tab stores while the list that decides on such a change is on its way', async () => {
	api = 'down';
	await unanswered();
	api = 'new';
	const list = Promise.withResolvers<void>();
	held = list.promise;
	const page = openElsewhere();
	await vi.waitFor(() => expect(held).toBeUndefined());
	rows.push({ id: 'made', owner: 'A', is_public: false });
	left('made', signIn.name);
	list.resolve();
	await page;
	const store = await open();
	expect([says(store), says(store, 'made'), says(store, 'road')]).toEqual([UNSURE, UNSURE, 'Private']);
});

it.each([[PLAYLIST_ACCESS_KEY, 'new'], [LIBRARY_OWNER_KEY, 'new'], [LIBRARY_OWNER_KEY, 'down']] as const)('stores both changes of a tab once the browser takes %s again, when the session route is %s', async (key, route) => {
	api = route;
	if (key === PLAYLIST_ACCESS_KEY) await openNamed();
	else local.removeItem(key);
	const store = key === PLAYLIST_ACCESS_KEY ? await open(tab) : await open();
	refused = key;
	await store.update('mix', { is_public: true });
	expect(says(store)).toBe(UNSURE);
	refused = undefined;
	await store.update('road', { is_public: true });
	const next = await open();
	expect([says(next), says(next, 'road')]).toEqual([UNSURE, UNSURE]);
});

it.each(['mix', 'road'])('keeps the earlier change stored when the storage has no room for the next one, to %s', async (id) => {
	const store = await unanswered();
	most = size(local);
	await store.update(id, { is_public: id === 'road' });
	expect([says(store), says(store, id)]).toEqual([UNSURE, UNSURE]);
	most = Infinity;
	expect(says(await open())).toBe(UNSURE);
});

it('still knows of a change that the browser had no room for after another tab stored one', async () => {
	await openNamed();
	const store = await open(tab);
	refused = PLAYLIST_ACCESS_KEY;
	await store.update('mix', { is_public: true });
	refused = undefined;
	left('road', signIn.name);
	tell();
	await store.read('mix');
	expect([says(store), says(store, 'road')]).toEqual([UNSURE, UNSURE]);
});

it('finds out on Home whose a change is that was made while the server could name nobody', async () => {
	local.setItem(AUTH_GENERATION_KEY, crypto.randomUUID());
	api = 'down';
	await unanswered();
	[signIn, api] = [named('B'), 'new'];
	vi.resetModules();
	vi.stubGlobal('sessionStorage', Object.assign(window, { sessionStorage: (tab = storage()) }).sessionStorage);
	const { createLibraryRefresher } = await import('./refresh.js');
	const home = createLibraryRefresher({ sessionStorage: () => tab, invalidateLibraryCache });
	await home.refresh(async () => Response.json({ items: [] }, { headers: { [SESSION_BINDING_HEADER]: signIn.name } }));
	home.dispose();
	await vi.waitFor(() => expect(stored()).not.toMatch(/mix/));
});

it('stores nothing of a late answer after a 401 has ended the sign-in', async () => {
	const store = await unanswered();
	lost = false;
	const made = store.update('road', { is_public: true });
	await vi.waitFor(() => expect(late).toHaveLength(2));
	await invalidateLibraryCache(401);
	late[1]!();
	await made;
	expect(stored()).not.toMatch(/mix|road/);
});

/** A leaves `count` old playlists in this tab, each so long that it needs an upload of its own, and the server would take them. */
const LONG = Array.from({ length: 3000 }, (_, at) => track('a').replace(/^.{8}/, at.toString(16).padStart(8, '0')));
async function leaves(count: number) {
	await openNamed();
	const lists = Array.from({ length: count }, (_, at) => ({ ...OLD, id: `old-${at}`, title: `Old ${at} of A`, trackIds: count > 1 ? LONG : OLD.trackIds }));
	local.setItem(`${LIBRARY_SAVED_KEY}.${tab.getItem(LIBRARY_AUTH_CONTEXT_KEY)}`, JSON.stringify(lists));
	return lists.map(({ id }) => ({ of: 'A', local_id: id, track_mbids: count > 1 ? LONG : SENT.track_mbids }));
}
/** The cookie changes when upload `at` is on its way, and with `back` it is the one from before again when the answer leaves. */
function cookieAt(at: number, of: Member, back = false) {
	let uploads = 0;
	arrives = (request) => {
		if (!request.endsWith('/import') || ++uploads !== at) return;
		const before = signIn;
		signIn = named(of);
		return () => { if (back) signIn = before; };
	};
}

it.each([[1, 1], [3, 1], [3, 2], [3, 3]].flatMap(([count, at]) => ['a sign-in', 'a sign-in whose own page is gone', 'a sign-out and a sign-in'].map((after) => ({ count: count!, at: at!, after }))))(
	'keeps $count old playlists of A from B when the cookie of B arrives with upload $at, and imports each once when A is back after $after', async ({ count, at, after }) => {
		const all = await leaves(count);
		cookieAt(at, 'B');
		await open(tab);
		await vi.waitFor(() => expect(answers.at(-1)).toBe('B 412'));
		expect(kept).toEqual(all.slice(0, at - 1));
		for (const session of [tab, undefined, undefined]) {
			const store = await open(session);
			expect(await offered()).toEqual([]);
			expect(store.playlists.map(({ id }) => id)).toEqual(['theirs']);
		}
		expect(answers).toHaveLength(at);
		if (after === 'a sign-out and a sign-in') await invalidateLibraryCache();
		await signsIn('A', after !== 'a sign-in whose own page is gone');
		await open();
		await vi.waitFor(() => expect(stored()).not.toMatch(/of A/));
		expect(kept).toEqual(all);
		expect(sent.filter(({ by }) => by === 'B')).toEqual([]);
		await open();
		expect(await offered()).toEqual([]);
		expect(sent).toHaveLength(count);
	});

it.each([[1, 1], [3, 2]])('imports each of %i old playlists once when the cookie of B is there only for upload %i', async (count, at) => {
	const all = await leaves(count);
	cookieAt(at, 'B', true);
	await open(tab);
	await vi.waitFor(() => expect(answers.at(-1)).toBe('B 412'));
	await offered();
	expect(kept).toEqual(all.slice(0, at - 1));
	await open(tab);
	await vi.waitFor(() => expect(stored()).not.toMatch(/of A/));
	expect(kept).toEqual(all);
	expect(sent).toHaveLength(count);
});

it.each(['another page signs B in', 'this tab is closed', 'the cookie of B comes with it and the answer is lost'])('keeps the old playlists of A for A alone when %s while one is on its way and B is next', async (what) => {
	const all = await leaves(3);
	let uploads = 0;
	vi.stubGlobal('fetch', async (...ask: Parameters<typeof server>) => {
		if (!ask[0].endsWith('/import') || ++uploads !== 2) return server(...ask);
		if (what.startsWith('the cookie')) onlyCookie();
		else await signsIn('B', false);
		const reply = await server(...ask);
		if (what === 'this tab is closed') return new Promise<Response>(() => {});
		if (what.startsWith('the cookie')) throw new TypeError('Failed to fetch');
		return reply;
	});
	await open(tab);
	await vi.waitFor(() => expect(answers).toHaveLength(2));
	await offered();
	vi.stubGlobal('fetch', server);
	for (let visit = 0; visit < 2; visit++) {
		const store = await open();
		expect([store.playlists.map(({ id }) => id), await offered()]).toEqual([['theirs'], []]);
	}
	expect(kept.map(({ of }) => of)).not.toContain('B');
	await signsIn('A');
	await open();
	await vi.waitFor(() => expect(stored()).not.toMatch(/of A/));
	expect(kept).toEqual(all);
});

it('imports an old playlist once when A signs in again while it is on its way', async () => {
	const all = await leaves(1);
	cookieAt(1, 'A');
	await open(tab);
	await vi.waitFor(() => expect(answers).toEqual(['A 412']));
	await open();
	await vi.waitFor(() => expect(stored()).not.toMatch(/of A/));
	expect(kept).toEqual(all);
});

it.each(['refuses it because the cookie of B is there', 'does not get it', 'does not take it'])('leaves an old playlist where the version before finds it too when the server %s', async (what) => {
	await leaves(1);
	const before = JSON.parse(local.getItem(`${LIBRARY_SAVED_KEY}.${tab.getItem(LIBRARY_AUTH_CONTEXT_KEY)}`)!)[0];
	if (what.startsWith('refuses')) cookieAt(1, 'B', true);
	else if (what === 'does not take it') takes = false;
	else arrives = (request) => { if (request.endsWith('/import')) throw new TypeError(`Failed to fetch ${answers.push('lost')}`); };
	await open(tab);
	await vi.waitFor(() => expect(answers).toHaveLength(1));
	await offered();
	// What it reads of a playlist, and it reads only those of this kind.
	const { kind, id, title, trackIds } = before;
	expect(JSON.parse(local.getItem(`${LIBRARY_SAVED_KEY}.${tab.getItem(LIBRARY_AUTH_CONTEXT_KEY)}`)!)).toEqual([expect.objectContaining({ kind, id, title, trackIds })]);
});

it.each(['is refused because of the cookie of B', 'is lost'])('keeps an old playlist that %s through a sign-in of B only if someone else can have been signed in, and none that was not on its way', async (what) => {
	await leaves(1);
	local.setItem(`${LIBRARY_SAVED_KEY}.closed`, JSON.stringify([{ ...OLD, title: 'Closed of A', signIn: signIn.name }]));
	if (what !== 'is lost') cookieAt(1, 'B', true);
	else arrives = (request) => { if (request.endsWith('/import')) throw new TypeError(`Failed to fetch ${answers.push('lost')}`); };
	await open(tab);
	await vi.waitFor(() => expect(answers).toHaveLength(1));
	await offered();
	await signsIn('B');
	await open();
	await offered();
	if (what === 'is lost') expect(stored()).not.toMatch(/of A/);
	else expect([stored(), stored()]).toEqual([expect.stringMatching(/Old 0 of A/), expect.not.stringMatching(/Closed of A/)]);
});

it('leaves nothing of a refused playlist when its own member signs out', async () => {
	await leaves(1);
	cookieAt(1, 'B', true);
	await open(tab);
	await vi.waitFor(() => expect(answers).toEqual(['B 412']));
	await openNamed();
	takes = false;
	await invalidateLibraryCache();
	expect(stored()).not.toMatch(/of A/);
});

it.each(['A', 'B'] as const)('keeps an old playlist out of sight while the API is one from before, and lets the next one decide when %s signs in', async (who) => {
	const all = await leaves(1);
	api = 'today';
	await open(tab);
	await vi.waitFor(() => expect(answers).toEqual(['A 422']));
	await signsIn(who);
	for (let visit = 0; visit < 2; visit++) {
		await open();
		expect(await offered()).toEqual([]);
	}
	expect(stored()).toMatch(/Old 0 of A/);
	api = 'new';
	await open();
	await vi.waitFor(() => expect(stored()).not.toMatch(/of A/));
	expect(kept).toEqual(who === 'A' ? all : []);
});

const onServer = (of: Member) => ({ of, row: { kind: 'playlist', id: track(of.toLowerCase()), title: `Server copy of ${of}`, subtitle: 'Playlist', art_path: null, saved_at: 1, pinned_at: null, track_ids: OLD.trackIds } });
const markers = () => Object.keys(tab).filter((key) => key.includes('imported'));

it.each(['the cookie of A is back before the answer', 'the cookie of B stays', 'nobody is named after it'])(
	'takes no old playlist from the saved library of B in a tab of A when %s', async (then) => {
		library = [onServer('B')];
		await openNamed();
		await offered();
		tab.removeItem(markers()[0]!);
		const own = signIn;
		let reads = 0;
		arrives = (request) => {
			if (request !== 'GET /v1/me/library' || reads++) return;
			signIn = named('B');
			return () => {
				if (then === 'the cookie of A is back before the answer') signIn = own;
				if (then === 'nobody is named after it') api = 'down';
			};
		};
		await open(tab);
		await offered();
		expect(reads).toBeGreaterThan(0);
		if (then === 'the cookie of B stays') expect(sent.filter(({ by }) => by === 'A')).toEqual([]);
		else expect([stored(), markers()]).toEqual([expect.not.stringMatching(/of B/), []]);
		arrives = undefined;
		api = 'new';
		if (then !== 'the cookie of A is back before the answer') await signsIn('A');
		for (const session of [tab, undefined]) {
			await open(session);
			await offered();
		}
		expect(sent.filter(({ by }) => by === 'A')).toEqual([]);
		expect(stored()).not.toMatch(/of B/);
	});

it('imports the old playlist that the saved library of A has, once the API says that it is of A', async () => {
	library = [onServer('A')];
	api = 'today';
	await openNamed();
	await open(tab);
	await shown();
	expect(await offered()).toEqual([]);
	expect([sent, stored()]).toEqual([[], expect.not.stringContaining('Server copy')]);
	api = 'new';
	await openNamed();
	await open(tab);
	await vi.waitFor(() => expect(kept).toEqual([{ of: 'A', local_id: track('a'), track_mbids: SENT.track_mbids }]));
});

const item = (kind: 'album' | 'artist', of: Member, n = 1) => ({ kind, id: `${String(n).repeat(8)}-0000-4000-8000-00000000000${of.toLowerCase()}`, title: `${kind} of ${of}` });
const both = (of: Member) => [item('album', of), item('artist', of)];
const has = (of: Member) => library.filter((entry) => entry.of === of).map(({ row }) => (row as SavedRow).title + ((row as SavedRow).pinned_at ? ' pinned' : ''));
const row = (of: Member, { kind, id, title }: { kind: string; id: string; title: string }) => ({ of, row: { kind, id, title, subtitle: '', art_path: null, saved_at: 1, pinned_at: null } });
/** What this tab shows, once it had the time to load. */
async function shown() {
	const { saved } = await import('./saved.svelte.js');
	await saved.settled();
	await new Promise((resolve) => setTimeout(resolve));
	return saved.items.map(({ title }) => title).toSorted();
}
/** The next request to `path` gets the cookie of B, and with `back` that of A is there again when the answer leaves. */
function cookieWith(path: string, back: boolean) {
	const own = signIn;
	arrives = (request) => {
		if (!request.endsWith(path)) return;
		arrives = undefined;
		signIn = named('B');
		return () => { if (back) signIn = own; };
	};
}

it.each([true, false])('stores no album or artist of A for B when the cookie of B arrives with their import, and it is gone after it: %s', async (back) => {
	await openNamed();
	await offered();
	tab.removeItem(markers()[0]!);
	local.setItem(`${LIBRARY_SAVED_KEY}.${tab.getItem(LIBRARY_AUTH_CONTEXT_KEY)}`, JSON.stringify(both('A').map((entry) => ({ ...entry, subtitle: '', artPath: null, savedAt: 1 }))));
	cookieWith('/import', back);
	await open(tab);
	expect(await shown()).toEqual(back ? ['album of A', 'artist of A'] : []);
	expect([answers, library, markers()]).toEqual([['B 412'], [], back ? [] : [expect.any(String)]]);
	if (!back) return expect(stored()).not.toMatch(/of A/);
	await open(tab);
	await vi.waitFor(() => expect(has('A')).toEqual(['album of A', 'artist of A']));
	await open(tab);
	await shown();
	expect(answers).toEqual(['B 412', 'A 200']);
});

it.each([true, false])('shows and stores no album or artist of B in a tab of A when the cookie of B arrives with the list, and it is gone after it: %s', async (back) => {
	library = both('B').map((entry) => row('B', entry));
	await openNamed();
	library.push(...both('A').map((entry) => row('A', entry)));
	const seen = new Set<string>(), before = tab.getItem(LIBRARY_AUTH_CONTEXT_KEY);
	cookieWith('/library', back);
	await open(tab);
	for (const title of await shown()) seen.add(title);
	if (back) expect([[...seen], stored()]).toEqual([[], expect.not.stringMatching(/of B/)]);
	else expect([tab.getItem(LIBRARY_AUTH_CONTEXT_KEY) === before, stored()]).toEqual([false, expect.not.stringMatching(/of A/)]);
	await open(tab);
	expect(await shown()).toEqual(back ? ['album of A', 'artist of A'] : ['album of B', 'artist of B']);
	expect([has('A'), has('B')]).toEqual([['album of A', 'artist of A'], ['album of B', 'artist of B']]);
});

it.each(['album', 'artist'] as const)('changes no %s of B when A saves, pins or removes it with the cookie of B', async (kind) => {
	const mine = item(kind, 'A'), other = item(kind, 'A', 2);
	await openNamed();
	for (const [does, before] of [['toggle', []], ['pin', [mine]], ['remove', [mine]]] as const) {
		library = [...before.map((entry) => row('A', entry)), ...[mine, other].map((entry) => row('B', { ...entry, title: 'theirs' }))];
		answers = [];
		await signsIn('A');
		await openNamed();
		await open(tab);
		await shown();
		const { saved } = await import('./saved.svelte.js'), kept = structuredClone(library);
		onlyCookie();
		if (does === 'toggle') saved.toggle({ ...mine, subtitle: '', artPath: null });
		else if (does === 'pin') saved.pin(kind, mine.id, true);
		else saved.remove(kind, mine.id);
		await vi.waitFor(() => expect(answers, does).toEqual(['B 412']));
		await vi.waitFor(async () => expect(await shown()).toEqual(['theirs', 'theirs']));
		expect([library, stored()], does).toEqual([kept, expect.not.stringMatching(/of A/)]);
	}
});

it('saves no album of A for B when B signs in just before it is sent', async () => {
	await openNamed();
	await open(tab);
	await shown();
	const { saved } = await import('./saved.svelte.js');
	let comes: Promise<void> | undefined;
	vi.stubGlobal('caches', { keys: async () => { await (comes ??= signsIn('B', false)); return []; } });
	saved.toggle({ ...item('album', 'A'), subtitle: '', artPath: null });
	await vi.waitFor(() => expect(answers).toHaveLength(1));
	expect([answers, library]).toEqual([['B 412'], []]);
});

it('saves, pins and removes an album while the API is one from before', async () => {
	api = 'today';
	await openNamed();
	await shown();
	const { saved } = await import('./saved.svelte.js'), album = item('album', 'A');
	saved.toggle({ ...album, subtitle: '', artPath: null });
	saved.pin('album', album.id, true);
	await vi.waitFor(() => expect(has('A')).toEqual(['album of A pinned']));
	saved.remove('album', album.id);
	await vi.waitFor(() => expect(has('A')).toEqual([]));
});
