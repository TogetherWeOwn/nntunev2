import { span } from '../catalogue/play.js';

/** One row of the shared track table, whatever list it came from. */
export interface TrackRow {
	/** Unique within the table: the same song can appear twice in a list. */
	key: string;
	/** The id the player queues and plays. */
	id: string;
	/** The recording MBID a playlist stores, when it is not `id`. */
	mbid?: string;
	title: string;
	artist: string | null;
	/** Every credited artist, when there is more than one: each links to their page and keeps its join phrase. */
	credits?: readonly { mbid: string; name: string; join_phrase: string }[];
	artistHref?: string;
	album: string | null;
	albumHref?: string;
	artUrl: string | null;
	durationMs: number | null;
	/** Completed plays across members; present only above the API's privacy floor. */
	plays?: number;
	/** Epoch seconds, only where the list knows when the song was added. */
	addedAt?: number;
	/** The MusicBrainz recording and artist, where the list knows them: what Hide and Don't play this artist act on. */
	recordingMbid?: string;
	artistMbid?: string;
	/** The id an account heart is stored under, when this row can be liked. */
	likeTargetId?: string;
	/** A header above this row and the rows after it ("Disc 2"); shown where the group changes. */
	group?: string;
	/** What the row shows instead of its position, such as the track number on its disc. */
	number?: number;
	/** A lyrics search hit: the line that matched, shown under the artist. */
	snippet?: string;
	playable: boolean;
	/** No "Copy link": the song is not one a link can open. */
	unlinkable?: boolean;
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

/** Filter first, then sort. A stable sort keeps the list's order for equal keys; groups and disc numbers only make sense in that order, so a sort drops them. */
export function arrangeRows(rows: readonly TrackRow[], { sort, query }: { sort: SortId; query: string }): TrackRow[] {
	const needle = query.trim().toLowerCase();
	const shown = needle ? rows.filter((row) => matches(row, needle)) : [...rows];
	const compare = SORTS[sort].compare;
	if (!compare) return shown;
	return shown.sort(compare).map(({ group: _group, number: _number, ...row }) => row);
}

export const songCount = (count: number) => `${count} ${count === 1 ? 'song' : 'songs'}`;

/** "50 songs, 3 hr 12 min": the collection header's meta line. */
export function rowsSummary(rows: readonly TrackRow[]): string {
	const total = rows.reduce((sum, row) => sum + (row.durationMs ?? 0), 0);
	return total ? `${songCount(rows.length)}, ${span(total)}` : songCount(rows.length);
}
