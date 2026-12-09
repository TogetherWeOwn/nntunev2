import { openedKey, type Opened } from '../library/opened.js';
import type { SavedItem, SavedKind } from '../library/saved.svelte.js';

export type LibrarySort = 'recents' | 'added' | 'alphabetical' | 'creator';
export type LibraryView = 'list' | 'compact' | 'grid';
export const VIEW_LABELS: Record<LibraryView, string> = { list: 'List', compact: 'Compact', grid: 'Grid' };

export const SORT_LABELS: Record<LibrarySort, string> = {
	recents: 'Recents',
	added: 'Recently added',
	alphabetical: 'Alphabetical',
	creator: 'Creator'
};

export const FILTER_LABELS: Record<SavedKind, string> = { playlist: 'Playlists', album: 'Albums', artist: 'Artists' };

export const LIBRARY_SIDEBAR_KEY = 'nntune:library-sidebar:v1';

export interface LibraryPrefs {
	sort: LibrarySort;
	view: LibraryView;
}

const DEFAULT_PREFS: LibraryPrefs = { sort: 'recents', view: 'list' };

/** Device-local choice; anything unreadable or unknown falls back to the defaults. */
export function readLibraryPrefs(storage: Pick<Storage, 'getItem'> | null): LibraryPrefs {
	try {
		const stored: unknown = JSON.parse(storage?.getItem(LIBRARY_SIDEBAR_KEY) ?? 'null');
		const { sort, view } = (stored ?? {}) as Record<string, unknown>;
		return {
			sort: typeof sort === 'string' && Object.hasOwn(SORT_LABELS, sort) ? (sort as LibrarySort) : DEFAULT_PREFS.sort,
			view: view === 'compact' || view === 'grid' ? view : DEFAULT_PREFS.view
		};
	} catch {
		return DEFAULT_PREFS;
	}
}

export function writeLibraryPrefs(storage: Pick<Storage, 'setItem'> | null, prefs: LibraryPrefs): void {
	try {
		storage?.setItem(LIBRARY_SIDEBAR_KEY, JSON.stringify(prefs));
	} catch {
		// Storage refused: the choice holds for this visit only.
	}
}

const byText = (a: string, b: string) => a.localeCompare(b, undefined, { sensitivity: 'base' });
const creator = (item: SavedItem) => (item.kind === 'artist' ? item.title : item.subtitle || item.title);

const matches = (item: SavedItem, needle: string) => [item.title, item.subtitle].some((text) => text.toLowerCase().includes(needle));

/** Recents is what was opened last; Recently added is what was saved last. */
export function arrangeSaved(items: readonly SavedItem[], filter: SavedKind | null, sort: LibrarySort, opened: Opened = {}, query = ''): SavedItem[] {
	const needle = query.trim().toLowerCase();
	const shown = items.filter((item) => (!filter || item.kind === filter) && (!needle || matches(item, needle)));
	// Pinned items lead under every sort, the most recently pinned first.
	const pinned = (a: SavedItem, b: SavedItem) => (b.pinnedAt ?? 0) - (a.pinnedAt ?? 0);
	if (sort === 'alphabetical') return shown.sort((a, b) => pinned(a, b) || byText(a.title, b.title));
	if (sort === 'creator') return shown.sort((a, b) => pinned(a, b) || byText(creator(a), creator(b)) || byText(a.title, b.title));
	if (sort === 'added') return shown.sort((a, b) => pinned(a, b) || b.savedAt - a.savedAt);
	const last = (item: SavedItem) => opened[openedKey(item.kind, item.id)] ?? 0;
	return shown.sort((a, b) => pinned(a, b) || last(b) - last(a) || b.savedAt - a.savedAt);
}

export const savedHref = (item: SavedItem) => `/${item.kind}/${encodeURIComponent(item.id)}`;

export function savedSubtitle({ kind, subtitle }: SavedItem): string {
	const type = FILTER_LABELS[kind].slice(0, -1);
	return kind === 'artist' || !subtitle || subtitle === type ? type : `${type}, ${subtitle}`;
}

export const likedSubtitle = (count?: number) => (count === undefined ? 'Playlist' : `Playlist, ${count} ${count === 1 ? 'song' : 'songs'}`);
