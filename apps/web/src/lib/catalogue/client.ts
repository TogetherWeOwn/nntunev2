import { ApiError } from '../api/errors.js';
import { artColor, artUrl, catalogueArt, type ArtSize } from '../library/art.js';

export type CatalogueArtist = { mbid: string; name: string; type: string | null; country: string | null };
export type CatalogueAlbum = {
	mbid: string; title: string; type: string | null; year: number | null;
	artist_mbid: string | null; artist: string | null; release_mbid: string | null;
	/** Same-origin art path, or null when the server sent none or an untrusted one. */
	art_url: string | null;
};
/** One credited artist; `join_phrase` is what follows the name ("", " & ", " feat. ", ", "). */
export type CatalogueCredit = { mbid: string; name: string; join_phrase: string };
export type CatalogueTrack = {
	mbid: string; title: string; artist: string | null; artist_mbid: string | null;
	release_mbid: string | null; release: string | null; year: number | null; duration_ms: number | null;
	medium_no: number | null; track_no: number | null; art_url: string | null;
	/** Every credited artist in order, and them written out ("A, B & C"); `artist` stays the release artist. */
	artists?: CatalogueCredit[]; artist_credit?: string;
	/** True when the member can play it; false means show Request instead. */
	available: boolean;
	/** The track id playback opens, when the API plays by track; otherwise play by `mbid`. */
	track_id?: string;
	/** An album's playable song that the shown release lacks; listed after its tracks. */
	other_edition?: true;
	/** A lyrics search hit: the one line of the song's lyrics that matched. */
	snippet?: string;
};
export type SearchResults = { query: string; artists: CatalogueArtist[]; albums: CatalogueAlbum[]; tracks: CatalogueTrack[] };
/** One `GET /v1/search/suggest` row; a track's `album_mbid` is where selecting it goes. */
export type CatalogueSuggestion = {
	kind: 'artist' | 'album' | 'track'; mbid: string; title: string; subtitle: string;
	album_mbid?: string; available?: boolean;
	/** A track's credited artists, as on `CatalogueTrack`; `subtitle` already shows `artist_credit`. */
	artists?: CatalogueCredit[]; artist_credit?: string;
};
export type ArtistDetail = { artist: CatalogueArtist; albums: CatalogueAlbum[]; top_tracks: CatalogueTrack[] };
export type AlbumDetail = { album: CatalogueAlbum; tracks: CatalogueTrack[] };

const MBID = /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i;
export const isMbid = (value: string) => MBID.test(value);
const ROW_LIMIT = 500;
type Json = Record<string, unknown>;

const obj = (value: unknown): Json | null =>
	typeof value === 'object' && value !== null && !Array.isArray(value) ? (value as Json) : null;
const text = (value: unknown) => (typeof value === 'string' && value.trim() ? value : null);
const id = (value: unknown) => (typeof value === 'string' && MBID.test(value) ? value.toLowerCase() : null);
const count = (value: unknown) => (typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null);

/** Rows that fail to parse are dropped; one bad row never hides the rest. */
function rows<T>(value: unknown, parse: (row: Json) => T | null): T[] {
	if (!Array.isArray(value)) return [];
	return value.slice(0, ROW_LIMIT).flatMap((entry) => {
		const row = obj(entry);
		const parsed = row && parse(row);
		return parsed ? [parsed] : [];
	});
}

function artist(row: Json): CatalogueArtist | null {
	const mbid = id(row.mbid), name = text(row.name);
	return mbid && name ? { mbid, name, type: text(row.type), country: text(row.country) } : null;
}

function album(row: Json): CatalogueAlbum | null {
	const mbid = id(row.mbid), title = text(row.title);
	if (!mbid || !title) return null;
	return {
		mbid, title, type: text(row.type), year: count(row.year), artist_mbid: id(row.artist_mbid), artist: text(row.artist),
		release_mbid: id(row.release_mbid), art_url: catalogueArt('release-group', mbid, row.art_url)
	};
}

function credits(value: unknown): CatalogueCredit[] {
	return rows(value, (row) => {
		const mbid = id(row.mbid), name = text(row.name);
		return mbid && name ? { mbid, name, join_phrase: typeof row.join_phrase === 'string' ? row.join_phrase : '' } : null;
	});
}

function track(row: Json): CatalogueTrack | null {
	const mbid = id(row.mbid), title = text(row.title);
	if (!mbid || !title || typeof row.available !== 'boolean') return null;
	const release_mbid = id(row.release_mbid), track_id = id(row.track_id);
	const artists = credits(row.artists), artist_credit = text(row.artist_credit);
	return {
		mbid, title, artist: text(row.artist), artist_mbid: id(row.artist_mbid), release_mbid, release: text(row.release),
		year: count(row.year), duration_ms: count(row.duration_ms), medium_no: count(row.medium_no), track_no: count(row.track_no),
		art_url: catalogueArt('release', release_mbid, row.art_url), available: row.available,
		...(artists.length && { artists }), ...(artist_credit && { artist_credit }),
		...(track_id && { track_id }), ...(row.other_edition === true && { other_edition: true as const })
	};
}

export function parseSearch(value: unknown): SearchResults {
	const body = obj(value) ?? {};
	return { query: text(body.query) ?? '', artists: rows(body.artists, artist), albums: rows(body.albums, album), tracks: rows(body.tracks, track) };
}

/** An artist or album page cannot render without its head row, so that failure throws. */
export function parseArtist(value: unknown): ArtistDetail {
	const body = obj(value) ?? {};
	const head = artist(obj(body.artist) ?? {});
	if (!head) throw new Error('Invalid artist');
	return { artist: head, albums: rows(body.albums, album), top_tracks: rows(body.top_tracks, track) };
}

export function parseAlbum(value: unknown): AlbumDetail {
	const body = obj(value) ?? {};
	const head = album(obj(body.album) ?? {});
	if (!head) throw new Error('Invalid album');
	// The queue and now-playing bar read these, and album rows carry neither.
	const tracks = rows(body.tracks, track).map((row) => ({ ...row, release: row.release ?? head.title, art_url: row.art_url ?? head.art_url }));
	return { album: head, tracks };
}

type Reader = { get<T>(path: string, headers?: Record<string, string>, signal?: AbortSignal): Promise<T> };

/** With `playableOnly`, the API leaves unplayable items out; rows it still sends are dropped here too. */
const playable = (tracks: CatalogueTrack[], only: boolean) => (only ? tracks.filter((row) => row.available) : tracks);

export async function searchCatalogue(client: Reader, q: string, type: 'artist' | 'album' | 'track' | undefined, signal: AbortSignal, limit?: number, playableOnly = false) {
	const query = new URLSearchParams({ q: q.trim(), ...(type && { type }), ...(limit && { limit: String(limit) }), ...(playableOnly && { playable: '1' }) });
	const found = parseSearch(await client.get(`/v1/search?${query}`, undefined, signal));
	return { ...found, tracks: playable(found.tracks, playableOnly) };
}

/** Query tags (`artist:x`, `year:1997`, `tag:new`) say nothing about lyrics. */
const TAG = /(?:^|\s)(?:(?:artist|album|track):(?:"[^"]*"|\S+)|year:\d{4}(?:-\d{4})?|tag:new)(?=\s|$)/gi;
const LYRICS_WORDS = 3;
const lyricsText = (q: string) => q.replace(TAG, ' ').trim().replace(/\s+/g, ' ');
/** Lyrics search needs three words once the tags are set aside; the API refuses fewer. */
export const lyricsSearchable = (q: string) => lyricsText(q).split(/[^\p{L}\p{N}]+/u).filter(Boolean).length >= LYRICS_WORDS;

/** Songs whose lyrics hold every word of `q`, each with its matching line in `snippet`. */
export async function searchLyrics(client: Reader, q: string, signal: AbortSignal, limit?: number, playableOnly = false): Promise<CatalogueTrack[]> {
	const query = new URLSearchParams({ q: lyricsText(q), ...(limit && { limit: String(limit) }), ...(playableOnly && { playable: '1' }) });
	const body = obj(await client.get(`/v1/search/lyrics?${query}`, undefined, signal));
	return playable(rows(body?.items, (row) => {
		const parsed = track(row), snippet = text(row.snippet);
		return parsed && snippet ? { ...parsed, snippet } : null;
	}), playableOnly);
}

export async function readArtist(client: Reader, mbid: string, signal: AbortSignal, playableOnly = false) {
	if (!id(mbid)) throw new TypeError('Invalid artist MBID');
	const detail = parseArtist(await client.get(`/v1/artists/${mbid}${playableOnly ? '?playable=1' : ''}`, undefined, signal));
	return { ...detail, top_tracks: playable(detail.top_tracks, playableOnly) };
}

export async function readAlbum(client: Reader, mbid: string, signal: AbortSignal, playableOnly = false) {
	if (!id(mbid)) throw new TypeError('Invalid album MBID');
	const detail = parseAlbum(await client.get(`/v1/release-groups/${mbid}${playableOnly ? '?playable=1' : ''}`, undefined, signal));
	return { ...detail, tracks: playable(detail.tracks, playableOnly) };
}

/** A member's own row carries no `available` flag; a mirror fallback sets it. Unknown and non-member ids are one 404. */
export async function readTrack(client: Reader, mbid: string, signal: AbortSignal): Promise<CatalogueTrack | null> {
	if (!id(mbid)) return null;
	try {
		const row = obj(await client.get(`/v1/tracks/${mbid}`, undefined, signal));
		return row && track({ available: true, ...row });
	} catch (cause) {
		if (cause instanceof ApiError && cause.status === 404) return null;
		throw cause;
	}
}

/** Fills `cache` for every id it lacks, a few requests at a time; null marks an id that cannot be resolved. */
export async function readTracks(client: Reader, ids: readonly string[], signal: AbortSignal, cache = new Map<string, CatalogueTrack | null>()) {
	const todo = [...new Set(ids)].filter((mbid) => !cache.has(mbid));
	let next = 0;
	const lane = async () => {
		for (let mbid = todo[next++]; mbid; mbid = todo[next++]) cache.set(mbid, await readTrack(client, mbid, signal));
	};
	await Promise.all(Array.from({ length: Math.min(4, todo.length) }, lane));
	return cache;
}

export const artistImagePath = (mbid: string, size: ArtSize = 500) => artUrl('artist', mbid, size);

export type ArtistLink = { label: string; url: string };
export type ArtistAbout = {
	type: string | null; country: string | null; links: ArtistLink[];
	/** Not sent yet; the card shows each of these once the API carries it. */
	life_span: { begin: string | null; end: string | null; ended: boolean } | null; area: string | null; aliases: string[];
};
export type ArtistShelf<T> = { items: T[]; more: boolean };
export type ArtistExtras = {
	about: ArtistAbout; pick: CatalogueTrack | null;
	appears_on: ArtistShelf<CatalogueAlbum>; fans_also_like: ArtistShelf<CatalogueArtist>;
};
export type ArtistSection =
	| { artist: CatalogueArtist; section: 'appears-on'; items: CatalogueAlbum[] }
	| { artist: CatalogueArtist; section: 'fans-also-like'; items: CatalogueArtist[] };

const webLink = (row: Json): ArtistLink | null => {
	const label = text(row.label), url = text(row.url);
	return label && url && URL.canParse(url) && /^https?:$/.test(new URL(url).protocol) ? { label, url } : null;
};

function about(row: Json): ArtistAbout {
	const span = obj(row.life_span);
	const begin = text(span?.begin), end = text(span?.end);
	return {
		type: text(row.type), country: text(row.country), links: rows(row.links, webLink).slice(0, 12),
		life_span: begin || end ? { begin, end, ended: span?.ended === true } : null,
		area: text(row.area), aliases: Array.isArray(row.aliases) ? row.aliases.flatMap((alias) => text(alias) ?? []).slice(0, 5) : []
	};
}

function shelf<T>(value: unknown, parse: (row: Json) => T | null): ArtistShelf<T> {
	const body = obj(value);
	return { items: rows(body?.items, parse), more: body?.more === true };
}

/** Every part is optional on the page, so a malformed part is empty instead of an error. */
export function parseArtistExtras(value: unknown): ArtistExtras {
	const body = obj(value) ?? {};
	const pick = obj(body.pick);
	return {
		about: about(obj(body.about) ?? {}), pick: pick && track(pick),
		appears_on: shelf(body.appears_on, album), fans_also_like: shelf(body.fans_also_like, artist)
	};
}

export function parseArtistSection(value: unknown): ArtistSection {
	const body = obj(value) ?? {};
	const head = artist(obj(body.artist) ?? {});
	if (!head) throw new Error('Invalid artist section');
	if (body.section === 'appears-on') return { artist: head, section: 'appears-on', items: rows(body.items, album) };
	if (body.section === 'fans-also-like') return { artist: head, section: 'fans-also-like', items: rows(body.items, artist) };
	throw new Error('Invalid artist section');
}

export async function readArtistExtras(client: Reader, mbid: string, signal: AbortSignal) {
	if (!id(mbid)) throw new TypeError('Invalid artist MBID');
	return parseArtistExtras(await client.get(`/v1/artists/${mbid}/extras`, undefined, signal));
}

export async function readArtistSection(client: Reader, mbid: string, section: ArtistSection['section'], signal: AbortSignal) {
	if (!id(mbid)) throw new TypeError('Invalid artist MBID');
	return parseArtistSection(await client.get(`/v1/artists/${mbid}/sections/${section}`, undefined, signal));
}
