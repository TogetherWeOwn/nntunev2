import type { ListenerOwner } from '../listener/ownership.js';
import { album, id, obj, rows, text, type CatalogueAlbum, type Json } from './client.js';

export type CatalogueRelease = CatalogueAlbum & {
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

export async function readNewReleases(owner: ListenerOwner, { type, artists, cursor, limit }: NewReleasesQuery, signal: AbortSignal) {
	const ids = (artists ?? []).flatMap((mbid) => id(mbid) ?? []).slice(0, 50);
	const query = new URLSearchParams({
		...(type && { type }), ...(ids.length && { artists: ids.join(',') }),
		...(cursor && { cursor }), ...(limit && { limit: String(limit) })
	});
	const qs = String(query);
	return parseNewReleases(await owner.api.get(`/v1/new-releases${qs && `?${qs}`}`, undefined, signal));
}

const SHELF = 12;
const HIDDEN_PAGE = 60;
const HIDDEN_PAGES = 3;

export async function readReleaseShelf(client: ListenerOwner, artists: readonly string[], playableOnly: boolean, signal: AbortSignal) {
	async function feed(query: NewReleasesQuery) {
		if (!playableOnly) return (await readNewReleases(client, { ...query, limit: SHELF }, signal)).items;
		let cursor: string | null = null;
		for (let read = 0; read < HIDDEN_PAGES; read++) {
			const page: NewReleasesPage = await readNewReleases(client, { ...query, cursor, limit: HIDDEN_PAGE }, signal);
			const found = page.items.filter((row) => row.available);
			cursor = page.next_cursor;
			if (found.length || !cursor) return found;
		}
		return [];
	}
	const rows = (await Promise.all([
		artists.length ? feed({ artists }).catch(() => []) : [],
		feed({}).catch(() => [])
	])).flat();
	return rows.filter((row, at) => rows.findIndex((other) => other.mbid === row.mbid) === at).slice(0, SHELF);
}

const day = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeZone: 'UTC' });
const month = new Intl.DateTimeFormat(undefined, { year: 'numeric', month: 'short', timeZone: 'UTC' });

export function releaseTime({ release_date, year }: Pick<CatalogueRelease, 'release_date' | 'year'>): number | null {
	const [y, m = '01', d = '01'] = release_date ? release_date.split('-') : year === null ? [] : [String(year)];
	const time = y ? Date.UTC(Number(y), Number(m) - 1, Number(d)) : NaN;
	return Number.isNaN(time) ? null : time;
}

export function releaseLine(release: CatalogueRelease): string {
	const time = releaseTime(release);
	const parts = release.release_date?.split('-').length ?? 0;
	const when = time === null ? null : parts === 3 ? day.format(time) : parts === 2 ? month.format(time) : String(new Date(time).getUTCFullYear());
	return [release.artist, when].filter(Boolean).join(' · ');
}

export function latestRelease<T extends { year: number | null; reissue?: true }>(albums: readonly T[]): T | null {
	return albums.reduce<T | null>((best, album) => (album.year !== null && !album.reissue && (!best || album.year > best.year!) ? album : best), null);
}
