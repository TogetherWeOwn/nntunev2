import { untrack } from 'svelte';
import { ApiError, type ApiClient, type MemberLibraryItem, type MemberLibraryWrite } from '../api/client.js';
import { currentSignIn, generation as knownSignIn } from '../auth-fence.js';
import { listener, type ListenerOwner } from '../listener/index.svelte.js';
import { pushToast } from '../shell/toasts.js';
import {
	browserStorage,
	clearSnapshot,
	LIBRARY_SAVED_CHOICES_KEY,
	LIBRARY_SAVED_KEY,
	libraryContextKey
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

export interface LegacyPlaylist {
	id: string;
	title: string;
	trackIds: string[];
}

export type SavedTarget = Omit<SavedItem, 'savedAt' | 'pinnedAt'>;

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

function parseLegacy(value: unknown): LegacyPlaylist | null {
	if (!value || typeof value !== 'object') return null;
	const { kind, id, title, trackIds } = value as Record<string, unknown>;
	if (kind !== 'playlist' || !isText(id) || !id || !isText(title)) return null;
	return { id, title, trackIds: Array.isArray(trackIds) ? trackIds.filter(isText) : [] };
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
const IMPORTED_KEY = 'nntune.library.saved-imported.v1';
/** The sign-in that made the list this tab stored. A list from before this was kept has none. */
const SIGN_IN_KEY = 'nntune.library.saved-sign-in.v1';

/** What a tab still owes the account, by `kind:id`. True once a request has gone out, because its answer may never be heard. A page left too soon hands this to the tab's next page. */
const OWED_KEY = 'nntune.library.saved-owed.v1';
/** The latest choice about an item from any tab of this browser. `pinned` is there only when the member chose it: a page that has not read the library cannot know. `done` once the account has it. */
type Choice = { id: string; item: SavedItem | null; pinned?: boolean; done?: true };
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
		storage?.setItem(key, JSON.stringify([by, Object.fromEntries([...Object.entries(kept), ...(value === undefined ? [] : [[name, value]])].slice(-MAX_SAVED_ITEMS))]));
	} catch {
		try { storage?.removeItem(key); } catch {}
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

function createSavedStore() {
	let items = $state.raw<SavedItem[]>([]);
	let legacy = $state.raw<LegacyPlaylist[]>([]);
	let loadedKey: string | null = null;
	let watching = false;
	/** The sign-in that `items` and every change to them belong to. The tab's key outlives it when someone signs in from another tab. */
	let signIn: string | null = null;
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

	function reload(adopt = false) {
		if (!adopt) attempted = false;
		const unsaved = adopt && !loadedKey && !signedInAgain() ? items : [];
		loadedKey = currentKey();
		items = [];
		legacy = [];
		try {
			const madeBy = browserStorage('session')?.getItem(SIGN_IN_KEY) ?? knownSignIn();
			if (loadedKey && madeBy === knownSignIn()) ({ items, legacy } = parseStored(browserStorage('local')?.getItem(loadedKey) ?? null));
		} catch {}
		if (signedInAgain()) hydratedKey = null;
		signIn = currentSignIn();
		if (unsaved.length && loadedKey) {
			const keys = new Set(unsaved.map((entry) => `${entry.kind}:${entry.id}`));
			commit([...unsaved, ...items.filter((entry) => !keys.has(`${entry.kind}:${entry.id}`))]);
		}
		watch();
		resend();
		hydrate();
	}

	function clearAtBoundary(purgeStorage: boolean) {
		const previousKey = loadedKey ?? currentKey();
		hydratedKey = resentKey = null;
		loadedKey = null;
		attempted = false;
		items = [];
		legacy = [];
		if (purgeStorage) {
			if (previousKey) {
				try { browserStorage('local')?.removeItem(previousKey); } catch {}
			}
			clearSnapshot(browserStorage('session'));
		}
	}

	function watch() {
		if (watching || typeof window === 'undefined') return;
		watching = true;
		listener.onSwitch((reason) => {
			clearAtBoundary(reason !== 'fence');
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

	const signedInAgain = () => signIn !== knownSignIn();

	let scoping: Promise<string | undefined> | undefined;
	const ensureScope = () =>
		(scoping ??= import('./scope.js').then((scope) => scope.ensureLibraryScope()).finally(() => (scoping = undefined)));

	function commit(next: SavedItem[]) {
		items = next.slice(0, MAX_SAVED_ITEMS);
		if (!loadedKey) return void ensureScope().then(sync, () => {});
		store();
	}

	function store() {
		if (!loadedKey) return;
		try {
			const stored = [...items, ...legacy.map(({ id, title, trackIds }) => ({ kind: 'playlist', id, title, trackIds }))];
			browserStorage('local')?.setItem(loadedKey, JSON.stringify(stored));
			if (signIn) browserStorage('session')?.setItem(SIGN_IN_KEY, signIn);
		} catch {}
	}

	function dropLegacy(ids: readonly string[]) {
		sync();
		legacy = legacy.filter((playlist) => !ids.includes(playlist.id));
		store();
		const key = loadedKey;
		const by = signIn;
		const gate = ready;
		writes = writes.then(() => gate).then(async () => {
			if (!key || loadedKey !== key) return;
			try {
				const api = await client(by);
				for (const id of ids.filter((entry) => UUID.test(entry))) await api.deleteMemberLibraryItem('playlist', id);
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
	}

	let attempted = false;
	function acquire() {
		if (loadedKey || attempted || typeof window === 'undefined') return;
		attempted = true;
		const retry = () => void (attempted = false);
		void ensureScope().then(() => (currentKey() ? sync() : retry()), retry);
	}

	/** Speaks for the member who signed in as `by`, or not at all. */
	async function client(by: string | null): Promise<ApiClient> {
		const owner = listener.current?.isCurrent() ? listener.current : await listener.acquire();
		if (knownSignIn() !== by) throw new Error('Another sign-in');
		// The browser took too long to tell whether anyone is signing in. Nothing was refused, so this counts as no answer.
		if (!owner) throw new TypeError('No account session');
		return owner.api;
	}

	function hydrate() {
		const key = loadedKey;
		if (!key || key === hydratedKey || typeof window === 'undefined') return;
		hydratedKey = key;
		touched = false;
		const by = signIn;
		const queued = writes;
		const session = browserStorage('session');
		const imported = `${IMPORTED_KEY}.${key}`;
		ready = (async () => {
			try {
				await queued;
				const api = await client(by);
				let rows = await api.getMemberLibrary();
				if (!session?.getItem(imported)) {
					const held = new Set(rows.map((entry) => `${entry.kind}:${entry.id}`));
					const choices = readChoices(by);
					const missing = items.map((entry) => ({ ...entry, id: norm(entry.id) }))
						.filter((entry) => importable(entry) && !held.has(`${entry.kind}:${entry.id}`) && choices[`${entry.kind}:${entry.id}`]?.item !== null);
					for (const batch of importBatches(missing.map((entry) => ({ kind: entry.kind, id: entry.id, saved_at: entry.savedAt, ...toWire(entry) })))) {
						rows = await api.importMemberLibrary(batch);
					}
					session?.setItem(imported, '1');
				}
				if (loadedKey !== key || signIn !== by) return;
				if (touched) {
					hydratedKey = null;
					hydrate();
				} else {
					const list = fromWire(rows);
					const synced = new Set(list.legacy.map((playlist) => playlist.id));
					legacy = [...list.legacy, ...legacy.filter((playlist) => !synced.has(playlist.id))];
					commit(list.items);
				}
			} catch (cause) {
				if (cause instanceof ApiError && cause.status === 401 && loadedKey === key) {
					clearAtBoundary(true);
					return;
				}
				if (hydratedKey === key) hydratedKey = null;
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
		const choices = readChoices(signIn);
		for (const [name, sent] of Object.entries(readOwed(signIn))) {
			const [kind, id = ''] = name.split(':') as [SavedKind, string?];
			const choice = choices[name];
			if (!choice || !KINDS.includes(kind) || !UUID.test(id) || (choice.done && !sent)) {
				owe(signIn, name);
				continue;
			}
			show(kind, id, choice.item);
			push(kind, id, choice, (api) => sendChoice(api, kind, id, choice));
		}
	}

	async function sendChoice(api: ApiClient, kind: SavedKind, id: string, { item, pinned }: Choice) {
		if (!item) return api.deleteMemberLibraryItem(kind, id);
		await api.putMemberLibraryItem(kind, id, toWire(item));
		if (pinned !== undefined) await api.pinMemberLibraryItem(kind, id, pinned);
	}

	/** Browsers cancel requests when a page is left, some before they tell the page. So one that got no answer is sent once more, and for as long as the page may be going. */
	async function deliver(by: string | null, visit: number, send: (api: ApiClient) => Promise<unknown>) {
		for (let again = false; ; again = true) {
			try {
				return await send(await client(by));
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
	function choose(kind: SavedKind, id: string, item: SavedItem | null, pinned: boolean | undefined, before: SavedItem | undefined, send: (api: ApiClient) => Promise<unknown>) {
		const name = `${kind}:${id}`;
		const last = readChoices(signIn)[name];
		const choice: Choice = { id: `${page}.${++chosen}`, item, pinned: pinned ?? (last?.done ? undefined : last?.pinned) };
		keepChoice(signIn, name, choice);
		push(kind, id, choice, send, before, last?.id.startsWith(page) ? undefined : last);
	}

	/** Brings the account to the latest choice about an item: `own`, or one that another tab makes meanwhile. A refused `own` gives way to `before` and `last`. */
	function push(kind: SavedKind, id: string, own: Choice, send: (api: ApiClient) => Promise<unknown>, before?: SavedItem, last?: Choice) {
		const key = loadedKey;
		const by = signIn;
		const visit = leaves;
		const name = `${kind}:${id}`;
		const applied = items.find(sameItem(kind, id));
		const latest = () => readChoices(by)[name] ?? own;
		const elsewhere = (choice: Choice) => choice.id !== own.id && !choice.id.startsWith(page);
		owe(by, name, !!readOwed(by)[name]);
		touched = true;
		// Without a key the tab first asks for one. If it gets one, `resend` takes over. If not, the change is sent without it.
		const gate = key ? ready : ensureScope().then(sync, () => {});
		writes = writes.then(() => gate).then(async () => {
			let settled = '';
			let refused = false;
			while (!refused) {
				if (loadedKey !== key || leaves !== visit) return;
				const choice = latest();
				const other = elsewhere(choice);
				if (other ? choice.id === settled || (choice.done && !readOwed(by)[name]) : settled) break;
				const sending = other ? choice : own;
				owe(by, name, true);
				try {
					await deliver(by, visit, other ? (api) => sendChoice(api, kind, id, choice) : send);
					settled = sending.id;
				} catch (cause) {
					const here = await stays(visit);
					if (loadedKey !== key || by !== knownSignIn()) return sync();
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
					if (items.find(sameItem(kind, id)) === applied) {
						const rest = items.filter((entry) => !sameItem(kind, id)(entry));
						commit(before ? [before, ...rest] : rest);
					}
					const previous = other ? undefined : last;
					if (now.id === sending.id) keepChoice(by, name, previous);
					if (now.id === sending.id && cause instanceof TypeError) unanswered.unshift({ at: Date.now(), restore: () => {
						if (by !== knownSignIn() || readChoices(by)[name]?.id !== previous?.id) return;
						keepChoice(by, name, sending);
						owe(by, name, true);
					} });
					pushToast(failure(cause));
				}
			}
			const choice = latest();
			if (choice.id === settled) keepChoice(by, name, { ...choice, done: true });
			owe(by, name, choice.id === own.id || elsewhere(choice) ? undefined : false);
			if (loadedKey !== key || !(refused || elsewhere(choice))) return;
			hydratedKey = null;
			sync();
		});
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
		choose(item.kind, id, item, item.pinnedAt ? true : undefined, existing, (api) => api.putMemberLibraryItem(item.kind, id, toWire(item)));
	}

	function remove(kind: SavedKind, rawId: string) {
		sync();
		const id = norm(rawId);
		const existing = items.find(sameItem(kind, id));
		commit(items.filter((entry) => !sameItem(kind, id)(entry)));
		if (existing) choose(kind, id, null, false, existing, (api) => api.deleteMemberLibraryItem(kind, id));
	}

	function pin(kind: SavedKind, rawId: string, pinned: boolean, explicitOwner?: ListenerOwner | null) {
		const owner = explicitOwner ?? untrack(() => listener.current);
		if (owner && !owner.ensureCurrent()) return;
		sync();
		const id = norm(rawId);
		const existing = items.find(sameItem(kind, id));
		if (!existing) return;
		const { pinnedAt: _, ...rest } = existing;
		const item: SavedItem = { ...rest, ...(pinned && { pinnedAt: Date.now() }) };
		commit(items.map((entry) => (entry === existing ? item : entry)));
		choose(kind, id, item, pinned, existing, (api) => api.pinMemberLibraryItem(kind, id, pinned));
	}

	/** Whether the account ends up with the member's choice. */
	async function arrives(kind: SavedKind, id: string, kept: boolean): Promise<boolean> {
		const by = signIn;
		if (!loadedKey) await ensureScope().then(sync, () => {});
		await writes;
		const choice = readChoices(by)[`${kind}:${id}`];
		return !!choice?.done && !!choice.item === kept;
	}

	async function saveFor(owner: ListenerOwner, target: SavedTarget): Promise<boolean> {
		if (!owner.isCurrent()) return false;
		sync();
		const id = norm(target.id);
		if (items.some(sameItem(target.kind, id))) return true;
		upsert(target);
		return arrives(target.kind, id, true);
	}

	async function removeFor(owner: ListenerOwner, kind: SavedKind, rawId: string): Promise<boolean> {
		if (!owner.ensureCurrent()) return false;
		sync();
		const id = norm(rawId);
		if (!items.some(sameItem(kind, id))) return true;
		remove(kind, id);
		return arrives(kind, id, false);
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
		dropLegacy,
		settled: () => ready.then(() => undefined),
		list: (kind?: SavedKind) => (kind ? items.filter((entry) => entry.kind === kind) : [...items]),
		has,
		toggle(item: SavedTarget) {
			sync();
			if (has(item.kind, item.id)) {
				remove(item.kind, item.id);
				return false;
			}
			upsert(item);
			return true;
		},
		saveFor,
		removeFor,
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
