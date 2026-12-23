import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { AUTH_GENERATION_KEY, SESSION_BINDING_HEADER } from '../auth-fence.js';
import { changedPlaylists, dropUnsent, earlierSignIn, establishVerifiedLibraryScope, hasAccessOfNobody, invalidateLibraryCache, LIBRARY_AUTH_CONTEXT_KEY, LIBRARY_OPENED_KEY, LIBRARY_OWNER_KEY, LIBRARY_SAVED_KEY, LIBRARY_SESSION_BINDING_KEY, markUnsent, ownAccess, ownerInDoubt, PLAYLIST_ACCESS_KEY, waitingPlaylists } from './cache.js';
import { createLibraryRefresher } from './refresh.js';
import { confirmSignIn, ensureLibraryScope } from './scope.js';
vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: 'https://api.example.test' }));

/** Storage whose keys are its own properties, as in a browser. */
function storage(): Storage {
	return Object.create({
		getItem(key: string) { return Object.hasOwn(this, key) ? (this as never)[key] : null; },
		setItem(key: string, value: string) { (this as never as Record<string, string>)[key] = value; },
		removeItem(key: string) { delete (this as never as Record<string, string>)[key]; }
	});
}
const name = (letter: string) => `${letter.repeat(42)}A`;
const FIRST = name('a'), AGAIN = name('b'), OTHER = name('c');
const MEMBER: Record<string, string> = { [FIRST]: 'A', [AGAIN]: 'A', [OTHER]: 'B' };
const list = (id: string, title: string, signIn?: string) => ({ kind: 'playlist', id, title, trackIds: ['s1', 's2'], ...(signIn && { signIn }) });
const album = { kind: 'album', id: 'x', title: 'Album of A', subtitle: '', artPath: null, savedAt: 1 };
let local: Storage, tab: Storage, server: string | number, knows: boolean, asked: (string | null)[];

const use = (session = storage()) => {
	vi.stubGlobal('window', Object.assign(new EventTarget(), { localStorage: local, sessionStorage: (tab = session) }));
	vi.stubGlobal('sessionStorage', session);
};
/** The sign-in changes. Without `finished`, the page that asked for it never runs again. */
async function signIn(to: string, finished = true) {
	local.setItem(AUTH_GENERATION_KEY, crypto.randomUUID());
	server = to;
	if (finished) await invalidateLibraryCache('sign-in');
}
const record = () => `${LIBRARY_SAVED_KEY}.${tab.getItem(LIBRARY_AUTH_CONTEXT_KEY)}`;
const everything = () => JSON.stringify([local, tab]);
/** A change of visibility without an answer, as a tab of this sign-in stored it. */
const change = (by: string) => [`${PLAYLIST_ACCESS_KEY}.change`, JSON.stringify(['own', false, true, by])] as const;
const titles = (signIn: string) => waitingPlaylists(signIn).map(({ title }) => title);
const home = async () => {
	const library = createLibraryRefresher({ sessionStorage: () => tab, invalidateLibraryCache });
	await library.refresh(async () => typeof server === 'number'
		? new Response(null, { status: server })
		: Response.json({ items: [] }, { headers: { [SESSION_BINDING_HEADER]: server } }));
	library.dispose();
};

beforeEach(async () => {
	local = storage();
	use();
	[server, knows, asked] = [FIRST, true, []];
	vi.stubGlobal('caches', { keys: async () => [] });
	vi.stubGlobal('navigator', { locks: { request: async (key: string, options: LockOptions | LockGrantedCallback<unknown>, work = options as LockGrantedCallback<unknown>) => work({ name: key, mode: 'shared' }) } });
	vi.stubGlobal('fetch', async (url: string, { headers }: RequestInit) => {
		if (url.endsWith('/v1/me/playlists')) return Response.json({ folders: [], playlists: MEMBER[server] === 'A' ? [{ id: 'own', name: 'Own', is_public: false }] : [] });
		const earlier = new Headers(headers).get(SESSION_BINDING_HEADER);
		asked.push(earlier);
		return typeof server === 'number' ? Response.json({}, { status: server })
			: Response.json({ session_binding: server, ...(earlier && knows && { same_member: MEMBER[earlier] === MEMBER[server] }) });
	});
	await ensureLibraryScope();
	local.setItem(record(), JSON.stringify([album, list('p1', 'Mix of A', FIRST)]));
	local.setItem(`${LIBRARY_OPENED_KEY}.x`, 'opened by A');
	asked = [];
});
afterEach(() => vi.unstubAllGlobals());

const PAGES = { 'a page with playlists': ensureLibraryScope, 'a page that reads the library, such as Home': home };
for (const [page, open] of Object.entries(PAGES)) for (const finished of [true, false]) {
	const how = `${page} names ${finished ? 'the new sign-in' : 'a sign-in whose own page is gone'}`;
	it(`keeps only the unsent playlist when ${how} and it is the same member`, async () => {
		await signIn(AGAIN, finished);
		use();
		await open();
		expect(asked).toEqual([FIRST]);
		expect(waitingPlaylists(AGAIN)).toEqual([{ id: 'p1', title: 'Mix of A', trackIds: ['s1', 's2'], signIn: AGAIN }]);
		expect(everything()).not.toMatch(/Album of A|opened by A/);
		expect(everything()).not.toContain(FIRST);
	});
	it(`leaves nothing when ${how} and it is another member`, async () => {
		await signIn(OTHER, finished);
		use();
		expect(waitingPlaylists(OTHER)).toEqual([]);
		await open();
		expect(everything()).not.toMatch(/of A|by A/);
		await signIn(AGAIN);
		use();
		await open();
		expect(waitingPlaylists(AGAIN)).toEqual([]);
	});
	for (const [who, to] of [['the same member', AGAIN], ['another member', OTHER]] as const) it(`shows nothing when ${how} and the server does not say whose the earlier one was, until it says that it is ${who}`, async () => {
		knows = false;
		await signIn(to, finished);
		use();
		await open();
		expect(titles(to)).toEqual([]);
		expect(everything()).not.toMatch(/Album of A|by A/);
		knows = true;
		await open();
		await ensureLibraryScope();
		expect(titles(to)).toEqual(to === AGAIN ? ['Mix of A'] : []);
		if (to === OTHER) expect(everything()).not.toMatch(/of A/);
	});
}

it('keeps it out of sight while the server cannot answer, and asks again', async () => {
	await signIn(AGAIN);
	server = 503;
	await ensureLibraryScope();
	await home();
	expect(everything()).toContain('Mix of A');
	expect([FIRST, AGAIN, OTHER].flatMap((signIn) => signIn === FIRST ? [] : titles(signIn))).toEqual([]);
	server = AGAIN;
	await ensureLibraryScope();
	expect(titles(AGAIN)).toEqual(['Mix of A']);
});

it('keeps it when Home is refused because the session ended, for the same member only', async () => {
	server = 401;
	await home();
	expect(everything()).not.toMatch(/Album of A|opened by A/);
	const refused = structuredClone(Object.entries(local));
	await signIn(AGAIN);
	await ensureLibraryScope();
	expect(titles(AGAIN)).toEqual(['Mix of A']);
	for (const key of Object.keys(local)) local.removeItem(key);
	for (const [key, value] of refused) local.setItem(key, value);
	use();
	await signIn(OTHER);
	await ensureLibraryScope();
	expect(everything()).not.toContain('Mix of A');
});

it('asks about a playlist that another tab brings in after this tab knows its sign-in, and then stops asking', async () => {
	const key = record(), late = local.getItem(key)!;
	local.removeItem(key);
	await signIn(AGAIN);
	await ensureLibraryScope();
	local.setItem(key, late);
	expect(titles(AGAIN)).toEqual([]);
	await ensureLibraryScope();
	expect(titles(AGAIN)).toEqual(['Mix of A']);
	await ensureLibraryScope();
	expect(asked).toEqual([null, FIRST]);
});

it.each(['is asked again', 'answers after a sign-in that failed'])('leaves an unsent playlist as earlier versions know it when the server %s and names the same sign-in', async (how) => {
	const before = local.getItem(record());
	if (how === 'is asked again') expect(await confirmSignIn()).toBe(FIRST);
	else await signIn(FIRST, false).then(ensureLibraryScope);
	expect(local.getItem(record())).toBe(before);
});

it('offers a playlist once that two tabs left, and removes both when it was sent', async () => {
	local.setItem(`${LIBRARY_SAVED_KEY}.closed-tab`, JSON.stringify([list('p1', 'Mix of A', FIRST)]));
	await signIn(AGAIN);
	await ensureLibraryScope();
	expect(titles(AGAIN)).toEqual(['Mix of A']);
	dropUnsent(AGAIN, ['p1']);
	expect(everything()).not.toContain('Mix of A');
});

it.each([['the same member', AGAIN], ['another member', OTHER]])('loses nothing of %s and leaves nothing of another one in a browser that refuses every write to a record', async (_, to) => {
	const { setItem } = Object.getPrototypeOf(local);
	Object.getPrototypeOf(local).setItem = function (key: string, value: string) {
		if (key.startsWith(LIBRARY_SAVED_KEY)) throw new DOMException('Full', 'QuotaExceededError');
		setItem.call(this, key, value);
	};
	await signIn(to);
	await ensureLibraryScope();
	if (to === OTHER) return expect(everything()).not.toMatch(/of A|by A/);
	expect(everything()).toContain('Mix of A');
	Object.getPrototypeOf(local).setItem = setItem;
	await signIn(AGAIN);
	await ensureLibraryScope();
	expect(titles(AGAIN)).toEqual(['Mix of A']);
	expect(everything()).not.toMatch(/Album of A|opened by A/);
});

it('leaves nothing after a sign-out', async () => {
	await signIn(AGAIN);
	expect(everything()).toContain('Mix of A');
	await invalidateLibraryCache();
	expect(everything()).not.toContain('Mix of A');
});

it.each([['alone', []], ['next to one that does', ['Mix of A']]])('never keeps a playlist that does not name its sign-in, %s, because an earlier version can have stored it for anyone', async (_, named) => {
	// The version before writes the record of whoever is signed in into the tab, without a name.
	local.setItem(record(), JSON.stringify([list('p1', 'Mix of B'), ...named.map((title) => list('p2', title, FIRST))]));
	expect(JSON.parse(tab.getItem(LIBRARY_SESSION_BINDING_KEY)!)[1]).toBe(FIRST);
	await signIn(AGAIN, false);
	await ensureLibraryScope();
	expect(everything()).not.toContain('Mix of B');
	expect(titles(AGAIN)).toEqual(named);
});

it('tells playlists of two members with the same id apart', async () => {
	local.setItem(`${LIBRARY_SAVED_KEY}.closed-tab`, JSON.stringify([list('p1', 'Mix of B', OTHER)]));
	await signIn(AGAIN);
	await ensureLibraryScope();
	expect(asked.toSorted()).toEqual([FIRST, OTHER]);
	expect(titles(AGAIN)).toEqual(['Mix of A']);
	expect(everything()).not.toMatch(/Mix of B/);
});

it.each([['nobody', undefined], ['a sign-in without a name', 'before']].flatMap(([whose, owner]) => [true, false].map((finished) => ({ whose, owner, finished }))))(
	'gives an unanswered change of $whose to the next sign-in only if that member has the playlist, with a finished sign-in: $finished', async ({ owner, finished }) => {
		for (const to of [OTHER, AGAIN]) {
			if (owner) local.setItem(LIBRARY_OWNER_KEY, owner);
			else local.removeItem(LIBRARY_OWNER_KEY);
			local.setItem(PLAYLIST_ACCESS_KEY, '[["own",[false,["change",true]]]]');
			await signIn(to, finished);
			await ensureLibraryScope();
			expect([changedPlaylists(), [...ownAccess()], ownerInDoubt()]).toEqual(to === AGAIN ? [['own'], [['own', [false, ['change', true]]]], false] : [[], [], false]);
		}
	});

it('keeps the owner of unanswered changes with them, and otherwise not, because the version before removes them for another member only if it finds the owner', async () => {
	for (const left of [true, false]) {
		const [key, value] = change(FIRST);
		local.setItem(LIBRARY_OWNER_KEY, `before ${FIRST}`);
		if (left) local.setItem(key, value);
		else local.removeItem(key);
		await signIn(OTHER);
		expect([local.getItem(LIBRARY_OWNER_KEY), [...ownAccess()]]).toEqual(left ? [`before ${FIRST}`, [['own', [false, ['change', true]]]]] : [null, []]);
	}
});

it('gives a member the playlist of an earlier sign-in even if one of someone else, which was on its way, comes first', async () => {
	markUnsent(FIRST, ['p1'], true);
	local.setItem(`${LIBRARY_SAVED_KEY}.closed-tab`, JSON.stringify([list('p2', 'Mix of B', OTHER)]));
	const LATER = name('d');
	MEMBER[LATER] = 'B';
	await signIn(LATER);
	await ensureLibraryScope();
	expect([titles(LATER), titles(FIRST)]).toEqual([['Mix of B'], ['Mix of A']]);
	await signIn(AGAIN);
	await ensureLibraryScope();
	expect([titles(AGAIN), titles(LATER)]).toEqual([['Mix of A'], []]);
	expect(everything()).not.toMatch(/Mix of B/);
});

it('removes what was sent and nothing else', async () => {
	local.setItem(record(), JSON.stringify([list('p1', 'Mix of A', FIRST), list('p2', 'Second of A', FIRST)]));
	await signIn(AGAIN);
	await ensureLibraryScope();
	dropUnsent(OTHER, ['p1']);
	expect(titles(AGAIN)).toEqual(['Mix of A', 'Second of A']);
	dropUnsent(AGAIN, ['p1']);
	expect(titles(AGAIN)).toEqual(['Second of A']);
	dropUnsent(AGAIN, ['p2']);
	expect(everything()).not.toContain('of A');
});

/** Tabs run at the same time, and one sees the writes of the other one by one. So one acts after each single write of the other, and the rest of those writes lands before or after its own. */
it.each([['the same member', AGAIN], ['another member', OTHER]].flatMap(([who, to]) => ['with its name', 'of nobody', 'without a name'].flatMap((left) => ['room in the storage', 'a full storage'].map((space) => ({ who, to, left, space }))))
)('gives $who the right playlists and doubts wherever two tabs meet at a sign-in, with a change stored $left and $space', async ({ to, left, space }) => {
	const full = space === 'a full storage';
	if (left === 'without a name') local.setItem(PLAYLIST_ACCESS_KEY, `[["own",[false,["${crypto.randomUUID()}",true]]]]`);
	else local.setItem(...change(left === 'with its name' ? FIRST : '?'.repeat(43)));
	const before = Object.entries(local), session = Object.entries(tab), generation = crypto.randomUUID();
	type Write = [key: string, value: string | null];
	const apply = (writes: Iterable<Write>, onto = new Map<string, string>()) => {
		for (const [key, value] of writes) value === null ? onto.delete(key) : onto.set(key, value);
		return onto;
	};
	const start: Write[] = [...before, [AUTH_GENERATION_KEY, generation]], size = (all: object) => Object.entries(all).join().length, most = size(Object.fromEntries(start));
	/** What a tab writes when it acts on this state. */
	const act = (state: Iterable<Write>, own: Write[], work: () => unknown) => {
		const writes: Write[] = [];
		local = Object.assign(storage(), Object.fromEntries(state));
		const { setItem, removeItem } = Object.getPrototypeOf(local);
		Object.assign(Object.getPrototypeOf(local), {
			setItem(key: string, value: string) {
				if (full && size({ ...this as object, [key]: value }) > Math.max(most, size(this))) throw new DOMException('Full', 'QuotaExceededError');
				setItem.call(this, key, value);
				writes.push([key, value]);
			},
			removeItem(key: string) { if (Object.hasOwn(this, key)) writes.push([key, null]); removeItem.call(this, key); }
		});
		use(Object.assign(storage(), Object.fromEntries(own)));
		work();
		return writes;
	};
	/** A tab asks about what it sees at that moment, and acts on the answer later. */
	type Asked = { signIn?: string; held?: ReadonlyMap<string, boolean> };
	const question = (current?: string): Asked => ({ signIn: earlierSignIn(current), ...(hasAccessOfNobody() && { held: new Map(changedPlaylists().map((id) => [id, to === AGAIN])) }) });
	const ask = (state: Iterable<Write>, own: Write[]) => { let asked: Asked = {}; act(state, own, () => (asked = question())); return asked; };
	const settle = ({ signIn, held }: Asked) => establishVerifiedLibraryScope(tab, to, signIn === undefined ? undefined : { signIn, sameMember: MEMBER[signIn] === MEMBER[to] }, held);
	type Step = (state: Iterable<Write>, asked: Asked) => Write[];
	const acts: Record<string, { own: Write[]; step: Step }> = {
		'the tab with the playlist settles it': { own: session as Write[], step: (state, asked) => act(state, session as Write[], () => settle(asked)) },
		'the tab of the sign-in clears': { own: [], step: (state) => act(state, [], () => void invalidateLibraryCache('sign-in')) },
		'a new tab settles it': { own: [], step: (state, asked) => act(state, [], () => settle(asked)) }
	};
	const wrong = new Set<string>();
	let met = 0;
	for (const [one, first] of Object.entries(acts)) for (const [other, second] of Object.entries(acts)) {
		const writes = first.step(apply(start), ask(start, first.own));
		for (let seen = 0; seen <= writes.length; seen++) for (let asks = 0; asks <= seen; asks++) {
			const theirs = second.step(apply([...start, ...writes.slice(0, seen)]), ask(apply([...start, ...writes.slice(0, asks)]), second.own));
			for (const order of [[...writes, ...theirs], [...writes.slice(0, seen), ...theirs, ...writes.slice(seen)]]) {
				met++;
				// The tab of the sign-in always asks once more, after its own clearing.
				const state = apply([...start, ...order]);
				const end = apply(act(state, [], () => { for (let asked = question(), last: Asked | undefined; !last || (asked.signIn && asked.signIn !== last.signIn); asked = question(to)) settle(last = asked); }), new Map(state));
				let kept: unknown, doubts: unknown;
				act(end, [], () => ([kept, doubts] = [waitingPlaylists(AGAIN), [...ownAccess()]]));
				const right = to === AGAIN
					? JSON.stringify(kept) === JSON.stringify([{ id: 'p1', title: 'Mix of A', trackIds: ['s1', 's2'], signIn: AGAIN }]) && /^\[\["own",\[false,\["[\w-]+",true\]\]\]\]$/.test(JSON.stringify(doubts))
					: !/Mix of A|"own/.test([...end.values()].join());
				if (!right) wrong.add(`${one}; ${other}, asked after ${asks} and acted after ${seen} of ${writes.length} writes`);
			}
		}
	}
	expect(met).toBeGreaterThan(50);
	expect([...wrong]).toEqual([]);
});
