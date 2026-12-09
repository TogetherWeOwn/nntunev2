import type { LibraryItem } from '#lib/library/cache.js';
import type { Collection } from '#lib/library/collections.js';

export const trackHref = (item: LibraryItem) => item.id.trim()
	? '/library?' + new URLSearchParams({ track: item.id, t: '0' })
	: '/library';

export const albumHref = (row: Collection) => row.releaseGroupMbid
	? `/album/${row.releaseGroupMbid}`
	: '/library?' + new URLSearchParams({ album: row.title });
