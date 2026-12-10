import { ApiError } from '../api/errors.js';
import { artColor, artUrl, catalogueArt, type ArtSize } from '../library/art.js';

export type CatalogueArtist = {
	mbid: string; name: string; type: string | null; country: string | null;
	/** Distinct members who heard this artist in the last 30 days; the API sends it only above a privacy floor. */
	monthly_listeners?: number;
};
export type CatalogueAlbum = {
	mbid: string; title: string; type: string | null; year: number | null;
	artist_mbid: string | null; artist: string | null; release_mbid: string | null;
	/** Same-origin art path, or null when the server sent none or an untrusted one. */
	art_url: string | null;
	/** An artist's discography lists each edition of an album: its songs, whether it is a later reissue, and whether it is the album's first edition. */
	track_count?: number; reissue?: true; original?: true;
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
	/** Completed plays across members; the API sends it only above a privacy floor, so absent means "not shown". */
	plays?: number;
	/** The track id playback opens, when the API plays by track; otherwise play by `mbid`. */
	track_id?: string;
	/** Not on this version of the album but another plays it, so requesting it means requesting this version. */
	other_version?: true;
	/** A lyrics search hit: the one line of the song's lyrics that matched. */
	snippet?: string;
};
export type SearchResults = { query: string; artists: CatalogueArtist[]; albums: CatalogueAlbum[]; tracks: CatalogueTrack[] };
export type ArtistDetail = { artist: CatalogueArtist; albums: CatalogueAlbum[]; top_tracks: CatalogueTrack[] };
/** One version (edition) of an album; `release_mbid` opens it. */
export type AlbumVersion = {
	release_mbid: string; title: string; year: number | null; countries: string[]; track_count: number; playable_count: number;
};
export type AlbumDetail = { album: CatalogueAlbum; tracks: CatalogueTrack[]; versions: AlbumVersion[] };
export type ChartPeriod = 'day' | 'week';
/** One chart row: `plays` is a count only. The API sends playable items, so an unplayable row is dropped. */
export type ChartTrack = { rank: number; plays: number; track: CatalogueTrack };
export type ChartAlbum = { rank: number; plays: number; album: CatalogueAlbum };

const MBID = /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i;
export const isMbid = (value: string) => MBID.test(value);
const ROW_LIMIT = 500;
/** `GET /v1/genres` returns every genre with an artist, and the genre table holds about 2,300. */
const GENRE_LIMIT = 5000;
export type Json = Record<string, unknown>;

export const obj = (value: unknown): Json | null =>
	typeof value === 'object' && value !== null && !Array.isArray(value) ? (value as Json) : null;
export const text = (value: unknown) => (typeof value === 'string' && value.trim() ? value : null);
export const id = (value: unknown) => (typeof value === 'string' && MBID.test(value) ? value.toLowerCase() : null);
const count = (value: unknown) => (typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null);

/** Rows that fail to parse are dropped; one bad row never hides the rest. */
export function rows<T>(value: unknown, parse: (row: Json) => T | null, limit = ROW_LIMIT): T[] {
	if (!Array.isArray(value)) return [];
	return value.slice(0, limit).flatMap((entry) => {
		const row = obj(entry);
		const parsed = row && parse(row);
		return parsed ? [parsed] : [];
	});
}

function artist(row: Json): CatalogueArtist | null {
	const mbid = id(row.mbid), name = text(row.name);
	const monthly_listeners = count(row.monthly_listeners);
	return mbid && name ? { mbid, name, type: text(row.type), country: text(row.country), ...(monthly_listeners !== null && { monthly_listeners }) } : null;
}

export function album(row: Json): CatalogueAlbum | null {
	const mbid = id(row.mbid), title = text(row.title), release_mbid = id(row.release_mbid);
	if (!mbid || !title) return null;
	const track_count = count(row.track_count);
	return {
		mbid, title, type: text(row.type), year: count(row.year), artist_mbid: id(row.artist_mbid), artist: text(row.artist),
		release_mbid, art_url: catalogueArt('release-group', mbid, row.art_url) ?? catalogueArt('release', release_mbid, row.art_url),
		...(track_count !== null && { track_count }), ...(row.reissue === true && { reissue: true as const }), ...(row.original === true && { original: true as const })
	};
}

function version(row: Json): AlbumVersion | null {
	const release_mbid = id(row.release_mbid), title = text(row.title);
	const track_count = count(row.track_count), playable_count = count(row.playable_count);
	if (!release_mbid || !title || track_count === null || playable_count === null) return null;
	const countries = Array.isArray(row.countries) ? row.countries.filter((c): c is string => typeof c === 'string' && /^[A-Z]{2}$/.test(c)) : [];
	return { release_mbid, title, year: count(row.year), countries, track_count, playable_count };
}

function credits(value: unknown): CatalogueCredit[] {
	return rows(value, (row) => {
		const mbid = id(row.mbid), name = text(row.name);
		return mbid && name ? { mbid, name, join_phrase: typeof row.join_phrase === 'string' ? row.join_phrase : '' } : null;
	});
}

export function track(row: Json): CatalogueTrack | null {
	const mbid = id(row.mbid), title = text(row.title);
	if (!mbid || !title || typeof row.available !== 'boolean') return null;
	const release_mbid = id(row.release_mbid), track_id = id(row.track_id), plays = count(row.plays);
	const artists = credits(row.artists), artist_credit = text(row.artist_credit);
	return {
		mbid, title, artist: text(row.artist), artist_mbid: id(row.artist_mbid), release_mbid, release: text(row.release),
		year: count(row.year), duration_ms: count(row.duration_ms), medium_no: count(row.medium_no), track_no: count(row.track_no),
		art_url: catalogueArt('release', release_mbid, row.art_url), available: row.available,
		...(artists.length && { artists }), ...(artist_credit && { artist_credit }),
		...(plays !== null && { plays }), ...(track_id && { track_id }), ...(row.other_version === true && { other_version: true as const })
	};
}

export const parseTracks = (value: unknown) => rows(value, track);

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
	return { album: head, tracks, versions: rows(body.versions, version) };
}

const CHART_LIMIT = 50;

/** Rank order, whatever order the rows arrive in; rows that fail to parse are dropped. */
function chartRows<T extends { rank: number }>(value: unknown, parse: (row: Json) => T | null): T[] {
	return rows(obj(value)?.items, parse).sort((a, b) => a.rank - b.rank).slice(0, CHART_LIMIT);
}

export const parseTrackChart = (value: unknown): ChartTrack[] => chartRows(value, (row) => {
	const rank = count(row.rank), plays = count(row.plays), item = track(obj(row.track) ?? {});
	return rank && plays !== null && item?.available ? { rank, plays, track: item } : null;
});

export const parseAlbumChart = (value: unknown): ChartAlbum[] => chartRows(value, (row) => {
	const rank = count(row.rank), plays = count(row.plays), item = album(obj(row.album) ?? {});
	return rank && plays !== null && item ? { rank, plays, album: item } : null;
});

export type Reader = { get<T>(path: string, headers?: Record<string, string>, signal?: AbortSignal): Promise<T> };

/** With `playableOnly`, the API leaves unplayable items out; rows it still sends are dropped here too. */
const playable = (tracks: CatalogueTrack[], only: boolean) => (only ? tracks.filter((row) => row.available) : tracks);

export async function searchCatalogue(client: Reader, q: string, type: 'artist' | 'album' | 'track' | undefined, signal: AbortSignal, limit?: number, playableOnly = false) {
	const query = new URLSearchParams({ q: q.trim(), ...(type && { type }), ...(limit && { limit: String(limit) }), ...(playableOnly && { playable: '1' }) });
	const found = parseSearch(await client.get(`/v1/search?${query}`, undefined, signal));
	return { ...found, tracks: playable(found.tracks, playableOnly) };
}

/** Query tags (`artist:x`, `genre:rock`, `year:1997`, `tag:new`) say nothing about lyrics. */
const TAG = /(?:^|\s)(?:(?:artist|album|track|genre|label):(?:"[^"]*"|\S+)|year:\d{4}(?:-\d{4})?|tag:new)(?=\s|$)/gi;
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

export type AreaRef = { mbid: string; name: string; iso_3166_1: string | null };
export type GenreRef = { mbid: string; name: string };
/** Dates keep MusicBrainz's precision: `YYYY`, `YYYY-MM` or `YYYY-MM-DD`. */
export type PartialDate = string;
export type ArtistFacts = {
	artist: CatalogueArtist; area: AreaRef | null; begin_area: AreaRef | null;
	life_span: { begin: PartialDate | null; end: PartialDate | null; ended: boolean };
	aliases: { name: string; locale: string | null; primary: boolean }[];
	genres: GenreRef[];
	/** `kind` is `official_site` for now; `url` is always http(s). */
	links: { kind: string; url: string }[];
};
export type RelatedReason = 'member' | 'group' | 'collaboration' | 'shares_member';
export type RelatedArtist = { artist: CatalogueArtist; reason: RelatedReason };
export type GenreSummary = GenreRef & { artist_count: number };
export type GenreArtists = { genre: GenreRef; items: CatalogueArtist[]; next_cursor: string | null };
export type ReleaseInfo = {
	release_group: { mbid: string; primary_type: string | null; secondary_types: string[]; first_release_date: PartialDate | null; first_release_sort: string | null };
	release: { mbid: string; date: PartialDate | null; country: string | null; labels: { mbid: string; name: string; catalogue_number: string | null }[] } | null;
	genres: GenreRef[];
};
export type CreditPerson = { artist: { mbid: string; name: string }; detail: string | null };
export type TrackCredits = {
	recording_mbid: string;
	roles: { role: string; people: CreditPerson[] }[];
	works: { mbid: string; name: string; type: string | null; writers: { role: string; artist: { mbid: string; name: string } }[] }[];
};

const RELATED_REASONS: readonly string[] = ['member', 'group', 'collaboration', 'shares_member'];
/** Links open in a new tab, so only web URLs pass; anything else is dropped. */
const webUrl = (value: unknown) => {
	if (typeof value !== 'string') return null;
	try {
		const url = new URL(value);
		return url.protocol === 'https:' || url.protocol === 'http:' ? url.href : null;
	} catch {
		return null;
	}
};
const ref = (value: unknown): { mbid: string; name: string } | null => {
	const row = obj(value);
	const mbid = id(row?.mbid), name = text(row?.name);
	return mbid && name ? { mbid, name } : null;
};
const area = (value: unknown): AreaRef | null => {
	const row = obj(value), found = ref(row);
	return row && found ? { ...found, iso_3166_1: text(row.iso_3166_1) } : null;
};
const partialDate = (value: unknown) => (typeof value === 'string' && /^\d{4}(?:-\d{2}(?:-\d{2})?)?$/.test(value) ? value : null);

export function parseArtistAbout(value: unknown): ArtistFacts {
	const body = obj(value) ?? {};
	const head = artist(obj(body.artist) ?? {});
	if (!head) throw new Error('Invalid artist');
	const span = obj(body.life_span) ?? {};
	return {
		artist: head, area: area(body.area), begin_area: area(body.begin_area),
		life_span: { begin: partialDate(span.begin), end: partialDate(span.end), ended: span.ended === true },
		aliases: rows(body.aliases, (row) => {
			const name = text(row.name);
			return name ? { name, locale: text(row.locale), primary: row.primary === true } : null;
		}),
		genres: rows(body.genres, ref),
		links: rows(body.links, (row) => {
			const kind = text(row.kind), url = webUrl(row.url);
			return kind && url ? { kind, url } : null;
		})
	};
}

export function parseRelated(value: unknown): RelatedArtist[] {
	return rows(obj(value)?.items, (row) => {
		const found = artist(obj(row.artist) ?? {});
		return found && typeof row.reason === 'string' && RELATED_REASONS.includes(row.reason) ? { artist: found, reason: row.reason as RelatedReason } : null;
	});
}

export function parseGenres(value: unknown): GenreSummary[] {
	return rows(obj(value)?.items, (row) => {
		const found = ref(row), artist_count = count(row.artist_count);
		return found && artist_count !== null ? { ...found, artist_count } : null;
	}, GENRE_LIMIT);
}

export function parseGenreArtists(value: unknown): GenreArtists {
	const body = obj(value) ?? {};
	const genre = ref(body.genre);
	if (!genre) throw new Error('Invalid genre');
	return { genre, items: rows(body.items, artist), next_cursor: text(body.next_cursor) };
}

export function parseReleaseInfo(value: unknown): ReleaseInfo {
	const body = obj(value) ?? {};
	const group = obj(body.release_group), mbid = id(group?.mbid);
	if (!group || !mbid) throw new Error('Invalid release group');
	const release = obj(body.release), releaseMbid = id(release?.mbid);
	const secondary = Array.isArray(group.secondary_types) ? group.secondary_types.filter((t): t is string => typeof t === 'string' && t !== '') : [];
	return {
		release_group: {
			mbid, primary_type: text(group.primary_type), secondary_types: secondary,
			first_release_date: partialDate(group.first_release_date), first_release_sort: partialDate(group.first_release_sort)
		},
		release: release && releaseMbid ? {
			mbid: releaseMbid, date: partialDate(release.date), country: text(release.country),
			labels: rows(release.labels, (row) => {
				const found = ref(row);
				return found ? { ...found, catalogue_number: text(row.catalogue_number) } : null;
			})
		} : null,
		genres: rows(body.genres, ref)
	};
}

export function parseCredits(value: unknown): TrackCredits {
	const body = obj(value) ?? {};
	const recording_mbid = id(body.recording_mbid);
	if (!recording_mbid) throw new Error('Invalid credits');
	const person = (row: Json): CreditPerson | null => {
		const found = ref(row.artist);
		return found ? { artist: found, detail: text(row.detail) } : null;
	};
	return {
		recording_mbid,
		roles: rows(body.roles, (row) => {
			const role = text(row.role), people = rows(row.people, person);
			return role && people.length ? { role, people } : null;
		}),
		works: rows(body.works, (row) => {
			const mbid = id(row.mbid), name = text(row.name);
			if (!mbid || !name) return null;
			const writers = rows(row.writers, (w) => {
				const role = text(w.role), found = ref(w.artist);
				return role && found ? { role, artist: found } : null;
			});
			return { mbid, name, type: text(row.type), writers };
		})
	};
}

/** These extras may not be loaded for an id: a 404 is "nothing to show", not a failure. */
async function orNull<T>(read: Promise<T>): Promise<T | null> {
	try {
		return await read;
	} catch (cause) {
		if (cause instanceof ApiError && cause.status === 404) return null;
		throw cause;
	}
}

const checked = (mbid: string, what: string) => {
	const found = id(mbid);
	if (!found) throw new TypeError(`Invalid ${what} MBID`);
	return found;
};

export const readArtistAbout = async (client: Reader, mbid: string, signal: AbortSignal) =>
	orNull(client.get(`/v1/artists/${checked(mbid, 'artist')}/about`, undefined, signal).then(parseArtistAbout));

export const readRelatedArtists = async (client: Reader, mbid: string, signal: AbortSignal, limit?: number) =>
	orNull(client.get(`/v1/artists/${checked(mbid, 'artist')}/related${limit ? `?limit=${limit}` : ''}`, undefined, signal).then(parseRelated));

export const readGenres = (client: Reader, signal: AbortSignal) => client.get('/v1/genres', undefined, signal).then(parseGenres);

export async function readGenreArtists(client: Reader, mbid: string, signal: AbortSignal, page: { limit?: number; cursor?: string } = {}) {
	const query = new URLSearchParams({ ...(page.limit && { limit: String(page.limit) }), ...(page.cursor && { cursor: page.cursor }) });
	return orNull(client.get(`/v1/genres/${checked(mbid, 'genre')}/artists${query.size ? `?${query}` : ''}`, undefined, signal).then(parseGenreArtists));
}

/** An album's group or any of its release MBIDs; pass the release the page shows to get that release's facts. */
export const readReleaseInfo = async (client: Reader, mbid: string, signal: AbortSignal) =>
	orNull(client.get(`/v1/release-groups/${checked(mbid, 'album')}/info`, undefined, signal).then(parseReleaseInfo));

export const readTrackCredits = async (client: Reader, mbid: string, signal: AbortSignal) =>
	orNull(client.get(`/v1/tracks/${checked(mbid, 'track')}/credits`, undefined, signal).then(parseCredits));

export const artistImagePath = (mbid: string, size: ArtSize = 500) => artUrl('artist', mbid, size);

export type ArtistLink = { label: string; url: string };
export type ArtistAbout = {
	type: string | null; country: string | null; links: ArtistLink[];
	/** Not sent yet; the card shows each of these once the API carries it. */
	life_span: { begin: string | null; end: string | null; ended: boolean } | null; area: string | null; aliases: string[];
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

/** A malformed About field is left out instead of failing the card. */
export const parseArtistExtras = (value: unknown): ArtistAbout => about(obj(obj(value)?.about) ?? {});

/** `null` when the artist has no pick or the body is malformed. */
export function parseArtistPick(value: unknown): CatalogueTrack | null {
	const pick = obj(obj(value)?.pick);
	return pick && track(pick);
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

export async function readArtistPick(client: Reader, mbid: string, signal: AbortSignal) {
	if (!id(mbid)) throw new TypeError('Invalid artist MBID');
	return parseArtistPick(await client.get(`/v1/artists/${mbid}/pick`, undefined, signal));
}

export async function readArtistSection(client: Reader, mbid: string, section: ArtistSection['section'], signal: AbortSignal) {
	if (!id(mbid)) throw new TypeError('Invalid artist MBID');
	return parseArtistSection(await client.get(`/v1/artists/${mbid}/sections/${section}`, undefined, signal));
}

export async function readTrackChart(client: Reader, period: ChartPeriod, signal: AbortSignal) {
	return parseTrackChart(await client.get(`/v1/charts/tracks/${period}`, undefined, signal));
}

export async function readAlbumChart(client: Reader, period: ChartPeriod, signal: AbortSignal) {
	return parseAlbumChart(await client.get(`/v1/charts/albums/${period}`, undefined, signal));
}

export async function readTrending(client: Reader, signal: AbortSignal) {
	return parseTrackChart(await client.get('/v1/charts/trending', undefined, signal));
}
