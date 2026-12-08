import { displayArtist, displayTitle } from './order.js';
import { libraryArt } from './art.js';
import { libraryItemKey, type LibraryItem } from './cache.js';
import { trackLikeTarget } from './likes.js';

/** One row of the shared track table, whatever list it came from. */
export interface TrackRow {
	/** Unique within the table: the same song can appear twice in a list. */
	key: string;
	/** The id the player queues and plays. */
	id: string;
	title: string;
	artist: string | null;
	artistHref?: string;
	album: string | null;
	albumHref?: string;
	artUrl: string | null;
	durationMs: number | null;
	/** Epoch seconds, only where the list knows when the song was added. */
	addedAt?: number;
	/** The id an account heart is stored under, when this row can be liked. */
	likeTargetId?: string;
	playable: boolean;
}

export type SortId = 'custom' | 'title' | 'artist' | 'album' | 'added' | 'duration';

const text = (a: string | null, b: string | null) => (a ?? '').localeCompare(b ?? '', undefined, { sensitivity: 'base' });

/** Every way a table can be ordered; `custom` keeps the list's own order. */
export const SORTS: Record<SortId, { label: string; compare: ((a: TrackRow, b: TrackRow) => number) | null }> = {
	custom: { label: 'Custom order', compare: null },
	title: { label: 'Title', compare: (a, b) => text(a.title, b.title) },
	artist: { label: 'Artist', compare: (a, b) => text(a.artist, b.artist) || text(a.title, b.title) },
	album: { label: 'Album', compare: (a, b) => text(a.album, b.album) || text(a.title, b.title) },
	added: { label: 'Date added', compare: (a, b) => (b.addedAt ?? 0) - (a.addedAt ?? 0) },
	duration: { label: 'Duration', compare: (a, b) => (a.durationMs ?? 0) - (b.durationMs ?? 0) }
};

/** Date added only offers itself on lists that have dates. */
export function sortChoices(rows: readonly TrackRow[]): SortId[] {
	const dated = rows.some((row) => row.addedAt !== undefined);
	return (Object.keys(SORTS) as SortId[]).filter((id) => id !== 'added' || dated);
}

const matches = (row: TrackRow, needle: string) =>
	[row.title, row.artist, row.album].some((field) => field?.toLowerCase().includes(needle));

/** Filter first, then sort. A stable sort keeps the list's order for equal keys. */
export function arrangeRows(rows: readonly TrackRow[], { sort, query }: { sort: SortId; query: string }): TrackRow[] {
	const needle = query.trim().toLowerCase();
	const shown = needle ? rows.filter((row) => matches(row, needle)) : [...rows];
	const compare = SORTS[sort].compare;
	return compare ? shown.sort(compare) : shown;
}

export const songCount = (count: number) => `${count} ${count === 1 ? 'song' : 'songs'}`;

const MBID = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i;
const href = (route: string, mbid: unknown) => (typeof mbid === 'string' && MBID.test(mbid) ? `/${route}/${mbid.toLowerCase()}` : undefined);

/** The listing's rows as the table shows them. Library rows are catalogue songs with audio, so all play. */
export function rowsFromLibrary(items: readonly LibraryItem[]): TrackRow[] {
	return items.map((item) => {
		const release = typeof item.release === 'string' && item.release.trim() ? item.release : null;
		const duration = typeof item.duration_ms === 'number' && item.duration_ms > 0 ? item.duration_ms : null;
		const target = trackLikeTarget(item.id, item.like_target_id);
		const artistHref = href('artist', item.artist_mbid);
		const albumHref = release ? href('album', item.release_mbid) : undefined;
		return {
			key: libraryItemKey(item),
			id: item.id,
			title: displayTitle(item),
			artist: displayArtist(item),
			...(artistHref && { artistHref }),
			album: release,
			...(albumHref && { albumHref }),
			artUrl: libraryArt(item, 250),
			durationMs: duration,
			...(target && { likeTargetId: target }),
			playable: true
		};
	});
}
