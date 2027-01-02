import { untrack } from 'svelte';
import type { ApiClient, MemberLibrary, MemberLibraryItem, MemberLibraryWrite } from '../api/client.js';
import {
	AUTH_GENERATION_KEY, AUTH_LOCK, type AccountSession, currentListener, currentSignIn, generation, heldAccountSession, isSameListener, observeAccountSession, signInMarks, storageOwner
} from '../auth-fence.js';
import { subscribeLocalAuthTransition } from '../auth-transition.js';
import { pushToast } from '../shell/toasts.js';
import {
	browserStorage,
	LIBRARY_AUTH_TRANSITION_KEY,
	LIBRARY_SAVED_CHOICES_KEY,
	LIBRARY_SAVED_KEY,
	libraryContextKey,
	libraryScopeBinding,
	ownerInDoubt,
	parseLegacy,
	storedLegacy,
	type LegacyPlaylist
} from './cache.js';

export type SavedKind = 'album' | 'artist';

export interface SavedItem {
	kind: SavedKind;
	id: string;
	title: string;
	subtitle: string;
	artPath: string | null;
	savedAt: number;
	pinnedAt?: number;
}

/** `alias` is another ID the same entry may have been saved under. Unsaving removes both. */
export type SavedTarget = Omit<SavedItem, 'savedAt' | 'pinnedAt'> & { alias?: string };

export const MAX_SAVED_ITEMS = 500;
const MAX_STORED_BYTES = 2 * 1024 * 1024;
const KINDS: readonly string[] = ['album', 'artist'];

const isText = (value: unknown): value is string => typeof value === 'string';

function parseItem(value: unknown): SavedItem | null {
	if (!value || typeof value !== 'object') return null;
	const { kind, id, title, subtitle, artPath, savedAt, pinnedAt } = value as Record<string, unknown>;
	if (!isText(kind) || !KINDS.includes(kind) || !isText(id) || !id || !isText(title) || !isText(subtitle)) return null;
	if (artPath !== null && !(isText(artPath) && artPath.startsWith('/') && !artPath.startsWith('//'))) return null;
	if (typeof savedAt !== 'number' || !Number.isFinite(savedAt)) return null;
	if (pinnedAt !== undefined && (typeof pinnedAt !== 'number' || !Number.isFinite(pinnedAt))) return null;
	return { kind: kind as SavedKind, id, title, subtitle, artPath, savedAt, ...(pinnedAt && { pinnedAt }) };
}

function parseStored(raw: string | null): { items: SavedItem[]; legacy: LegacyPlaylist[] } {
	if (!raw || raw.length > MAX_STORED_BYTES) return { items: [], legacy: [] };
	try {
		const parsed: unknown = JSON.parse(raw);
		if (!Array.isArray(parsed) || parsed.length > MAX_SAVED_ITEMS) return { items: [], legacy: [] };
		const seen = new Set<string>();
		const unseen = (key: string) => !seen.has(key) && !!seen.add(key);
		return {
			items: parsed.flatMap((entry) => {
				const item = parseItem(entry);
				return item && unseen(`${item.kind}:${item.id}`) ? [item] : [];
			}),
			legacy: parsed.flatMap((entry) => {
				const playlist = parseLegacy(entry);
				return playlist && unseen(`playlist:${playlist.id}`) ? [playlist] : [];
			})
		};
	} catch {
		return { items: [], legacy: [] };
	}
}

const UUID = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/;
const norm = (id: string) => id.toLowerCase();
const sameItem = (kind: SavedKind, id: string) => (entry: SavedItem) => entry.kind === kind && entry.id === id;

/** One item's saves the account may not hold yet. `before` is what it held last, and `settled` is when the last save ended. */
type Edit = { open: number; settled: number; before: SavedItem | undefined; owner?: AccountSession };
const IMPORTED_KEY = 'nntune.library.saved-imported.v1';
/** The sign-in that made the list this tab stored. A list from before this was kept has none. */
const SIGN_IN_KEY = 'nntune.library.saved-sign-in.v1';

/** What a tab still owes the account, by `kind:id`. True once a request has gone out, because its answer may never be heard. A page left too soon hands this to the tab's next page. */
const OWED_KEY = 'nntune.library.saved-owed.v1';
/** The latest choice about an item from any tab of this browser. `pinned` is there only when the member chose it: a page that has not read the library cannot know. `done` once the account has it. */
type Choice = { id: string; item: SavedItem | null; pinned?: boolean; binding?: string; done?: true };
const RETRY_MS = 250;
/** How long a page may take to go once it says that it is being left. WebKit refuses its requests until then. */
const LEAVING_MS = 4000;
/** iPhones never say that a page is being left (webkit.org/b/219102). There, a page that goes away this soon after a change got no answer was being left already. */
const UNSAID_MS = 10_000;
const pause = () => new Promise((resolve) => setTimeout(resolve, RETRY_MS));

/** Reads what a sign-in keeps under `key`. Another sign-in's is never returned. */
function readKept<T>(kind: 'session' | 'local', key: string, by: string | null): Partial<Record<string, T>> {
	try {
		const kept: unknown = JSON.parse(browserStorage(kind)?.getItem(key) ?? 'null');
		if (by && Array.isArray(kept) && kept[0] === by) return kept[1];
	} catch {}
	return {};
}

/** Keeps `value` as the newest entry, or drops the entry when there is no value. */
function keep(kind: 'session' | 'local', key: string, by: string | null, name: string, value: unknown) {
	const { [name]: _, ...kept } = readKept(kind, key, by);
	const storage = browserStorage(kind);
	try {
		if (value === undefined && !Object.keys(kept).length) storage?.removeItem(key);
		else {
			if (value !== undefined) kept[name] = value;
			storage?.setItem(key, JSON.stringify([by, Object.fromEntries(Object.entries(kept).slice(-MAX_SAVED_ITEMS))]));
		}
	} catch {
		// A failed write must leave previously queued changes available for the next page.
	}
}

const readOwed = (by: string | null) => readKept<boolean>('session', OWED_KEY, by);
const owe = (by: string | null, name: string, sent?: boolean) => keep('session', OWED_KEY, by, name, sent);
const readChoices = (by: string | null) => readKept<Choice>('local', LIBRARY_SAVED_CHOICES_KEY, by);
const keepChoice = (by: string | null, name: string, choice?: Choice) => keep('local', LIBRARY_SAVED_CHOICES_KEY, by, name, choice);

function fromWire(rows: readonly MemberLibraryItem[]): { items: SavedItem[]; legacy: LegacyPlaylist[] } {
	return {
		items: rows.flatMap((row) => row.kind === 'playlist' ? [] : [{
			kind: row.kind, id: row.id, title: row.title, subtitle: row.subtitle, artPath: row.art_path, savedAt: row.saved_at,
			...(row.pinned_at && { pinnedAt: row.pinned_at })
		}]),
		legacy: rows.flatMap((row) => row.kind === 'playlist' ? [{ id: row.id, title: row.title, trackIds: row.track_ids ?? [] }] : [])
	};
}

const toWire = (item: SavedItem): MemberLibraryWrite => ({
	title: item.title.slice(0, 300),
	subtitle: item.subtitle.slice(0, 300),
	art_path: item.artPath && item.artPath.length <= 512 ? item.artPath : null
});

const importable = (item: SavedItem) => item.title !== '' && item.title.length <= 300 && UUID.test(item.id);

const LIBRARY_FULL = 'Your library is full. Remove something to save more.';
/** Only the answer itself can tell whose rows it has: the cookie of someone else can have come before it and be gone again. */
const own = (answer: MemberLibrary, mine: string | null) => {
	if (mine && answer.signIn && answer.signIn !== mine) throw Object.assign(new Error('The library of another sign-in'), { status: 412 });
	return answer;
};
export const otherSignIn = (cause: unknown) => (cause as { status?: unknown } | null)?.status === 412;
const failure = (cause: unknown) =>
	(cause as { code?: unknown } | null)?.code === 'library_full' ? LIBRARY_FULL : 'Could not update your library. Try again.';

const IMPORT_BATCH_BYTES = 200_000;
function importBatches<T>(rows: readonly T[]): T[][] {
	const batches: T[][] = [];
	let size = 0;
	for (const row of rows) {
		const bytes = JSON.stringify(row).length;
		if (!batches.length || size + bytes > IMPORT_BATCH_BYTES) {
			batches.push([]);
			size = 0;
		}
		batches[batches.length - 1]!.push(row);
		size += bytes;
	}
	return batches;
}

const currentKey = () => libraryContextKey(browserStorage('session'), LIBRARY_SAVED_KEY);

/** Who made a change that no sign-in could be named for yet: the generation of that moment, and the marks of sign-ins that storage had refused by then. */
type Maker = { from: string | null; marks?: string; known: Promise<void> };
function makerNow(): Maker {
	const maker: Maker = { from: currentListener().generation, known: signInMarks().then((marks) => void (maker.marks = marks)) };
	return maker;
}
function stillHere({ from, marks }: Maker): boolean {
	const session = heldAccountSession();
	return from === generation() || (!!session && marks !== undefined && isSameListener(session, from, marks));
}

function createSavedStore() {
	let items = $state.raw<SavedItem[]>([]);
	let legacy = $state.raw<LegacyPlaylist[]>([]);
	let loadedKey: string | null = null;
	/** The sign-in that what is loaded belongs to. */
	let signIn: string | null = null;
	let byGeneration: string | null = null;
	let watching = false;
	/** Of the first change that waits for a key. */
	let unsavedBy: Maker | undefined;
	let hydratedKey: string | null = null;
	let resentKey: string | null = null;
	let leaves = 0;
	let leavingUntil = 0;
	/** Changes taken back because no answer came, newest first. If the page turns out to have been on its way out, the next page sends them after all. */
	let unanswered: { at: number; restore: () => void }[] = [];
	let chosen = 0;
	const page = typeof window === 'undefined' ? '' : `${Date.now()}-${Math.random()}`;
	let ready: Promise<unknown> = Promise.resolve();
	let writes: Promise<unknown> = Promise.resolve();
	let touched = false;
	let edits = $state.raw<ReadonlyMap<string, Edit>>(new Map());
	let clock = 0;
	const account = observeAccountSession(() => (hydratedKey = null));

	function reload(adopt = false) {
		if (!adopt) attempted = false;
		const unsaved = adopt && !loadedKey && (!unsavedBy || stillHere(unsavedBy)) ? items : [];
		if (loadedKey !== currentKey() || signedInAgain()) hydratedKey = resentKey = null;
		byGeneration = generation();
		const key = currentKey();
		if (!key || key !== loadedKey) edits = new Map();
		loadedKey = key;
		signIn = loadedKey && libraryScopeBinding(browserStorage('session'));
		unsavedBy = undefined;
		try {
			const stored = loadedKey ? parseStored(browserStorage('local')?.getItem(loadedKey) ?? null) : { items: [], legacy: [] };
			const madeBy = browserStorage('session')?.getItem(SIGN_IN_KEY);
			items = !madeBy || madeBy === (signIn ?? byGeneration) ? stored.items : [];
			legacy = stored.legacy;
		} catch {
			items = [];
			legacy = [];
		}
		legacy = legacy.filter((playlist) => !playlist.signIn || playlist.signIn === signIn);
		if (legacy.length) store(false);
		if (unsaved.length && loadedKey) {
			const keys = new Set(unsaved.map((entry) => `${entry.kind}:${entry.id}`));
			commit([...unsaved, ...items.filter((entry) => !keys.has(`${entry.kind}:${entry.id}`))]);
		}
		watch();
		resend();
		hydrate();
	}

	function watch() {
		if (watching || typeof window === 'undefined') return;
		watching = true;
		subscribeLocalAuthTransition(() => reload());
		window.addEventListener?.('storage', (event) => {
			if (event.key === LIBRARY_AUTH_TRANSITION_KEY) reload();
			else if (event.key === AUTH_GENERATION_KEY) {
				reload(true);
				// A sign-in holds the lock until it has ended, also when its tab is closed. Only then can the server say whose the items are.
				void navigator.locks?.request(AUTH_LOCK, { mode: 'shared' }, () => {}).then(sync);
			}
		});
		window.addEventListener?.('beforeunload', () => {
			leavingUntil = Date.now() + LEAVING_MS;
			unanswered = [];
		});
		window.addEventListener?.('pagehide', () => {
			leaves++;
			for (const { at, restore } of unanswered) if (leavingUntil || Date.now() - at < UNSAID_MS) restore();
			unanswered = [];
		});
		window.addEventListener?.('pageshow', () => {
			if (!leaves) return;
			leavingUntil = 0;
			hydratedKey = resentKey = null;
			reload();
		});
		window.addEventListener?.('online', () => sync());
	}

	const signedInAgain = () => byGeneration !== generation();

	let scoping: Promise<string | undefined> | undefined;
	const ensureScope = () =>
		(scoping ??= import('./scope.js').then((scope) => scope.ensureLibraryScope()).finally(() => (scoping = undefined)));

	function commit(next: SavedItem[]) {
		items = next.slice(0, MAX_SAVED_ITEMS);
		if (!loadedKey) {
			// Someone else can sign in before the server says whose this is, so who made it is kept now.
			const { known } = (unsavedBy ??= makerNow());
			return void Promise.all([ensureScope(), known]).then(sync, () => {});
		}
		store();
	}

	function store(name = true) {
		if (!loadedKey) return;
		const local = browserStorage('local'), playlists = legacy.map((playlist) => storedLegacy({ ...playlist, ...(signIn && { signIn }) }, 'playlist'));
		try {
			local?.setItem(loadedKey, JSON.stringify([...items, ...playlists]));
			const named = signIn ?? byGeneration;
			if (name && named) browserStorage('session')?.setItem(SIGN_IN_KEY, named);
		} catch {
			// The storage is full. Once the items went to the server, only the playlists can be nowhere else, and one without its sign-in does not outlast that.
			try {
				if (playlists.length && browserStorage('session')?.getItem(`${IMPORTED_KEY}.${loadedKey}`)) local?.setItem(loadedKey, JSON.stringify(playlists));
			} catch {}
		}
	}

	function begin({ kind, id }: Pick<SavedItem, 'kind' | 'id'>, before: SavedItem | undefined, owner = account.capture()): Edit {
		const name = `${kind}:${id}`;
		const held = edits.get(name);
		if (held?.open) {
			held.open++;
			return held;
		}
		const edit: Edit = { open: 1, settled: 0, before };
		void owner.then((session) => (edit.owner = session));
		edits = new Map(edits).set(name, edit);
		return edit;
	}

	function end(edit: Edit) {
		if (--edit.open === 0) edit.settled = ++clock;
	}

	/** The account's items from one read, with this list's copy of anything saved while it ran or since. */
	async function accountItems(owner: AccountSession, read: Promise<MemberLibrary>): Promise<() => SavedItem[]> {
		const since = clock, mine = signIn;
		const { items: rows } = fromWire(own(await read, mine).items);
		const missed = ({ kind, id }: SavedItem) => {
			const edit = edits.get(`${kind}:${id}`);
			return !!edit && (edit.open > 0 || edit.settled > since) && (!edit.owner || edit.owner === owner);
		};
		return () => [...items.filter(missed), ...rows.filter((row) => !missed(row))].sort((a, b) => b.savedAt - a.savedAt);
	}

	/** This list, for while the account cannot be read. Empty unless the server names the sign-in it belongs to, undefined if the server did not say. */
	async function keptItems(): Promise<(() => SavedItem[]) | undefined> {
		const named = await recheck(), key = named && named === signIn ? loadedKey : null;
		if (named !== undefined) return () => (key && loadedKey === key ? items : []);
	}

	function dropLegacy(ids: readonly string[]) {
		sync();
		legacy = legacy.filter((playlist) => !ids.includes(playlist.id));
		store();
		const key = loadedKey, mine = signIn;
		const gate = ready;
		writes = writes.then(() => gate).then(async () => {
			if (!key || loadedKey !== key) return;
			try {
				const api = await client();
				for (const id of ids.filter((entry) => UUID.test(entry))) await api.deleteMemberLibraryItem('playlist', id, mine);
			} catch {
				hydratedKey = null;
			}
		});
	}

	function sync() {
		if (currentKey() !== loadedKey) reload(true);
		else if (signedInAgain()) reload(true);
		else {
			resend();
			hydrate();
		}
		if (!ownerInDoubt()) return;
		attempted = false;
		acquire();
	}

	let attempted = false;
	function acquire() {
		if (loadedKey || attempted || typeof window === 'undefined') return;
		attempted = true;
		const retry = () => void (attempted = false);
		void ensureScope().then(() => (currentKey() ? sync() : retry()), retry);
	}

	/** The server refused or answered for someone else, whose cookie can have come without any other sign of it. */
	async function recheck() {
		const named = await (await import('./scope.js')).confirmSignIn();
		if (currentKey() !== loadedKey) reload(true);
		return named;
	}

	async function client(by = generation()) {
		account.prepare();
		const owner = await account.capture();
		if (by !== generation()) throw new Error('Another sign-in');
		if (!owner) throw new TypeError('No account session');
		return (await import('../api/client.js')).accountApi(owner);
	}

	function hydrate() {
		const key = loadedKey;
		if (!key || key === hydratedKey || typeof window === 'undefined') return;
		hydratedKey = key;
		touched = false;
		const by = (byGeneration ??= currentSignIn());
		const queued = writes, mine = signIn;
		const deviceItems = untrack(() => items);
		const session = browserStorage('session');
		const imported = `${IMPORTED_KEY}.${key}`;
		// The import below sends what only this device holds.
		const unsent = session?.getItem(imported) ? [] : items;
		const owner = unsent.length ? account.capture() : undefined;
		const sending = unsent.map((item) => begin(item, item, owner));
		ready = (async () => {
			try {
				await queued;
				const api = await client(by);
				let { items: rows, signIn: of } = own(await api.getMemberLibrary(), mine);
				if (!session?.getItem(imported)) {
					const held = new Set(rows.map((entry) => `${entry.kind}:${entry.id}`));
					const choices = readChoices(by);
					const missing = deviceItems.map((entry) => ({ ...entry, id: norm(entry.id) })).filter((entry) => importable(entry) && !held.has(`${entry.kind}:${entry.id}`) && choices[`${entry.kind}:${entry.id}`]?.item !== null);
					for (const batch of importBatches(missing.map((entry) => ({ kind: entry.kind, id: entry.id, saved_at: entry.savedAt, ...toWire(entry) })))) {
						if (!mine) throw new Error('No proof of whose these are');
						({ items: rows, signIn: of } = own(await api.importMemberLibrary(batch, mine), mine));
					}
					session?.setItem(imported, '1');
				}
				if (loadedKey !== key || signIn !== mine || currentKey() !== key || generation() !== by) return;
				if (touched) {
					hydratedKey = null;
					hydrate();
				} else {
					const list = fromWire(rows);
					const synced = new Set(list.legacy.map((playlist) => playlist.id));
					// They get the name of this sign-in and are sent as its own. If the answer does not say whose they are, they stay where they are, on the server.
					if (of && of === mine) legacy = [...list.legacy, ...legacy.filter((playlist) => !synced.has(playlist.id))];
					commit(list.items);
				}
			} catch (cause) {
				if (hydratedKey === key) hydratedKey = null;
				if (otherSignIn(cause)) await recheck();
			} finally {
				sending.forEach(end);
			}
		})();
	}

	/** Shows a choice that this page did not make. */
	function show(kind: SavedKind, id: string, item: SavedItem | null) {
		if (has(kind, id) !== !!item) commit(item ? [item, ...items] : items.filter((entry) => !sameItem(kind, id)(entry)));
	}

	/** Takes over what the tab still owes, from its last page or from a time without a network. Runs before the account is read. */
	function resend() {
		if (resentKey === (loadedKey ?? '')) return;
		resentKey = loadedKey ?? '';
		const choices = readChoices(byGeneration);
		for (const [name, sent] of Object.entries(readOwed(byGeneration))) {
			const [kind, id = ''] = name.split(':') as [SavedKind, string?];
			const choice = choices[name];
			if (!choice || (choice.binding && signIn && choice.binding !== signIn) || !KINDS.includes(kind) || !UUID.test(id) || (choice.done && !sent)) {
				owe(byGeneration, name);
				continue;
			}
			show(kind, id, choice.item);
			push(kind, id, choice, (api, mine) => sendChoice(api, kind, id, choice, mine));
		}
	}

	async function sendChoice(api: ApiClient, kind: SavedKind, id: string, { item, pinned }: Choice, mine: string | null) {
		if (!item) return api.deleteMemberLibraryItem(kind, id, mine);
		await api.putMemberLibraryItem(kind, id, toWire(item), mine);
		if (pinned !== undefined) await api.pinMemberLibraryItem(kind, id, pinned, mine);
	}

	/** Browsers cancel requests when a page is left, some before they tell the page. So one that got no answer is sent once more, and for as long as the page may be going. */
	async function deliver(by: string | null, mine: string | null, visit: number, send: (api: ApiClient, mine: string | null) => Promise<unknown>) {
		for (let again = false; ; again = true) {
			try {
				return await send(await client(by), mine);
			} catch (cause) {
				if (!(cause instanceof TypeError)) throw cause;
				await pause();
				if (leaves !== visit || (again && Date.now() >= leavingUntil)) throw cause;
			}
		}
	}

	/** False when the page went away. Its next page then sends the change and tells the member. */
	async function stays(visit: number) {
		while (leaves === visit && Date.now() < leavingUntil) await pause();
		return leaves === visit;
	}

	/** Keeps the member's choice for every tab of this browser, and sends it. */
	function choose(kind: SavedKind, id: string, item: SavedItem | null, pinned: boolean | undefined, before: SavedItem | undefined, send: (api: ApiClient, mine: string | null) => Promise<unknown>) {
		byGeneration ??= currentSignIn();
		const name = `${kind}:${id}`;
		const [checked, named] = storageOwner();
		const binding = signIn ?? (checked === byGeneration ? named : undefined);
		const previous = readChoices(byGeneration)[name];
		const last = previous?.binding && binding && previous.binding !== binding ? undefined : previous;
		const choice: Choice = { id: `${page}.${++chosen}`, item, pinned: pinned ?? (last?.done ? undefined : last?.pinned), binding };
		keepChoice(byGeneration, name, choice);
		push(kind, id, choice, send, before, last?.id.startsWith(page) ? undefined : last);
	}

	/** Brings the account to the latest choice about an item: `own`, or one that another tab makes meanwhile. A refused `own` gives way to `before` and `last`. */
	function push(kind: SavedKind, id: string, own: Choice, send: (api: ApiClient, mine: string | null) => Promise<unknown>, before?: SavedItem, last?: Choice) {
		const key = loadedKey;
		const by = byGeneration, mine = signIn;
		const visit = leaves;
		const name = `${kind}:${id}`;
		const edit = begin({ kind, id }, before);
		const latest = () => {
			const newer = readChoices(by)[name];
			return newer && !(newer.binding && own.binding && newer.binding !== own.binding) ? newer : own;
		};
		const elsewhere = (choice: Choice) => choice.id !== own.id && !choice.id.startsWith(page);
		owe(by, name, !!readOwed(by)[name]);
		touched = true;
		// Without a key the tab first asks for one. If it gets one, `resend` takes over. If not, the change is sent without it.
		const gate = key ? ready : ensureScope().then(sync, () => {});
		writes = writes.then(() => gate).then(async () => {
			let settled = '';
			let refused = false;
			while (!refused) {
				if (loadedKey !== key || signIn !== mine || generation() !== by || leaves !== visit) return;
				const choice = latest();
				const other = elsewhere(choice);
				if (other ? choice.id === settled || (choice.done && !readOwed(by)[name]) : settled) break;
				const sending = other ? choice : own;
				owe(by, name, true);
				try {
					await deliver(by, sending.binding ?? mine, visit, other ? (api, mine) => sendChoice(api, kind, id, choice, mine) : send);
					settled = sending.id;
					edit.before = sending.item ?? undefined;
				} catch (cause) {
					const here = await stays(visit);
					if (loadedKey !== key || by !== generation()) return sync();
					if (!here) return;
					// This one may have arrived all the same, and last. So a newer choice goes again.
					const now = latest();
					if (now.id !== sending.id && (other || elsewhere(now))) continue;
					if (now.done && cause instanceof TypeError) {
						show(kind, id, now.item);
						hydratedKey = resentKey = null;
						return;
					}
					refused = true;
					if (edit.open === 1) {
						const rest = items.filter((entry) => !sameItem(kind, id)(entry));
						commit(edit.before ? [edit.before, ...rest] : rest);
					}
					const previous = other ? undefined : last;
					if (now.id === sending.id) keepChoice(by, name, previous);
					if (now.id === sending.id && cause instanceof TypeError) unanswered.unshift({ at: Date.now(), restore: () => {
						if (by !== generation() || readChoices(by)[name]?.id !== previous?.id) return;
						keepChoice(by, name, sending);
						owe(by, name, true);
					} });
					pushToast(failure(cause));
					if (otherSignIn(cause)) await recheck();
				}
			}
			const choice = latest();
			if (choice.id === settled) keepChoice(by, name, { ...choice, done: true });
			owe(by, name, choice.id === own.id || elsewhere(choice) ? undefined : false);
			if (loadedKey !== key || !(refused || elsewhere(choice))) return;
			hydratedKey = null;
			sync();
		}).finally(() => end(edit));
	}

	function upsert(target: SavedTarget) {
		sync();
		const id = norm(target.id);
		const existing = items.find(sameItem(target.kind, id));
		if (!existing && items.length >= MAX_SAVED_ITEMS) return void pushToast(LIBRARY_FULL);
		const item: SavedItem = {
			kind: target.kind, id, title: target.title, subtitle: target.subtitle, artPath: target.artPath,
			savedAt: existing?.savedAt ?? Date.now(), ...(existing?.pinnedAt && { pinnedAt: existing.pinnedAt })
		};
		commit(existing ? items.map((entry) => (entry === existing ? item : entry)) : [item, ...items]);
		choose(item.kind, id, item, undefined, existing, (api, mine) => api.putMemberLibraryItem(item.kind, id, toWire(item), mine));
	}
	function remove(kind: SavedKind, rawId: string) {
		sync();
		const id = norm(rawId);
		const existing = items.find(sameItem(kind, id));
		commit(items.filter((entry) => !sameItem(kind, id)(entry)));
		if (existing) choose(kind, id, null, false, existing, (api, mine) => api.deleteMemberLibraryItem(kind, id, mine));
	}

	function pin(kind: SavedKind, rawId: string, pinned: boolean) {
		sync();
		const id = norm(rawId);
		const existing = items.find(sameItem(kind, id));
		if (!existing) return;
		const { pinnedAt: _, ...rest } = existing;
		const item: SavedItem = { ...rest, ...(pinned && { pinnedAt: Date.now() }) };
		commit(items.map((entry) => (entry === existing ? item : entry)));
		choose(kind, id, item, pinned, existing, (api, mine) => api.pinMemberLibraryItem(kind, id, pinned, mine));
	}

	const has = (kind: SavedKind, id: string) => items.some(sameItem(kind, norm(id)));

	reload();

	return {
		get items(): SavedItem[] {
			return items;
		},
		get legacyPlaylists(): readonly LegacyPlaylist[] {
			return legacy;
		},
		/** Whose the playlists above are. */
		get signIn() {
			return signIn;
		},
		/** Where they are stored. */
		get key() {
			return loadedKey;
		},
		/** `unsent.ts` has locked them. */
		locked(ids: readonly string[]) {
			legacy = legacy.map((playlist) => ids.includes(playlist.id) ? { ...playlist, locked: true } : playlist);
		},
		dropLegacy,
		accountItems,
		keptItems,
		settled: () => ready.then(() => undefined),
		list: (kind?: SavedKind) => (kind ? items.filter((entry) => entry.kind === kind) : [...items]),
		has,
		toggle(item: SavedTarget) {
			sync();
			if (has(item.kind, item.id)) {
				remove(item.kind, item.id);
				if (item.alias && has(item.kind, item.alias)) remove(item.kind, item.alias);
				return false;
			}
			upsert(item);
			return true;
		},
		remove,
		upsert,
		pin,
		isPinned: (kind: SavedKind, id: string) => items.some((entry) => sameItem(kind, norm(id))(entry) && !!entry.pinnedAt),
		reload: () => reload(),
		sync,
		acquire
	};
}

export const saved = createSavedStore();
