import type { ApiClient, MemberLibrary, MemberLibraryItem, MemberLibraryWrite } from '../api/client.js';
import { AUTH_GENERATION_KEY, AUTH_LOCK, observeAccountSession, type AccountSession } from '../auth-fence.js';
import { subscribeLocalAuthTransition } from '../auth-transition.js';
import { pushToast } from '../shell/toasts.js';
import {
	browserStorage,
	LIBRARY_AUTH_TRANSITION_KEY,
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
const authGeneration = () => browserStorage('local')?.getItem(AUTH_GENERATION_KEY) ?? undefined;

function createSavedStore() {
	let items = $state.raw<SavedItem[]>([]);
	let legacy = $state.raw<LegacyPlaylist[]>([]);
	let loadedKey: string | null = null;
	/** The sign-in that what is loaded belongs to. */
	let signIn: string | null = null;
	let watching = false;
	let unsavedGeneration: string | undefined;
	let hydratedKey: string | null = null;
	let ready: Promise<unknown> = Promise.resolve();
	let writes: Promise<unknown> = Promise.resolve();
	let touched = false;
	let edits = $state.raw<ReadonlyMap<string, Edit>>(new Map());
	let clock = 0;
	const account = observeAccountSession(() => (hydratedKey = null));

	function reload(adopt = false) {
		if (!adopt) attempted = false;
		const sameAccount = unsavedGeneration === undefined || unsavedGeneration === authGeneration();
		const unsaved = adopt && !loadedKey && sameAccount ? items : [];
		const key = currentKey();
		if (!key || key !== loadedKey) edits = new Map();
		loadedKey = key;
		signIn = loadedKey && libraryScopeBinding(browserStorage('session'));
		if (loadedKey || !adopt) unsavedGeneration = undefined;
		try {
			({ items, legacy } = loadedKey ? parseStored(browserStorage('local')?.getItem(loadedKey) ?? null) : { items: [], legacy: [] });
		} catch {
			items = [];
			legacy = [];
		}
		legacy = legacy.filter((playlist) => !playlist.signIn || playlist.signIn === signIn);
		if (legacy.length) store();
		if (unsaved.length && loadedKey) {
			const keys = new Set(unsaved.map((entry) => `${entry.kind}:${entry.id}`));
			commit([...unsaved, ...items.filter((entry) => !keys.has(`${entry.kind}:${entry.id}`))]);
		}
		watch();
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
	}

	let scoping: Promise<string | undefined> | undefined;
	const ensureScope = () =>
		(scoping ??= import('./scope.js').then((scope) => scope.ensureLibraryScope()).finally(() => (scoping = undefined)));

	function commit(next: SavedItem[]) {
		items = next.slice(0, MAX_SAVED_ITEMS);
		if (!loadedKey) {
			return void ensureScope().then((generation) => {
				unsavedGeneration ??= generation;
				sync();
			}, () => {});
		}
		store();
	}

	function store() {
		if (!loadedKey) return;
		const local = browserStorage('local'), playlists = legacy.map((playlist) => storedLegacy({ ...playlist, ...(signIn && { signIn }) }, 'playlist'));
		try {
			local?.setItem(loadedKey, JSON.stringify([...items, ...playlists]));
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
		else hydrate();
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

	async function client() {
		account.prepare();
		const owner = await account.capture();
		if (!owner) throw new Error('No account session');
		return (await import('./saved-account.js')).accountApi(owner);
	}

	function hydrate() {
		const key = loadedKey;
		if (!key || key === hydratedKey || typeof window === 'undefined') return;
		hydratedKey = key;
		touched = false;
		const queued = writes, mine = signIn;
		const session = browserStorage('session');
		const imported = `${IMPORTED_KEY}.${key}`;
		// The import below sends what only this device holds.
		const unsent = session?.getItem(imported) ? [] : items;
		const owner = unsent.length ? account.capture() : undefined;
		const sending = unsent.map((item) => begin(item, item, owner));
		ready = (async () => {
			try {
				await queued;
				const api = await client();
				let { items: rows, signIn: of } = own(await api.getMemberLibrary(), mine);
				if (!session?.getItem(imported)) {
					const held = new Set(rows.map((entry) => `${entry.kind}:${entry.id}`));
					const missing = items.map((entry) => ({ ...entry, id: norm(entry.id) })).filter((entry) => importable(entry) && !held.has(`${entry.kind}:${entry.id}`));
					for (const batch of importBatches(missing.map((entry) => ({ kind: entry.kind, id: entry.id, saved_at: entry.savedAt, ...toWire(entry) })))) {
						if (!mine) throw new Error('No proof of whose these are');
						({ items: rows, signIn: of } = own(await api.importMemberLibrary(batch, mine), mine));
					}
					session?.setItem(imported, '1');
				}
				if (loadedKey !== key || currentKey() !== key) return;
				if (touched) hydratedKey = null;
				else {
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

	function push(kind: SavedKind, id: string, before: SavedItem | undefined, send: (api: ApiClient, signIn: string | null) => Promise<unknown>) {
		const edit = begin({ kind, id }, before);
		const key = loadedKey, mine = signIn;
		if (!key) return;
		touched = true;
		const applied = items.find(sameItem(kind, id));
		const gate = ready;
		writes = writes.then(() => gate).then(async () => {
			if (loadedKey !== key) return;
			try {
				await send(await client(), mine);
				edit.before = applied;
				end(edit);
			} catch (cause) {
				end(edit);
				if (loadedKey !== key) return;
				hydratedKey = null;
				if (!edit.open) {
					const rest = items.filter((entry) => !sameItem(kind, id)(entry));
					commit(edit.before ? [edit.before, ...rest] : rest);
				}
				pushToast(failure(cause));
				if (otherSignIn(cause)) await recheck();
			}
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
		push(item.kind, id, existing, (api, signIn) => api.putMemberLibraryItem(item.kind, id, toWire(item), signIn));
	}

	function remove(kind: SavedKind, rawId: string) {
		sync();
		const id = norm(rawId);
		const existing = items.find(sameItem(kind, id));
		commit(items.filter((entry) => !sameItem(kind, id)(entry)));
		if (existing) push(kind, id, existing, (api, signIn) => api.deleteMemberLibraryItem(kind, id, signIn));
	}

	function pin(kind: SavedKind, rawId: string, pinned: boolean) {
		sync();
		const id = norm(rawId);
		const existing = items.find(sameItem(kind, id));
		if (!existing) return;
		const { pinnedAt: _, ...rest } = existing;
		commit(items.map((entry) => (entry === existing ? { ...rest, ...(pinned && { pinnedAt: Date.now() }) } : entry)));
		push(kind, id, existing, (api, signIn) => api.pinMemberLibraryItem(kind, id, pinned, signIn));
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
