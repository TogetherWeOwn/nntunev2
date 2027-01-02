import type { PickedId, PlayId, RecordingId } from '../catalogue/ids.js';
import { span } from '../catalogue/play.js';

export interface TrackRow {
	key: string;
	id: PlayId;
	mbid?: RecordingId;
	title: string;
	artist: string | null;
	credits?: readonly { mbid: string; name: string; join_phrase: string }[];
	artistHref?: string;
	album: string | null;
	albumHref?: string;
	artUrl: string | null;
	durationMs: number | null;
	plays?: number;
	addedAt?: number;
	recordingMbid?: RecordingId;
	releaseMbid?: string;
	place?: { medium_no: number; track_no: number };
	artistMbid?: string;
	/** The API credits this song itself with `artistMbid`. Without it, that can be the release's artist. */
	ownArtist?: true;
	likeTargetId?: string;
	group?: string;
	number?: number;
	snippet?: string;
	playable: boolean;
	unlinkable?: boolean;
}

/** The row a member pressed. Only TrackTable makes one. */
export type PickedRow = TrackRow & { id: PickedId };

export type SortId = 'custom' | 'title' | 'artist' | 'album' | 'added' | 'duration';

const text = (a: string | null, b: string | null) => (a ?? '').localeCompare(b ?? '', undefined, { sensitivity: 'base' });

export const SORTS: Record<SortId, { label: string; compare: ((a: TrackRow, b: TrackRow) => number) | null }> = {
	custom: { label: 'Custom order', compare: null },
	title: { label: 'Title', compare: (a, b) => text(a.title, b.title) },
	artist: { label: 'Artist', compare: (a, b) => text(a.artist, b.artist) || text(a.title, b.title) },
	album: { label: 'Album', compare: (a, b) => text(a.album, b.album) || text(a.title, b.title) },
	added: { label: 'Date added', compare: (a, b) => (b.addedAt ?? 0) - (a.addedAt ?? 0) },
	duration: { label: 'Duration', compare: (a, b) => (a.durationMs ?? 0) - (b.durationMs ?? 0) }
};

export function sortChoices(rows: readonly TrackRow[]): SortId[] {
	const dated = rows.some((row) => row.addedAt !== undefined);
	return (Object.keys(SORTS) as SortId[]).filter((id) => id !== 'added' || dated);
}

const matches = (row: TrackRow, needle: string) =>
	[row.title, row.artist, row.album].some((field) => field?.toLowerCase().includes(needle));

export function arrangeRows<T extends TrackRow>(rows: readonly T[], { sort, query }: { sort: SortId; query: string }): T[] {
	const needle = query.trim().toLowerCase();
	const shown = needle ? rows.filter((row) => matches(row, needle)) : [...rows];
	const compare = SORTS[sort].compare;
	if (!compare) return shown;
	return shown.sort(compare).map(({ group: _group, number: _number, ...row }) => row as unknown as T);
}

export const songCount = (count: number) => `${count} ${count === 1 ? 'song' : 'songs'}`;

export function rowsSummary(rows: readonly TrackRow[]): string {
	const total = rows.reduce((sum, row) => sum + (row.durationMs ?? 0), 0);
	return total ? `${songCount(rows.length)}, ${span(total)}` : songCount(rows.length);
}
