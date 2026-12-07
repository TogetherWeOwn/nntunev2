import type { SavedItem, SavedKind } from '../library/saved.svelte.js';

export type LibrarySort = 'recents' | 'alphabetical' | 'creator';
export type LibraryView = 'list' | 'compact';

export const SORT_LABELS: Record<LibrarySort, string> = {
	recents: 'Recents',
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
			view: view === 'compact' ? 'compact' : DEFAULT_PREFS.view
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

export function arrangeSaved(items: readonly SavedItem[], filter: SavedKind | null, sort: LibrarySort): SavedItem[] {
	const shown = items.filter((item) => !filter || item.kind === filter);
	if (sort === 'alphabetical') return shown.sort((a, b) => byText(a.title, b.title));
	if (sort === 'creator') return shown.sort((a, b) => byText(creator(a), creator(b)) || byText(a.title, b.title));
	return shown.sort((a, b) => b.savedAt - a.savedAt);
}

export const savedHref = (item: SavedItem) => `/${item.kind}/${encodeURIComponent(item.id)}`;

export function savedSubtitle({ kind, subtitle }: SavedItem): string {
	const type = FILTER_LABELS[kind].slice(0, -1);
	return kind === 'artist' || !subtitle ? type : `${type}, ${subtitle}`;
}

export const likedSubtitle = (count: number) => `Playlist, ${count} ${count === 1 ? 'song' : 'songs'}`;
