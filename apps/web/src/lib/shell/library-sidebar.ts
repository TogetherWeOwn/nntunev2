import type { PlaylistSummary } from '../api/playlist-client.js';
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

export type LibraryKind = SavedKind | 'playlist';
export const FILTER_LABELS: Record<LibraryKind, string> = { playlist: 'Playlists', album: 'Albums', artist: 'Artists' };

/** One line of Your Library: a saved album or artist, or a playlist of the account (never pinned, maybe in a folder). */
export type LibraryItem = SavedItem | (Omit<SavedItem, 'kind'> & { kind: 'playlist'; pinnedAt?: undefined; folderId: string | null });

const songs = (count: number) => `${count} ${count === 1 ? 'song' : 'songs'}`;

export const playlistItem = (playlist: PlaylistSummary): LibraryItem => ({
	kind: 'playlist', id: playlist.id, title: playlist.name, subtitle: songs(playlist.track_count), artPath: playlist.cover_url,
	savedAt: playlist.updated_at * 1000, folderId: playlist.folder_id
});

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
const creator = (item: LibraryItem) => (item.kind === 'artist' ? item.title : item.kind === 'playlist' ? '' : item.subtitle || item.title);

const matches = (item: LibraryItem, needle: string) => [item.title, item.subtitle].some((text) => text.toLowerCase().includes(needle));

/** Recents is what was opened last; Recently added is what was saved last. */
export function arrangeSaved(items: readonly LibraryItem[], filter: LibraryKind | null, sort: LibrarySort, opened: Opened = {}, query = ''): LibraryItem[] {
	const needle = query.trim().toLowerCase();
	const shown = items.filter((item) => (!filter || item.kind === filter) && (!needle || matches(item, needle)));
	// Pinned items lead under every sort, the most recently pinned first.
	const pinned = (a: LibraryItem, b: LibraryItem) => (b.pinnedAt ?? 0) - (a.pinnedAt ?? 0);
	if (sort === 'alphabetical') return shown.sort((a, b) => pinned(a, b) || byText(a.title, b.title));
	if (sort === 'creator') return shown.sort((a, b) => pinned(a, b) || byText(creator(a), creator(b)) || byText(a.title, b.title));
	if (sort === 'added') return shown.sort((a, b) => pinned(a, b) || b.savedAt - a.savedAt);
	const last = (item: LibraryItem) => opened[openedKey(item.kind, item.id)] ?? 0;
	return shown.sort((a, b) => pinned(a, b) || last(b) - last(a) || b.savedAt - a.savedAt);
}

export interface FolderGroup {
	folder: { id: string; name: string };
	items: LibraryItem[];
}

/** Folders come first, each with its playlists in the chosen order; the rest follow. A search lists its matches flat. */
export function groupLibrary(
	folders: readonly { id: string; name: string }[], items: readonly LibraryItem[], filter: LibraryKind | null, sort: LibrarySort, opened: Opened = {}, query = ''
): { folders: FolderGroup[]; items: LibraryItem[] } {
	if (query.trim()) return { folders: [], items: arrangeSaved(items, filter, sort, opened, query) };
	const inFolder = (id: string | null) => items.filter((item) => (item.kind === 'playlist' ? item.folderId : null) === id);
	return {
		folders: !filter || filter === 'playlist'
			? folders.map((folder): FolderGroup => ({ folder, items: arrangeSaved(inFolder(folder.id), filter, sort, opened) })) : [],
		items: arrangeSaved(inFolder(null), filter, sort, opened)
	};
}

export const savedHref = (item: LibraryItem) => `/${item.kind}/${encodeURIComponent(item.id)}`;

export function savedSubtitle({ kind, subtitle }: LibraryItem): string {
	const type = FILTER_LABELS[kind].slice(0, -1);
	return kind === 'artist' || !subtitle || subtitle === type ? type : `${type}, ${subtitle}`;
}

export const likedSubtitle = (count?: number) => (count === undefined ? 'Playlist' : `Playlist, ${songs(count)}`);
