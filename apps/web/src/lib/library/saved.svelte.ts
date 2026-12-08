import { AUTH_GENERATION_KEY } from '../auth-fence.js';
import { subscribeLocalAuthTransition } from '../auth-transition.js';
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
	trackIds?: string[];
}

export const MAX_SAVED_ITEMS = 500;
const MAX_STORED_BYTES = 2 * 1024 * 1024;
const KINDS: readonly string[] = ['album', 'artist', 'playlist'];

const isText = (value: unknown): value is string => typeof value === 'string';

function parseItem(value: unknown): SavedItem | null {
	if (!value || typeof value !== 'object') return null;
	const { kind, id, title, subtitle, artPath, savedAt, trackIds } = value as Record<string, unknown>;
	if (!isText(kind) || !KINDS.includes(kind) || !isText(id) || !id || !isText(title) || !isText(subtitle)) return null;
	if (artPath !== null && !(isText(artPath) && artPath.startsWith('/') && !artPath.startsWith('//'))) return null;
	if (typeof savedAt !== 'number' || !Number.isFinite(savedAt)) return null;
	if (trackIds !== undefined && !(Array.isArray(trackIds) && trackIds.every(isText))) return null;
	return { kind: kind as SavedKind, id, title, subtitle, artPath, savedAt, ...(trackIds && { trackIds }) };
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

const currentKey = () => libraryContextKey(browserStorage('session'), LIBRARY_SAVED_KEY);
const authGeneration = () => browserStorage('local')?.getItem(AUTH_GENERATION_KEY) ?? undefined;

function createSavedStore() {
	let items = $state.raw<SavedItem[]>([]);
	let loadedKey: string | null = null;
	let watching = false;
	let unsavedGeneration: string | undefined;

	// Changes made before the tab has an account context only exist in memory; `adopt` keeps
	// them when the first context appears under the same auth generation (a page restored from
	// the back/forward cache can miss the transition signal). A transition always drops them.
	function reload(adopt = false) {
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

	function commit(next: SavedItem[]) {
		items = next.slice(0, MAX_SAVED_ITEMS);
		if (!loadedKey) {
			// Loaded on use: it needs the app environment, which shared components and first loads skip.
			return void import('./scope.js').then(async (scope) => {
				unsavedGeneration ??= await scope.ensureLibraryScope();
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
	}

	function upsert(item: Omit<SavedItem, 'savedAt'>) {
		sync();
		const existing = items.find((entry) => entry.kind === item.kind && entry.id === item.id);
		if (existing) {
			commit(items.map((entry) => (entry === existing ? { ...item, savedAt: existing.savedAt } : entry)));
		} else {
			commit([{ ...item, savedAt: Date.now() }, ...items]);
		}
	}

	function remove(kind: SavedKind, id: string) {
		sync();
		commit(items.filter((entry) => entry.kind !== kind || entry.id !== id));
	}

	const has = (kind: SavedKind, id: string) => items.some((entry) => entry.kind === kind && entry.id === id);

	reload();

	return {
		get items(): SavedItem[] {
			return items;
		},
		list: (kind?: SavedKind) => (kind ? items.filter((entry) => entry.kind === kind) : [...items]),
		has,
		toggle(item: Omit<SavedItem, 'savedAt'>) {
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
		reload: () => reload(),
		sync
	};
}

export const saved = createSavedStore();
