import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { AUTH_GENERATION_KEY, SESSION_BINDING_HEADER } from '../auth-fence.js';
import {
	clearLibraryQueue, LIBRARY_AUTH_CONTEXT_KEY, LIBRARY_AUTH_TRANSITION_KEY, LIBRARY_FAVORITES_KEY, LIBRARY_OPENED_KEY, LIBRARY_OWNER_KEY, LIBRARY_QUEUE_KEY, LIBRARY_RECENT_FINDS_KEY, LIBRARY_SAVED_KEY,
	LIBRARY_SESSION_BINDING_KEY, libraryContextKey, ownerInDoubt
} from './cache.js';
import { clearFavoritesAtAuthBoundary } from './favorites.js';
import { readOpened, recordOpened } from './opened.js';
import { about } from './playlist-access.js';
import { clearRecentFindsAtAuthBoundary } from './recent-finds.js';
import { confirmSignIn, ensureLibraryScope } from './scope.js';
import { readSignedInEmail, stashSignedInEmail } from '../signed-in-email.js';
vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: 'https://api.example.test' }));

/** Storage whose keys are its own properties, as in a browser. */
function storage(entries: Record<string, string> = {}): Storage {
	return Object.assign(Object.create({
		getItem(key: string) { return Object.hasOwn(this, key) ? (this as never)[key] : null; },
		setItem(key: string, value: string) { (this as never as Record<string, string>)[key] = value; written.push(key); },
		removeItem(key: string) { delete (this as never as Record<string, string>)[key]; }
	}), entries);
}
const BINDING = { A: `${'a'.repeat(42)}A`, B: `${'b'.repeat(42)}A` };
const CHANGE = 'nntune.playlist.access.v1.change';
const UNRELATED = { 'unrelated.v1': 'keep', 'nntune.library.opened.v10.x': 'other', 'nntune.library.saved-imported.v1.x': '1' };
let written: string[], local: Storage, tab: Storage, server: keyof typeof BINDING | number, asked: number;
/** Moves to another tab of the same browser, or a new one. */
const use = (session: Storage) => {
	vi.stubGlobal('window', Object.assign(new EventTarget(), { localStorage: local, sessionStorage: (tab = session) }));
	vi.stubGlobal('sessionStorage', session);
};
const signInStarts = () => local.setItem(AUTH_GENERATION_KEY, crypto.randomUUID());
const context = () => tab.getItem(LIBRARY_AUTH_CONTEXT_KEY)!;
const queues = (session = tab) => Object.keys(session).filter((key) => key.startsWith(LIBRARY_QUEUE_KEY));
/** What still says something of the account. A change that another member left without an answer stays, but not which playlist it was about or whose it is. */
const accountKeys = () => Object.keys(local).filter((key) => key === CHANGE ? /mix|theirs|[ab]{42}/.test(local.getItem(key)!) : [LIBRARY_OPENED_KEY, LIBRARY_SAVED_KEY, LIBRARY_RECENT_FINDS_KEY, LIBRARY_FAVORITES_KEY].some((base) => key.startsWith(`${base}.`)));

beforeEach(async () => {
	written = [];
	asked = 0;
	local = storage(UNRELATED);
	use(storage());
	vi.stubGlobal('caches', { keys: async () => [] });
	vi.stubGlobal('navigator', { locks: { request: async (name: string, options: LockOptions | LockGrantedCallback<unknown>, work = options as LockGrantedCallback<unknown>) => work({ name, mode: 'shared' }) } });
	vi.stubGlobal('fetch', async (_: string, { headers }: RequestInit) => {
		asked++;
		const earlier = new Headers(headers).get(SESSION_BINDING_HEADER);
		return typeof server === 'number' ? Response.json({}, { status: server }) : Response.json({ session_binding: BINDING[server], ...(earlier && { same_member: earlier === BINDING[server] }) });
	});
	server = 'A';
	await ensureLibraryScope();
	recordOpened('playlist', 'mix', 5);
	local.setItem(`${LIBRARY_SAVED_KEY}.${context()}`, '["album"]');
	local.setItem(`${LIBRARY_RECENT_FINDS_KEY}.${context()}`, '["find"]');
	local.setItem(`${LIBRARY_FAVORITES_KEY}.${context()}`, '["heart"]');
	tab.setItem(`${LIBRARY_QUEUE_KEY}.${context()}`, '{"orderIds":["song"]}');
	local.setItem(CHANGE, JSON.stringify([about('mix'), 0, 1, 'mark of A']));
	stashSignedInEmail('a@example.test');
	written = [];
	asked = 0;
});
afterEach(() => vi.unstubAllGlobals());

it.each(['the tab it was in', 'a new tab'])('clears what the last account left once %s learns that a sign-in nobody finished went through', async (where) => {
	signInStarts();
	server = 'B';
	if (where === 'a new tab') use(storage());
	expect(ownerInDoubt()).toBe(true);
	expect([libraryContextKey(tab, LIBRARY_SAVED_KEY), readOpened()]).toEqual([null, {}]);
	await ensureLibraryScope();
	expect([...accountKeys(), ...queues()]).toEqual([]);
	expect(readSignedInEmail()).toBeNull();
	expect(ownerInDoubt()).toBe(false);
	expect(JSON.parse(tab.getItem(LIBRARY_SESSION_BINDING_KEY)!)).toEqual([context(), BINDING.B]);
	expect(written).toContain(LIBRARY_AUTH_TRANSITION_KEY);
	expect(local).toMatchObject(UNRELATED);
	expect(asked).toBe(1);
});

it('shows nothing of the last account in the tab it left open, and leaves the next one alone', async () => {
	const left = tab, before = context();
	signInStarts();
	server = 'B';
	use(storage());
	await ensureLibraryScope();
	recordOpened('playlist', 'theirs', 6);
	local.setItem(CHANGE, JSON.stringify([about('theirs'), 0, 1, 'mark of B']));
	const kept = { ...local };
	written = [];
	use(left);
	expect(ownerInDoubt()).toBe(true);
	expect(libraryContextKey(tab, LIBRARY_SAVED_KEY)).toBeNull();
	await ensureLibraryScope();
	expect(context()).not.toBe(before);
	expect(readSignedInEmail()).toBeNull();
	expect({ ...local }).toEqual(kept);
	expect(queues()).toEqual([]);
	expect(written).not.toContain(LIBRARY_AUTH_TRANSITION_KEY);
});

describe('a tab from a version that did not record whose the data is', () => {
	const theirs = `${LIBRARY_SAVED_KEY}.their-tab`;
	beforeEach(() => {
		local.removeItem(LIBRARY_OWNER_KEY);
		local.removeItem(CHANGE);
		local.setItem(theirs, '["theirs"]');
	});

	it('shows nothing until the server has named the account, and clears its own part if that is another one, and what the other tabs left', async () => {
		const before = context();
		server = 'B';
		expect([ownerInDoubt(), libraryContextKey(tab, LIBRARY_SAVED_KEY), readOpened()]).toEqual([true, null, {}]);
		await ensureLibraryScope();
		expect([...accountKeys(), ...queues()]).toEqual([]);
		expect(readSignedInEmail()).toBeNull();
		expect(ownerInDoubt()).toBe(false);
		expect(context()).not.toBe(before);
	});

	it('keeps everything of its own if it is the same account', async () => {
		const before = context(), kept = accountKeys().filter((key) => key !== theirs);
		await ensureLibraryScope();
		expect([context(), accountKeys(), readOpened(), ownerInDoubt()]).toEqual([before, kept, { 'playlist:mix': 5 }, false]);
	});
});

it('keeps everything after a sign-in that failed, and asks once', async () => {
	const before = { ...local }, was = context();
	signInStarts();
	expect(readOpened()).toEqual({});
	await ensureLibraryScope();
	await ensureLibraryScope();
	expect(asked).toBe(1);
	expect(context()).toBe(was);
	expect(readSignedInEmail()).toBe('a@example.test');
	expect(readOpened()).toEqual({ 'playlist:mix': 5 });
	expect(accountKeys().map((key) => local.getItem(key))).toEqual(Object.keys(before).filter((key) => accountKeys().includes(key)).map((key) => before[key]));
});

it('clears the hearts of every tab, but only once nobody is writing them', async () => {
	const hearts = [context(), 'another-tab'].map((tab) => `${LIBRARY_FAVORITES_KEY}.${tab}`), stored = () => hearts.map((key) => local.getItem(key));
	for (const key of hearts) local.setItem(key, '["heart"]');
	const { locks } = navigator, writing = Promise.withResolvers<void>();
	vi.stubGlobal('navigator', { locks: { request: async (name: string, ...rest: [LockOptions, LockGrantedCallback<unknown>]) => { if (hearts.includes(name)) await writing.promise; return locks.request(name, ...rest); } } });
	signInStarts();
	server = 'B';
	await ensureLibraryScope();
	expect(stored()).toEqual(['["heart"]', '["heart"]']);
	for (const key of hearts) local.setItem(key, '["heart","late"]');
	writing.resolve();
	await vi.waitFor(() => expect(stored()).toEqual([null, null]));
});

it('can still clear what this tab stored while nobody knows whose it is', async () => {
	signInStarts();
	const own = [`${LIBRARY_RECENT_FINDS_KEY}.${context()}`, `${LIBRARY_FAVORITES_KEY}.${context()}`];
	expect([...queues(), ...own.map((key) => local.getItem(key))]).not.toContain(null);
	clearLibraryQueue(tab);
	clearRecentFindsAtAuthBoundary(tab, local);
	await clearFavoritesAtAuthBoundary(tab, local);
	expect(queues()).toEqual([]);
	expect(own.map((key) => local.getItem(key))).toEqual([null, null]);
});

it.each([401, 503])('neither shows nor clears anything while the server answers %i', async (status) => {
	const before = accountKeys();
	signInStarts();
	server = status;
	await ensureLibraryScope();
	expect(accountKeys()).toEqual(before);
	expect([ownerInDoubt(), libraryContextKey(tab, LIBRARY_SAVED_KEY), readOpened()]).toEqual([true, null, {}]);
	server = 'A';
	await ensureLibraryScope();
	expect(readOpened()).toEqual({ 'playlist:mix': 5 });
});

it.each([[401, null], [403, null], [503, undefined]])('tells nobody signed in from no answer when the server answers %i', async (status, named) => {
	server = status;
	expect(await confirmSignIn()).toBe(named);
});

it('asks again who is signed in when an answer from before the cookie came is still on its way', async () => {
	const { fetch } = globalThis, reply = Promise.withResolvers<void>();
	vi.stubGlobal('fetch', async (...ask: Parameters<typeof fetch>) => { const answer = await fetch(...ask); await reply.promise; return answer; });
	signInStarts();
	const before = ensureLibraryScope();
	await vi.waitFor(() => expect(asked).toBe(1));
	server = 'B';
	const now = confirmSignIn();
	reply.resolve();
	expect([await before, await now]).toEqual([expect.any(String), BINDING.B]);
	expect(accountKeys()).toEqual([]);
});

it.each(['the tab it was in', 'a new tab'])('clears what every tab of the last account left when %s learns that only the cookie of another one came', async (where) => {
	local.setItem(`${LIBRARY_OPENED_KEY}.closed-tab`, '{"playlist:mix":5}');
	server = 'B';
	if (where === 'a new tab') use(storage());
	expect(await confirmSignIn()).toBe(BINDING.B);
	expect([...accountKeys(), ...queues()]).toEqual([]);
	expect(readSignedInEmail()).toBeNull();
	expect(ownerInDoubt()).toBe(false);
});
