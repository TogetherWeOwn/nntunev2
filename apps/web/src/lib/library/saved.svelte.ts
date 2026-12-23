import { untrack } from 'svelte';
import { ApiError, type ApiClient, type MemberLibraryItem, type MemberLibraryWrite } from '../api/client.js';
import { AUTH_GENERATION_KEY, currentSignIn } from '../auth-fence.js';
import { listener, type ListenerOwner } from '../listener/index.svelte.js';
import { pushToast } from '../shell/toasts.js';
import {
	browserStorage,
	clearSnapshot,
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
/** The sign-in that made the list this tab stored. */
const SIGN_IN_KEY = 'nntune.library.saved-sign-in.v1';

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
const knownSignIn = () => browserStorage('local')?.getItem(AUTH_GENERATION_KEY) ?? null;

function createSavedStore() {
	let items = $state.raw<SavedItem[]>([]);
	let legacy = $state.raw<LegacyPlaylist[]>([]);
	let loadedKey: string | null = null;
	let watching = false;
	/** The sign-in that `items` and every change to them belong to. The tab's key outlives it when someone signs in from another tab. */
	let signIn: string | null = null;
	let hydratedKey: string | null = null;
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
			const session = browserStorage('session'), local = browserStorage('local');
			const own = (session?.getItem(SIGN_IN_KEY) ?? null) === knownSignIn();
			if (signedInAgain()) hydratedKey = null;
			signIn = currentSignIn();
			if (signIn) session?.setItem(SIGN_IN_KEY, signIn);
			if (loadedKey && own) ({ items, legacy } = parseStored(local?.getItem(loadedKey) ?? null));
			else if (loadedKey) local?.removeItem(loadedKey);
		} catch {}
		if (unsaved.length && loadedKey) {
			const keys = new Set(unsaved.map((entry) => `${entry.kind}:${entry.id}`));
			commit([...unsaved, ...items.filter((entry) => !keys.has(`${entry.kind}:${entry.id}`))]);
		}
		watch();
		hydrate();
	}

	function clearAtBoundary(purgeStorage: boolean) {
		const previousKey = loadedKey ?? currentKey();
		hydratedKey = null;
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
	}

	const signedInAgain = () => signIn !== knownSignIn();

	let scoping: Promise<string | undefined> | undefined;
	const ensureScope = () =>
		(scoping ??= import('./scope.js').then((scope) => scope.ensureLibraryScope()).finally(() => (scoping = undefined)));
	const ensureScopeFor = (owner: ListenerOwner) =>
		import('./scope.js').then((scope) => scope.ensureLibraryScopeFor(owner));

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
		else hydrate();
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
		if (!owner || knownSignIn() !== by) throw new Error('No account session');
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
					const missing = items.map((entry) => ({ ...entry, id: norm(entry.id) })).filter((entry) => importable(entry) && !held.has(`${entry.kind}:${entry.id}`));
					for (const batch of importBatches(missing.map((entry) => ({ kind: entry.kind, id: entry.id, saved_at: entry.savedAt, ...toWire(entry) })))) {
						rows = await api.importMemberLibrary(batch);
					}
					session?.setItem(imported, '1');
				}
				if (loadedKey !== key || signIn !== by) return;
				if (touched) hydratedKey = null;
				else {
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

	function push(kind: SavedKind, id: string, before: SavedItem | undefined, send: (api: ApiClient) => Promise<unknown>) {
		const key = loadedKey;
		if (!key) return;
		touched = true;
		const by = signIn;
		const applied = items.find(sameItem(kind, id));
		const gate = ready;
		writes = writes.then(() => gate).then(async () => {
			if (loadedKey !== key) return;
			try {
				await send(await client(by));
			} catch (cause) {
				if (loadedKey !== key || by !== knownSignIn()) return sync();
				hydratedKey = null;
				if (items.find(sameItem(kind, id)) === applied) {
					const rest = items.filter((entry) => !sameItem(kind, id)(entry));
					commit(before ? [before, ...rest] : rest);
				}
				pushToast(failure(cause));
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
		push(item.kind, id, existing, (api) => api.putMemberLibraryItem(item.kind, id, toWire(item)));
	}

	function remove(kind: SavedKind, rawId: string) {
		sync();
		const id = norm(rawId);
		const existing = items.find(sameItem(kind, id));
		commit(items.filter((entry) => !sameItem(kind, id)(entry)));
		if (existing) push(kind, id, existing, (api) => api.deleteMemberLibraryItem(kind, id));
	}

	function pin(kind: SavedKind, rawId: string, pinned: boolean, explicitOwner?: ListenerOwner | null) {
		const owner = explicitOwner ?? untrack(() => listener.current);
		if (owner && !owner.ensureCurrent()) return;
		sync();
		const id = norm(rawId);
		const existing = items.find(sameItem(kind, id));
		if (!existing) return;
		const { pinnedAt: _, ...rest } = existing;
		commit(items.map((entry) => (entry === existing ? { ...rest, ...(pinned && { pinnedAt: Date.now() }) } : entry)));
		push(kind, id, existing, (api) => api.pinMemberLibraryItem(kind, id, pinned));
	}

	async function prepareOwner(owner: ListenerOwner): Promise<boolean> {
		if (!owner.isCurrent()) return false;
		if (!currentKey()) await ensureScopeFor(owner).catch(() => undefined);
		if (!owner.isCurrent()) return false;
		if (currentKey()) {
			sync();
			await ready;
		}
		return owner.isCurrent();
	}

	async function saveFor(owner: ListenerOwner, target: SavedTarget): Promise<boolean> {
		const prepared = await prepareOwner(owner);
		if (!prepared || !owner.isCurrent()) return false;
		const id = norm(target.id);
		if (items.some(sameItem(target.kind, id))) return true;
		if (items.length >= MAX_SAVED_ITEMS) {
			pushToast(LIBRARY_FULL);
			return false;
		}
		const item: SavedItem = {
			kind: target.kind, id, title: target.title, subtitle: target.subtitle, artPath: target.artPath, savedAt: Date.now()
		};
		touched = true;
		items = [item, ...items].slice(0, MAX_SAVED_ITEMS);
		store();
		const gate = ready;
		let ok = false;
		const run = writes.then(() => gate).then(async () => {
			if (!owner.isCurrent()) return;
			try {
				await owner.api.putMemberLibraryItem(item.kind, id, toWire(item));
				ok = true;
			} catch (cause) {
				if (!owner.isCurrent()) return;
				hydratedKey = null;
				if (items.find(sameItem(item.kind, id)) === item) {
					items = items.filter((entry) => !sameItem(item.kind, id)(entry));
					store();
				}
				pushToast(failure(cause));
			}
		});
		writes = run;
		await run;
		return ok;
	}

	async function removeFor(owner: ListenerOwner, kind: SavedKind, rawId: string): Promise<boolean> {
		if (!owner.ensureCurrent()) return false;
		const prepared = await prepareOwner(owner);
		if (!prepared || !owner.isCurrent()) return false;
		const id = norm(rawId);
		const existing = items.find(sameItem(kind, id));
		if (!existing) return true;
		touched = true;
		items = items.filter((entry) => !sameItem(kind, id)(entry));
		store();
		const gate = ready;
		let ok = false;
		const run = writes.then(() => gate).then(async () => {
			if (!owner.isCurrent()) return;
			try {
				await owner.api.deleteMemberLibraryItem(kind, id);
				ok = true;
			} catch (cause) {
				if (!owner.isCurrent()) return;
				hydratedKey = null;
				if (!items.some(sameItem(kind, id))) {
					items = [existing, ...items].slice(0, MAX_SAVED_ITEMS);
					store();
				}
				pushToast(failure(cause));
			}
		});
		writes = run;
		await run;
		return ok;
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
