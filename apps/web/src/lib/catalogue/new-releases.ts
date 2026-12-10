import { album, id, obj, rows, text, type CatalogueAlbum, type Json, type Reader } from './client.js';

/** One `GET /v1/new-releases` item: an album row plus its date and whether any of it plays now. */
export type CatalogueRelease = CatalogueAlbum & {
	/** `YYYY`, `YYYY-MM` or `YYYY-MM-DD`; null until the catalogue has the date. */
	release_date: string | null;
	available: boolean;
};
export type NewReleasesPage = { items: CatalogueRelease[]; next_cursor: string | null };
export type NewReleasesQuery = { type?: 'album' | 'single' | 'ep'; artists?: readonly string[]; cursor?: string | null; limit?: number };

const RELEASE_DATE = /^\d{4}(?:-\d{2}(?:-\d{2})?)?$/;

function release(row: Json): CatalogueRelease | null {
	const base = album(row);
	if (!base || typeof row.available !== 'boolean') return null;
	const date = text(row.release_date);
	return { ...base, release_date: date && RELEASE_DATE.test(date) ? date : null, available: row.available };
}

export function parseNewReleases(value: unknown): NewReleasesPage {
	const body = obj(value) ?? {};
	return { items: rows(body.items, release), next_cursor: text(body.next_cursor) };
}

/** Newest first; `artists` (at most 50) limits the feed to followed artists. */
export async function readNewReleases(client: Reader, { type, artists, cursor, limit }: NewReleasesQuery, signal: AbortSignal) {
	const ids = (artists ?? []).flatMap((mbid) => id(mbid) ?? []).slice(0, 50);
	const query = new URLSearchParams({
		...(type && { type }), ...(ids.length && { artists: ids.join(',') }),
		...(cursor && { cursor }), ...(limit && { limit: String(limit) })
	});
	const qs = String(query);
	return parseNewReleases(await client.get(`/v1/new-releases${qs && `?${qs}`}`, undefined, signal));
}

const day = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeZone: 'UTC' });
const month = new Intl.DateTimeFormat(undefined, { year: 'numeric', month: 'short', timeZone: 'UTC' });

/** The release as a UTC millisecond time (the start of a partial date's period), or null when it has no date. */
export function releaseTime({ release_date, year }: Pick<CatalogueRelease, 'release_date' | 'year'>): number | null {
	const [y, m = '01', d = '01'] = release_date ? release_date.split('-') : year === null ? [] : [String(year)];
	const time = y ? Date.UTC(Number(y), Number(m) - 1, Number(d)) : NaN;
	return Number.isNaN(time) ? null : time;
}

/** "Artist · Dec 5, 2026"; a partial date shows as much as the catalogue knows. */
export function releaseLine(release: CatalogueRelease): string {
	const time = releaseTime(release);
	const parts = release.release_date?.split('-').length ?? 0;
	const when = time === null ? null : parts === 3 ? day.format(time) : parts === 2 ? month.format(time) : String(new Date(time).getUTCFullYear());
	return [release.artist, when].filter(Boolean).join(' · ');
}

/** The newest dated album already in an artist's discography, reissues aside; the first listed wins a tie. */
export function latestRelease<T extends { year: number | null; reissue?: true }>(albums: readonly T[]): T | null {
	return albums.reduce<T | null>((best, album) => (album.year !== null && !album.reissue && (!best || album.year > best.year!) ? album : best), null);
}
