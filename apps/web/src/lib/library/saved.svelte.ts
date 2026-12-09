import type { ApiClient, MemberLibraryItem, MemberLibraryWrite } from '../api/client.js';
import { AUTH_GENERATION_KEY, observeAccountSession } from '../auth-fence.js';
import { subscribeLocalAuthTransition } from '../auth-transition.js';
import { pushToast } from '../shell/toasts.js';
import {
	browserStorage,
	LIBRARY_AUTH_TRANSITION_KEY,
	LIBRARY_SAVED_KEY,
	libraryContextKey
} from './cache.js';

export type SavedKind = 'album' | 'artist' | 'playlist';

export interface SavedItem {
	kind: SavedKind;
	id: string;
	title: string;
	subtitle: string;
	artPath: string | null;
	savedAt: number;
	/** When the member pinned it to the top of their library; absent when not pinned. */
	pinnedAt?: number;
	trackIds?: string[];
}

export type SavedTarget = Omit<SavedItem, 'savedAt' | 'pinnedAt'>;

export const MAX_SAVED_ITEMS = 500;
export const MAX_PLAYLIST_TRACKS = 2000;
const MAX_STORED_BYTES = 2 * 1024 * 1024;
const KINDS: readonly string[] = ['album', 'artist', 'playlist'];

const isText = (value: unknown): value is string => typeof value === 'string';

function parseItem(value: unknown): SavedItem | null {
	if (!value || typeof value !== 'object') return null;
	const { kind, id, title, subtitle, artPath, savedAt, pinnedAt, trackIds } = value as Record<string, unknown>;
	if (!isText(kind) || !KINDS.includes(kind) || !isText(id) || !id || !isText(title) || !isText(subtitle)) return null;
	if (artPath !== null && !(isText(artPath) && artPath.startsWith('/') && !artPath.startsWith('//'))) return null;
	if (typeof savedAt !== 'number' || !Number.isFinite(savedAt)) return null;
	if (pinnedAt !== undefined && (typeof pinnedAt !== 'number' || !Number.isFinite(pinnedAt))) return null;
	if (trackIds !== undefined && !(Array.isArray(trackIds) && trackIds.every(isText))) return null;
	return { kind: kind as SavedKind, id, title, subtitle, artPath, savedAt, ...(pinnedAt && { pinnedAt }), ...(trackIds && { trackIds }) };
}

function parseStored(raw: string | null): SavedItem[] {
	if (!raw || raw.length > MAX_STORED_BYTES) return [];
	try {
		const parsed: unknown = JSON.parse(raw);
		if (!Array.isArray(parsed) || parsed.length > MAX_SAVED_ITEMS) return [];
		const seen = new Set<string>();
		return parsed.flatMap((entry) => {
			const item = parseItem(entry);
			if (!item || seen.has(`${item.kind}:${item.id}`)) return [];
			seen.add(`${item.kind}:${item.id}`);
			return [item];
		});
	} catch {
		return [];
	}
}

const UUID = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/;
// Albums and artists are stored by lowercase MusicBrainz id, whatever case the page URL used.
const norm = (kind: SavedKind, id: string) => (kind === 'playlist' ? id : id.toLowerCase());
const sameItem = (kind: SavedKind, id: string) => (entry: SavedItem) => entry.kind === kind && entry.id === id;
const IMPORTED_KEY = 'nntune.library.saved-imported.v1';

const fromWire = (row: MemberLibraryItem): SavedItem => ({
	kind: row.kind, id: row.id, title: row.title, subtitle: row.subtitle, artPath: row.art_path, savedAt: row.saved_at,
	...(row.pinned_at && { pinnedAt: row.pinned_at }), ...(row.track_ids && { trackIds: row.track_ids })
});

const toWire = (item: SavedItem): MemberLibraryWrite => ({
	title: item.title.slice(0, 300),
	subtitle: item.subtitle.slice(0, 300),
	art_path: item.artPath && item.artPath.length <= 512 ? item.artPath : null,
	...(item.kind === 'playlist' && { track_ids: (item.trackIds ?? []).filter((id) => id.length <= 128).slice(0, MAX_PLAYLIST_TRACKS) })
});

/** Only what the account would accept; one bad row must not sink the whole import. */
const importable = (item: SavedItem) => item.title !== '' && item.title.length <= 300 && UUID.test(item.id);

const LIBRARY_FULL = 'Your library is full. Remove something to save more.';
const failure = (cause: unknown) =>
	(cause as { code?: unknown } | null)?.code === 'library_full' ? LIBRARY_FULL : 'Could not update your library. Try again.';

// The account refuses an import body over 320 KiB, so a library full of long playlists goes up in parts.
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
	let loadedKey: string | null = null;
	let watching = false;
	let unsavedGeneration: string | undefined;
	// The account copy is read once per local context; writes queue behind that read and each other.
	let hydratedKey: string | null = null;
	let ready: Promise<unknown> = Promise.resolve();
	let writes: Promise<unknown> = Promise.resolve();
	let touched = false;
	const account = observeAccountSession(() => (hydratedKey = null));

	// Changes made before the tab has an account context only exist in memory; `adopt` keeps
	// them when the first context appears under the same auth generation (a page restored from
	// the back/forward cache can miss the transition signal). A transition always drops them.
	function reload(adopt = false) {
		if (!adopt) attempted = false;
		const sameAccount = unsavedGeneration === undefined || unsavedGeneration === authGeneration();
		const unsaved = adopt && !loadedKey && sameAccount ? items : [];
		loadedKey = currentKey();
		if (loadedKey || !adopt) unsavedGeneration = undefined;
		try {
			items = loadedKey ? parseStored(browserStorage('local')?.getItem(loadedKey) ?? null) : [];
		} catch {
			items = [];
		}
		if (unsaved.length && loadedKey) {
			const keys = new Set(unsaved.map((entry) => `${entry.kind}:${entry.id}`));
			commit([...unsaved, ...items.filter((entry) => !keys.has(`${entry.kind}:${entry.id}`))]);
		}
		watch();
		hydrate();
	}

	// An auth boundary revokes the context; both same-tab and cross-tab signals re-read it.
	function watch() {
		if (watching || typeof window === 'undefined') return;
		watching = true;
		subscribeLocalAuthTransition(() => reload());
		window.addEventListener?.('storage', (event) => {
			if (event.key === LIBRARY_AUTH_TRANSITION_KEY) reload();
		});
	}

	// Loaded on use: it needs the app environment, which shared components and first loads skip.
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
		try {
			browserStorage('local')?.setItem(loadedKey, JSON.stringify(items));
		} catch {
			// Quota or privacy mode: memory stays authoritative for this visit.
		}
	}

	function sync() {
		if (currentKey() !== loadedKey) reload(true);
		else hydrate();
	}

	// A browser with no device scope yet (a new tab or device) gets one here, so the account copy loads
	// without waiting for a save. Only the Library page asks: every other page would add a request.
	// A failed or signed-out attempt may run again on the next visit.
	let attempted = false;
	function acquire() {
		if (loadedKey || attempted || typeof window === 'undefined') return;
		attempted = true;
		const retry = () => void (attempted = false);
		void ensureScope().then(() => void (currentKey() ? reload(true) : retry()), retry);
	}

	async function client() {
		account.prepare();
		const owner = await account.capture();
		if (!owner) throw new Error('No account session');
		// Loaded on use: the API client and app environment stay out of every page that only reads the list.
		return (await import('./saved-account.js')).accountApi(owner);
	}

	// Signed in means a local context exists. The account copy replaces the local one, after the
	// first read per context sends up whatever only this device had. A failed read is retried on the
	// next sync and leaves the local copy as it was.
	function hydrate() {
		const key = loadedKey;
		if (!key || key === hydratedKey || typeof window === 'undefined') return;
		hydratedKey = key;
		touched = false;
		const queued = writes;
		const session = browserStorage('session');
		const imported = `${IMPORTED_KEY}.${key}`;
		ready = (async () => {
			try {
				await queued;
				const api = await client();
				let list = (await api.getMemberLibrary()).map(fromWire);
				if (!session?.getItem(imported)) {
					const held = new Set(list.map((entry) => `${entry.kind}:${entry.id}`));
					const missing = items.map((entry) => ({ ...entry, id: norm(entry.kind, entry.id) })).filter((entry) => importable(entry) && !held.has(`${entry.kind}:${entry.id}`));
					for (const batch of importBatches(missing.map((entry) => ({ kind: entry.kind, id: entry.id, saved_at: entry.savedAt, ...toWire(entry) })))) {
						list = (await api.importMemberLibrary(batch)).map(fromWire);
					}
					session?.setItem(imported, '1');
				}
				if (loadedKey !== key) return;
				// An edit made while the read was out is newer than it; read again after that edit is sent.
				if (touched) hydratedKey = null;
				else commit(list);
			} catch {
				if (hydratedKey === key) hydratedKey = null;
			}
		})();
	}

	// Sends the change to the account after the read above and the writes before it. A refusal puts
	// the item back as it was and says so; the next sync reads the account copy again.
	function push(kind: SavedKind, id: string, before: SavedItem | undefined, send: (api: ApiClient) => Promise<unknown>) {
		const key = loadedKey;
		if (!key) return;
		touched = true;
		const applied = items.find(sameItem(kind, id));
		const gate = ready;
		writes = writes.then(() => gate).then(async () => {
			if (loadedKey !== key) return;
			try {
				await send(await client());
			} catch (cause) {
				if (loadedKey !== key) return;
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
		const id = norm(target.kind, target.id);
		const existing = items.find(sameItem(target.kind, id));
		if (!existing && items.length >= MAX_SAVED_ITEMS) return void pushToast(LIBRARY_FULL);
		const item: SavedItem = {
			kind: target.kind, id, title: target.title, subtitle: target.subtitle, artPath: target.artPath,
			...(target.trackIds && { trackIds: target.trackIds }),
			savedAt: existing?.savedAt ?? Date.now(), ...(existing?.pinnedAt && { pinnedAt: existing.pinnedAt })
		};
		commit(existing ? items.map((entry) => (entry === existing ? item : entry)) : [item, ...items]);
		push(item.kind, id, existing, (api) => api.putMemberLibraryItem(item.kind, id, toWire(item)));
	}

	function remove(kind: SavedKind, rawId: string) {
		sync();
		const id = norm(kind, rawId);
		const existing = items.find(sameItem(kind, id));
		commit(items.filter((entry) => !sameItem(kind, id)(entry)));
		if (existing) push(kind, id, existing, (api) => api.deleteMemberLibraryItem(kind, id));
	}

	function pin(kind: SavedKind, rawId: string, pinned: boolean) {
		sync();
		const id = norm(kind, rawId);
		const existing = items.find(sameItem(kind, id));
		if (!existing) return;
		const { pinnedAt: _, ...rest } = existing;
		commit(items.map((entry) => (entry === existing ? { ...rest, ...(pinned && { pinnedAt: Date.now() }) } : entry)));
		push(kind, id, existing, (api) => api.pinMemberLibraryItem(kind, id, pinned));
	}

	const has = (kind: SavedKind, id: string) => items.some(sameItem(kind, norm(kind, id)));

	reload();

	return {
		get items(): SavedItem[] {
			return items;
		},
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
		isPinned: (kind: SavedKind, id: string) => items.some((entry) => sameItem(kind, norm(kind, id))(entry) && !!entry.pinnedAt),
		reload: () => reload(),
		sync,
		acquire
	};
}

export const saved = createSavedStore();
