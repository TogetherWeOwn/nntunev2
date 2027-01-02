import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { AUTH_GENERATION_KEY, AUTH_LOCK, PENDING_PREFIX, SESSION_BINDING_HEADER } from '../auth-fence.js';

vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: 'https://api.example.test' }));

type Who = 'A' | 'B';
type Rows = { hidden: string[]; taste: string[]; mono: boolean };
const signInOf = (who: Who) => `${who.repeat(42)}A`;
const SONG = 'aaaaaaaa-0000-4000-8000-000000000001', ARTIST = 'bbbbbbbb-0000-4000-8000-000000000001';

/** The server: whose cookie the browser has, and what is stored for each listener. `api` is `before` for one that knows no names. */
let cookie: Who, rows: Record<Who, Rows>, api: 'now' | 'before', down: boolean | ((path: string) => boolean), said: string[], cached: Set<string>;
/** Holds back the answer to a read. */
let read: ((path: string) => Promise<void> | void) | undefined;

async function server(url: string, { method = 'GET', headers, body }: RequestInit = {}): Promise<Response> {
	const path = url.replace('https://api.example.test/v1/me/', '');
	if (method === 'GET') {
		const asker = cookie;
		await read?.(path);
		if (typeof down === 'function' ? down(path) : down) return Response.json({}, { status: 503 });
		// The browser puts the cookie on a request when it leaves. An API from before names a sign-in only for likes.
		if (path === 'likes/session') return Response.json({ session_binding: signInOf(asker) });
		const own = rows[asker], name = api === 'now' && { session_binding: signInOf(asker) };
		if (path === 'settings') return Response.json({ show_unavailable: true, mono_audio: own.mono, ...name });
		if (path === 'taste-exclusions') return Response.json({ items: own.taste.map((target_id) => ({ kind: 'track', target_id, created_at: 1 })), ...name });
		const of = (kind: string) => own.hidden.filter((entry) => entry.startsWith(kind)).map((entry) => ({ id: entry.split('/')[1], title: 'Song', artist: 'Band', name: 'Band' }));
		return Response.json({ tracks: of('tracks'), artists: of('artists'), ...name });
	}
	if (api === 'now' && new Headers(headers).get(SESSION_BINDING_HEADER) !== signInOf(cookie)) return Response.json({ error: 'session binding mismatch' }, { status: 412 });
	const own = rows[cookie], sent = body ? JSON.parse(body as string) : {};
	const put = (list: string[], entry: string) => method === 'PUT' ? [...new Set([...list, entry])] : list.filter((one) => one !== entry);
	if (path === 'settings') own.mono = sent.mono_audio;
	else if (path === 'taste-exclusions') own.taste = put(own.taste, sent.target_id);
	else own.hidden = put(own.hidden, path.replace('hidden/', ''));
	return Response.json({ show_unavailable: true });
}

const generation = () => window.localStorage.getItem(AUTH_GENERATION_KEY);
beforeEach(async () => {
	vi.resetModules();
	cookie = 'A', api = 'now', down = false, read = undefined, said = [], cached = new Set();
	rows = { A: { hidden: [], taste: [], mono: false }, B: { hidden: [], taste: [], mono: false } };
	const kept: Record<string, string> = {};
	vi.stubGlobal('window', Object.assign(new EventTarget(), { localStorage: Object.assign(Object.create({
		getItem: (key: string) => kept[key] ?? null, setItem: (key: string, value: string) => void (kept[key] = value), removeItem: (key: string) => void delete kept[key]
	})) }));
	vi.stubGlobal('caches', { keys: async () => [...cached], open: async (name: string) => void cached.add(name), delete: async (name: string) => cached.delete(name) });
	vi.stubGlobal('fetch', vi.fn(server));
	(await import('../shell/toasts.js')).onToasts((toasts) => { said = toasts.map(({ message }) => message); });
});
afterEach(() => vi.unstubAllGlobals());

/** Every choice, as a page shows it and changes it. */
const choices = {
	'a hidden song': async () => {
		const { hidden } = await import('./hidden.svelte.js');
		return { store: hidden, press: (on: boolean) => on ? hidden.hideTrack(SONG as never, 'Song', 'Band') : hidden.unhideTrack(SONG as never), shows: () => hidden.isTrackHidden({ recordingMbid: SONG as never }), kept: { hidden: [`tracks/${SONG}`] }, says: [], unnamed: 'reload' };
	},
	'a blocked artist': async () => {
		const { hidden } = await import('./hidden.svelte.js');
		return { store: hidden, press: (on: boolean) => on ? hidden.hideArtist(ARTIST, 'Band') : hidden.unhideArtist(ARTIST), shows: () => hidden.isArtistHidden({ artistMbid: ARTIST }), kept: { hidden: [`artists/${ARTIST}`] }, says: [], unnamed: 'reload' };
	},
	'a song left out of the taste profile': async () => {
		const { tasteExclusions } = await import('./taste-exclusions.svelte.js');
		return { store: tasteExclusions, press: (on: boolean) => tasteExclusions.set('track', 't1', on), shows: () => tasteExclusions.has('track', 't1'), kept: { taste: ['t1'] }, says: ['We couldn’t update your taste profile. Try again.'], unnamed: false };
	},
	'an account setting': async () => {
		const { memberSettings } = await import('./member-settings.svelte.js');
		return { store: memberSettings, press: (on: boolean) => memberSettings.update({ mono_audio: on }).then(() => true, () => false), shows: () => memberSettings.value.mono_audio, kept: { mono: true }, says: [], unnamed: false };
	}
};
/** The browser has checked whose the library data in it is, and nobody has signed in since. */
const libraryChecked = (who: Who) => {
	window.localStorage.setItem(AUTH_GENERATION_KEY, 'checked');
	window.localStorage.setItem('nntune.library.owner.v1', `checked ${signInOf(who)}`);
};
const none = (): Rows => ({ hidden: [], taste: [], mono: false });

/** A store that still loads when a test ends would ask again in the middle of a later one. */
afterEach(async () => {
	down = false, read = undefined;
	vi.mocked(fetch).mockImplementation((url, init) => server(String(url), init));
	const stores = await Promise.all(Object.values(choices).map(async (open) => (await open()).store));
	for (const store of stores) await store.load();
	await vi.waitFor(() => expect(stores.map(({ loaded }) => loaded)).not.toContain(false), 3_000);
});

describe.each(Object.entries(choices))('%s', (_, open) => {
	it.each([[true, 'made'], [false, 'taken back']])('of a page that never heard of a switch is not stored for the next listener, whose own is (%s: %s)', async (on) => {
		const { store, press, shows, kept, says } = await open();
		// Whatever the press asks for, it would change something for the next listener.
		const begin = on ? none() : { ...none(), ...kept };
		rows = { A: structuredClone(begin), B: structuredClone(begin) };
		await store.load();
		const before = generation();
		cookie = 'B';
		expect(await press(on)).toBe(false);
		expect(rows).toEqual({ A: begin, B: begin });
		expect(said).toEqual(says);
		// The other tabs of this browser hear of it, and this page loads for the next listener by itself.
		expect(generation()).not.toBe(before);
		await vi.waitFor(() => expect(store.loaded).toBe(true));
		expect(shows()).toBe(!on);
		expect(await press(on)).toBe(true);
		expect(rows).toEqual({ A: begin, B: on ? { ...none(), ...kept } : none() });
	});

	it('is stored without a name by an API from before the names, as after a rollback', async () => {
		api = 'before';
		const { store, press, kept } = await open();
		await store.load();
		expect(await press(true)).toBe(true);
		expect(rows).toEqual({ A: { ...none(), ...kept }, B: none() });
	});

	it('is not stored while no answer has named the sign-in, and nobody is taken for a new listener because of it', async () => {
		down = true;
		const { store, press, kept, unnamed } = await open();
		await store.load();
		const before = generation();
		expect(await press(true)).toBe(unnamed);
		expect(rows).toEqual({ A: none(), B: none() });
		expect(generation()).toBe(before);
		down = false;
		await store.load();
		expect(await press(true)).toBe(true);
		expect(rows).toEqual({ A: { ...none(), ...kept }, B: none() });
	});

	it('is not stored for someone whose cookie came after every read had failed, also once another answer has named them', async () => {
		down = true;
		const all = await Promise.all(Object.values(choices).map((one) => one()));
		for (const { store } of all) await store.load();
		const { store, press, unnamed } = await open(), other = all.find((one) => one.store !== store)!.store;
		down = false;
		cookie = 'B';
		await other.load();
		expect(other.loaded).toBe(true);
		expect(await press(true)).toBe(unnamed);
		expect(rows).toEqual({ A: none(), B: none() });
	});

	it('of a page from the time of an API before the names is not stored for someone who came since, and works again by itself', async () => {
		api = 'before';
		const { store, press, shows, kept, unnamed } = await open();
		await store.load();
		api = 'now';
		cookie = 'B';
		const other = (await (store === (await choices['a hidden song']()).store ? choices['an account setting'] : choices['a hidden song'])()).store;
		await other.load();
		expect(await press(true)).toBe(unnamed);
		expect(rows).toEqual({ A: none(), B: none() });
		await vi.waitFor(() => expect(store.loaded).toBe(true));
		expect(shows()).toBe(false);
		expect(await press(true)).toBe(true);
		expect(rows).toEqual({ A: none(), B: { ...none(), ...kept } });
	});

	it.each<Who>(['A', 'B'])('is stored for the listener whom the library was last checked for, and for nobody else, while no read has worked (cookie of %s)', async (who) => {
		libraryChecked('A');
		down = true;
		const { store, press, shows, kept } = await open();
		await store.load();
		down = false;
		cookie = who;
		expect(await press(true)).toBe(who === 'A');
		expect(rows).toEqual({ A: who === 'A' ? { ...none(), ...kept } : none(), B: none() });
		expect(generation() === 'checked').toBe(who === 'A');
		if (who === 'A') return expect(shows()).toBe(true);
		await vi.waitFor(() => expect(store.loaded).toBe(true));
		expect(await press(true)).toBe(true);
		expect(rows).toEqual({ A: none(), B: { ...none(), ...kept } });
	});

	it('of someone else than the library was checked for is noticed by the first read that works', async () => {
		libraryChecked('A');
		down = true;
		const { store } = await open();
		await store.load();
		down = false;
		cookie = 'B';
		await store.load();
		expect(generation()).not.toBe('checked');
	});
});

it.each([1, 2, 3, 4, 5, 6])('a press that waits for the first list does not take the name that another answer gave meanwhile (slow look at the caches: %s)', async (slow) => {
	const song = await choices['a hidden song'](), taste = await choices['a song left out of the taste profile']();
	const ofA = await server('https://api.example.test/v1/me/hidden'), list = Promise.withResolvers<Response>();
	vi.mocked(fetch).mockImplementationOnce(() => list.promise);
	void song.store.load();
	await vi.waitFor(() => expect(fetch).toHaveBeenCalled());
	const done = song.press(true);
	cookie = 'B';
	await taste.store.load();
	expect(taste.store.loaded).toBe(true);
	// The page ends the session and sends the press at the same time, and each looks at the caches first. Either can be the faster one.
	let looks = 0;
	vi.stubGlobal('caches', { keys: () => new Promise((resolve) => setTimeout(resolve, ++looks === slow ? 100 : 0, [])) });
	list.resolve(ofA);
	expect(await done).not.toBe(true);
	expect(rows).toEqual({ A: none(), B: none() });
});

it('a press during a second try of the list is not stored for someone who came since the first', async () => {
	const { store, press, kept } = await choices['a hidden song']();
	down = true;
	await store.load();
	down = false;
	cookie = 'B';
	const answer = Promise.withResolvers<void>();
	read = () => answer.promise;
	vi.mocked(fetch).mockClear();
	const loads = store.load();
	await vi.waitFor(() => expect(fetch).toHaveBeenCalled());
	const done = press(true);
	answer.resolve();
	expect(await done).toBe('reload');
	await loads;
	expect(rows).toEqual({ A: none(), B: none() });
	await vi.waitFor(() => expect(store.loaded).toBe(true));
	expect(await press(true)).toBe(true);
	expect(rows).toEqual({ A: none(), B: { ...none(), ...kept } });
});

it('a page that is busy when it hears of another sign-in still loads for that one', async () => {
	const { store, press, shows, kept } = await choices['a hidden song']();
	rows.B = { ...none(), ...kept };
	await store.load();
	const before = generation();
	cookie = 'B';
	vi.mocked(fetch).mockImplementationOnce(async (url, init) => {
		// Another tab holds the lock at the moment of the refusal.
		await new Promise<void>((granted) => void navigator.locks.request(AUTH_LOCK, () => {
			granted();
			return new Promise((resolve) => setTimeout(resolve, 30));
		}));
		return server(String(url), init);
	});
	expect(await press(true)).toBe(false);
	expect(generation()).not.toBe(before);
	await vi.waitFor(() => expect(store.loaded).toBe(true));
	expect(shows()).toBe(true);
});

it('storage that takes no writes does not make the page start over again and again', async () => {
	libraryChecked('A');
	cookie = 'B';
	Object.defineProperty(window.localStorage, 'setItem', { value: () => { throw new Error('full'); } });
	const { store, press, kept } = await choices['a hidden song']();
	await store.load();
	await vi.waitFor(() => expect(store.loaded).toBe(true));
	expect(reads()).toBe(2);
	expect(vi.mocked(fetch).mock.calls.filter(([url]) => String(url).endsWith('likes/session'))).toHaveLength(1);
	expect(await press(true)).toBe(true);
	expect(rows).toEqual({ A: none(), B: { ...none(), ...kept } });
});

describe.each(['now', 'before'] as const)('a song that was hidden and is shown again (API: %s)', (version) => {
	const began = async () => {
		api = version;
		if (api === 'now') libraryChecked('A');
		const song = await choices['a hidden song']();
		rows.A.hidden = song.kept.hidden;
		return song;
	};

	it('stays shown after two quick presses while the list had failed, also once it comes', async () => {
		const { store, press, shows } = await began();
		down = true;
		await store.load();
		down = false;
		expect(await Promise.all([press(true), press(false)])).toEqual([true, true]);
		expect(rows.A.hidden).toEqual([]);
		expect(shows()).toBe(false);
		await store.load();
		expect(shows()).toBe(false);
	});

	it.each(['before', 'after'])('stays shown when a list from before the press comes %s it is stored', async (when) => {
		const { store, press, shows } = await began();
		const old = await server('https://api.example.test/v1/me/hidden'), list = Promise.withResolvers<Response>();
		vi.mocked(fetch).mockImplementationOnce(() => list.promise);
		const loads = store.load();
		await vi.waitFor(() => expect(fetch).toHaveBeenCalled());
		const done = press(false);
		// An API from before the names leaves the press to wait for this answer.
		if (when === 'before' || api === 'before') list.resolve(old);
		expect(await done).toBe(true);
		list.resolve(old);
		await loads;
		expect(store.loaded).toBe(true);
		expect(rows.A.hidden).toEqual([]);
		expect(shows()).toBe(false);
	});
});

it('two presses that both fail leave the song as it was', async () => {
	const { store, press, shows } = await choices['a hidden song']();
	await store.load();
	vi.mocked(fetch).mockImplementation(async () => Response.json({}, { status: 503 }));
	expect(await Promise.all([press(true), press(false)])).toEqual([false, false]);
	expect(shows()).toBe(false);
});

it('a song hidden before the list has come waits for it, and is stored for the listener who pressed', async () => {
	const { store, press, shows, kept } = await choices['a hidden song']();
	const answer = Promise.withResolvers<void>();
	read = () => answer.promise;
	const loads = store.load();
	await vi.waitFor(() => expect(fetch).toHaveBeenCalled());
	const done = press(true);
	expect(shows()).toBe(true);
	await new Promise((resolve) => setTimeout(resolve));
	expect(rows.A).toEqual(none());
	answer.resolve();
	expect(await done).toBe(true);
	await loads;
	expect(store.loaded).toBe(true);
	expect(shows()).toBe(true);
	expect(rows).toEqual({ A: { ...none(), ...kept }, B: none() });
});

it('an answer for someone else than the answers before it is dropped, and everything loads for that one', async () => {
	rows.A = { hidden: [`tracks/${SONG}`], taste: [], mono: true };
	rows.B = { hidden: [], taste: ['t1'], mono: false };
	const [song, taste, setting] = [await choices['a hidden song'](), await choices['a song left out of the taste profile'](), await choices['an account setting']()];
	await Promise.all([song.store.load(), setting.store.load()]);
	expect([song.shows(), setting.shows()]).toEqual([true, true]);
	const before = generation();
	cookie = 'B';
	await taste.store.load();
	expect(generation()).not.toBe(before);
	await vi.waitFor(() => expect([song.store.loaded, taste.store.loaded, setting.store.loaded]).toEqual([true, true, true]));
	expect([song.shows(), taste.shows(), setting.shows()]).toEqual([false, true, false]);
	expect(await song.press(true)).toBe(true);
	expect(rows.B.hidden).toEqual([`tracks/${SONG}`]);
});

/** Another part of the page, such as the likes, asks whose it is. */
async function askLikes() {
	const [{ readSessionBinding }, { captureAuthFence }] = [await import('../library/session-verification.js'), await import('../auth-fence.js')];
	const owner = (await captureAuthFence())!;
	return readSessionBinding(owner.signal, owner);
}
const reads = () => vi.mocked(fetch).mock.calls.filter(([url, init]) => init?.method === 'GET' && !String(url).endsWith('likes/session')).length;

describe('a Hide on a page that has loaded none of the three', () => {
	const failing = (path: string) => path !== 'likes/session';

	it('is not stored for the next listener when the likes said whose the page is', async () => {
		down = failing;
		const { store, press, shows } = await choices['a hidden song']();
		await askLikes();
		await store.load();
		down = false;
		const before = generation();
		cookie = 'B';
		expect(await press(true)).toBe(false);
		expect(rows).toEqual({ A: none(), B: none() });
		expect(generation()).not.toBe(before);
		await vi.waitFor(() => expect(store.loaded).toBe(true));
		expect(shows()).toBe(false);
		expect(await press(true)).toBe(true);
		expect(rows).toEqual({ A: none(), B: { ...none(), hidden: [`tracks/${SONG}`] } });
	});

	it('is not stored for the next listener when only the list was asked for and failed', async () => {
		down = failing;
		const { store, press } = await choices['a hidden song']();
		await store.load();
		await vi.waitFor(() => expect(fetch).toHaveBeenCalledTimes(2));
		down = false;
		cookie = 'B';
		expect(await press(true)).toBe(false);
		expect(rows).toEqual({ A: none(), B: none() });
	});

	it('is not stored for the next listener when nothing has said whose the page is', async () => {
		down = true;
		const { store, press } = await choices['a hidden song']();
		await store.load();
		await vi.waitFor(() => expect(fetch).toHaveBeenCalledTimes(2));
		down = false;
		cookie = 'B';
		expect(await press(true)).toBe('reload');
		expect(rows).toEqual({ A: none(), B: none() });
		// The list of the next listener is there now, and so the next press is theirs.
		await vi.waitFor(() => expect(store.loaded).toBe(true));
		expect(await press(true)).toBe(true);
		expect(rows).toEqual({ A: none(), B: { ...none(), hidden: [`tracks/${SONG}`] } });
	});

	it('is not stored for the next listener while the list asked for by the earlier one is still on its way', async () => {
		const answer = Promise.withResolvers<void>();
		read = () => answer.promise;
		const { store, press } = await choices['a hidden song']();
		void store.load();
		await vi.waitFor(() => expect(fetch).toHaveBeenCalled());
		cookie = 'B';
		const done = press(true);
		answer.resolve();
		expect(await done).toBe(false);
		expect(rows).toEqual({ A: none(), B: none() });
	});

	it.each(['before', 'after'])('believes the first question when pressed %s its answer', async (when) => {
		const likes = Promise.withResolvers<void>();
		read = (path) => path === 'likes/session' ? likes.promise : undefined;
		const { store, press } = await choices['a hidden song']();
		const asked = askLikes();
		await vi.waitFor(() => expect(fetch).toHaveBeenCalled());
		cookie = 'B';
		await store.load();
		const done = when === 'before' ? press(true) : undefined;
		likes.resolve();
		await asked;
		expect(await (done ?? press(true))).toBe(false);
		expect(rows.B).toEqual(none());
	});

	it('is stored once when the list failed once and then loads', async () => {
		down = failing;
		const { store, press, shows } = await choices['a hidden song']();
		await store.load();
		down = false;
		expect(await press(true)).toBe(true);
		expect([store.loaded, shows()]).toEqual([true, true]);
		expect(rows).toEqual({ A: { ...none(), hidden: [`tracks/${SONG}`] }, B: none() });
		expect(vi.mocked(fetch).mock.calls.filter(([, init]) => init?.method === 'PUT')).toHaveLength(1);
		expect(reads()).toBe(2);
	});
});

describe('a page loaded from an API from before the names, once the newer one is back', () => {
	const reload = 'We couldn’t do that. Reload this page and try again.';

	it('says to reload it, for a Hide and for the taste profile', async () => {
		api = 'before';
		const [song, taste] = [await choices['a hidden song'](), await choices['a song left out of the taste profile']()];
		await Promise.all([song.store.load(), taste.store.load()]);
		api = 'now';
		const { hiddenMenuActions } = await import('./hidden.svelte.js');
		hiddenMenuActions({ recordingMbid: SONG as never, title: 'Song', artist: 'Band' })[0]!.run();
		await vi.waitFor(() => expect(said).toEqual([reload]));
		expect(song.shows()).toBe(false);
		expect(await taste.press(true)).toBe(false);
		expect(said).toContain('We couldn’t update your taste profile. Reload this page and try again.');
		expect(rows).toEqual({ A: none(), B: none() });
	});

	it('works on without a reload if the likes said whose it is', async () => {
		api = 'before';
		const { store, press } = await choices['a hidden song']();
		await store.load();
		await askLikes();
		api = 'now';
		expect(await press(true)).toBe(true);
		expect(rows).toEqual({ A: { ...none(), hidden: [`tracks/${SONG}`] }, B: none() });
	});
});

it('stores a Hide pressed before the page holds a session when the library was checked for this listener', async () => {
	libraryChecked('A');
	const { press, kept } = await choices['a hidden song']();
	expect(await press(true)).toBe(true);
	expect(rows).toEqual({ A: { ...none(), ...kept }, B: none() });
});

describe('the next listener’s own menu on a page the earlier one left open', () => {
	it.each(['refused by storage', 'missed'] as const)('stores a Hide on the first press (switch %s)', async (how) => {
		const { store, press } = await choices['a hidden song']();
		await store.load();
		if (how === 'refused by storage') cached.add(`${PENDING_PREFIX}switch-to-b`);
		else window.localStorage.setItem(AUTH_GENERATION_KEY, 'next-generation');
		cookie = 'B';
		const run = (await import('../interactions/opened-by.js')).openedBy();
		let done: Promise<unknown> | undefined;
		expect(await run(() => { done = press(true); })).toBe(true);
		expect(await done).toBe(true);
		expect(rows).toEqual({ A: none(), B: { ...none(), hidden: [`tracks/${SONG}`] } });
	});
});

describe('stale Hide', () => {
	it('rejects an early menu when the cookie changes after session capture but before Hide', async () => {
		const { press } = await choices['a hidden song']();
		const menu = (await import('../interactions/opened-by.js')).openedBy();
		expect(await (await import('../auth-fence.js')).captureAuthFence()).toBeDefined();
		cookie = 'B';
		let done: Promise<unknown> | undefined;
		expect(await menu(() => { done = press(true); })).toBe(true);
		expect([await done, rows]).toEqual(['reload', { A: none(), B: none() }]);
	});

	it.each(['before', 'after'])('rejects likes checked for the next listener %s the first hidden list fails', async (when) => {
		const { store, press } = await choices['a hidden song']();
		expect(await (await import('../auth-fence.js')).captureAuthFence()).toBeDefined();
		const switchAndCheck = async () => {
			cookie = 'B';
			expect(await askLikes()).toBe(signInOf('B'));
		};
		if (when === 'before') await switchAndCheck();
		down = true;
		await store.load();
		expect(reads()).toBe(1);
		expect(store.loaded).toBe(false);
		down = false;
		if (when === 'after') await switchAndCheck();
		expect([await press(true), rows]).toEqual(['reload', { A: none(), B: none() }]);
	});

	it.each(['first press', 'early menu', 'loaded control'])('leaves both lists alone after a switch at the %s', async (when) => {
		const { store, press } = await choices['a hidden song']();
		if (when === 'loaded control') await store.load();
		const menu = when === 'early menu' && (await import('../interactions/opened-by.js')).openedBy();
		let done: Promise<unknown> | undefined;
		if (menu) await menu(() => { done = press(true); });
		else done = press(true);
		cookie = 'B';
		expect(done).toBeDefined();
		const result = await done;
		if (when === 'first press') expect(result).toBe('reload');
		expect(rows).toEqual({ A: none(), B: none() });
	});

	it('leaves both lists alone when the first list fails after the switch', async () => {
		const { store, press } = await choices['a hidden song']();
		const gate = Promise.withResolvers<void>();
		vi.mocked(fetch).mockImplementationOnce(async () => {
			await gate.promise;
			return Response.json({}, { status: 503 });
		});
		const loading = store.load();
		await vi.waitFor(() => expect(fetch).toHaveBeenCalled());
		cookie = 'B';
		gate.resolve();
		await loading;
		await press(true);
		expect(rows).toEqual({ A: none(), B: none() });
	});
});

it('a fallback check clears revoked playback permission for that listener', async () => {
	const { noteProtectedPlayer, protectedPlayerAllowed } = await import('../player/protected/capability.js');
	noteProtectedPlayer(signInOf('A'), true);
	const { store } = await choices['a hidden song']();
	vi.mocked(fetch).mockImplementation((url, init) => String(url).endsWith('likes/session')
		? Promise.resolve(Response.json({ session_binding: signInOf('A'), protected_player: false }))
		: server(String(url), init));
	down = true;
	await store.load();
	await vi.waitFor(() => expect(protectedPlayerAllowed(signInOf('A'))).toBe(false));
});

it('a direct session check identifies a Hide when the pending list fails', async () => {
	const { store, press, kept } = await choices['a hidden song']();
	const { captureAuthFence } = await import('../auth-fence.js');
	const { ApiClient } = await import('../api/client.js');
	const owner = (await captureAuthFence())!;
	await new ApiClient({ baseUrl: 'https://api.example.test', session: { owner } }).readSessionBinding(owner.signal);
	const gate = Promise.withResolvers<void>();
	down = true;
	read = () => gate.promise;
	const loading = store.load();
	await vi.waitFor(() => expect(reads()).toBe(1));
	const done = press(true);
	gate.resolve();
	await loading;
	expect(await done).toBe(true);
	expect(rows).toEqual({ A: { ...none(), ...kept }, B: none() });
});

it('uses a completed likes check for Hide while settings are still loading', async () => {
	const { store, press, kept } = await choices['a hidden song']();
	await askLikes();
	const answer = Promise.withResolvers<void>();
	read = (path) => path === 'settings' ? answer.promise : undefined;
	const loading = (await choices['an account setting']()).store.load();
	try {
		await vi.waitFor(() => expect(reads()).toBe(1));
		await store.load();
		expect(await press(true)).toBe(true);
		expect(rows).toEqual({ A: { ...none(), ...kept }, B: none() });
	} finally {
		answer.resolve();
		await loading;
	}
});

describe('Hide across a cookie-only switch', () => {
	it.each([false, true])('refuses a menu left open through failed reads (second listener: %s)', async (second) => {
		const { store, press } = await choices['a hidden song']();
		if (second) {
			await store.load();
			cookie = 'B';
			window.localStorage.setItem(AUTH_GENERATION_KEY, 'next-generation');
		}
		const menu = (await import('../interactions/opened-by.js')).openedBy();
		down = true;
		await store.load();
		await askLikes().catch(() => undefined);
		expect(store.loaded).toBe(false);
		down = false;
		cookie = second ? 'A' : 'B';
		let done: Promise<unknown> | undefined;
		expect(await menu(() => { done = press(true); })).toBe(true);
		expect([await done, rows]).toEqual(['reload', { A: none(), B: none() }]);
	});

	it('refuses the next listener’s list while an earlier settings read is unanswered', async () => {
		const answer = Promise.withResolvers<void>();
		read = (path) => path === 'settings' ? answer.promise : undefined;
		const { store, press } = await choices['a hidden song']();
		const loading = (await choices['an account setting']()).store.load();
		await vi.waitFor(() => expect(fetch).toHaveBeenCalled());
		cookie = 'B';
		await store.load();
		try {
			expect([await press(true), rows]).toEqual(['reload', { A: none(), B: none() }]);
		} finally {
			answer.resolve();
			await loading;
		}
	});

	it('asks for a reload on a session with no reads, then stores the next Hide', async () => {
		const { store, press, kept } = await choices['a hidden song']();
		expect(await (await import('../auth-fence.js')).captureAuthFence()).toBeDefined();
		expect(await press(true)).toBe('reload');
		await vi.waitFor(() => expect(store.loaded).toBe(true));
		expect(await press(true)).toBe(true);
		expect(rows).toEqual({ A: { ...none(), ...kept }, B: none() });
	});
});
