import type { LibraryItem } from '#lib/library/cache.js';
import type { Collection } from '#lib/library/collections.js';

export const trackHref = (item: LibraryItem) => item.id.trim()
	? '/library?' + new URLSearchParams({ track: item.id, t: '0' })
	: '/library';

export const albumHref = (row: Collection) => row.releaseGroupMbid
	? `/album/${row.releaseGroupMbid}`
	: '/library?' + new URLSearchParams({ album: row.title });

export const SHELVES = {
	library: 'Discover your library',
	albums: 'Albums in your library',
	artists: 'Artists in your library'
} as const;
export type ShelfId = keyof typeof SHELVES;
export const shelfId = (value: string | null) => Object.keys(SHELVES).find((id) => id === value) as ShelfId | undefined;
export const shelfHref = (id: ShelfId) => `/home?shelf=${id}`;
