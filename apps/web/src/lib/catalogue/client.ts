import { ApiError } from '../api/errors.js';
import { albumArt, artColor, artUrl, catalogueArt, type ArtSize } from '../library/art.js';
import type { ListenerOwner, Owned } from '../listener/ownership.js';
import type { PlayId, RecordingId } from './ids.js';

export type CatalogueArtist = {
	mbid: string; name: string; type: string | null; country: string | null;
	monthly_listeners?: number;
};
export type CatalogueAlbum = {
	mbid: string; title: string; type: string | null; year: number | null;
	artist_mbid: string | null; artist: string | null; release_mbid: string | null;
	art_url: string | null;
	track_count?: number; reissue?: true; original?: true; hasSeparateEdition?: true;
};
export type CatalogueCredit = { mbid: string; name: string; join_phrase: string };
export type CatalogueTrack = {
	mbid: RecordingId; title: string; artist: string | null; artist_mbid: string | null;
	release_mbid: string | null; release: string | null; year: number | null; duration_ms: number | null;
	medium_no: number | null; track_no: number | null; art_url: string | null;
	artists?: CatalogueCredit[]; artist_credit?: string;
	available: boolean;
	/** Marked explicit by the API. */
	explicit?: true;
	plays?: number;
	track_id?: PlayId;
	other_version?: true;
	snippet?: string;
};
/**
 * A song from a list that follows Allow explicit content. Rows and play take a `CatalogueTrack`, so the list has to go through
 * `filter(preferences.allows)` first. The text below is never sent: it names that fix in the type error.
 */
export type ListedTrack = Omit<CatalogueTrack, 'explicit'> & { explicit?: true | 'use filter(preferences.allows)' };
export type SearchResults<T = CatalogueTrack> = { query: string; artists: CatalogueArtist[]; albums: CatalogueAlbum[]; tracks: T[] };
export type ArtistDetail<T extends ListedTrack = ListedTrack, A extends CatalogueArtist = CatalogueArtist, B extends CatalogueAlbum = CatalogueAlbum> = {
	artist: A; albums: B[]; top_tracks: T[];
};
export type OwnedArtistDetail = ArtistDetail<Owned<ListedTrack>, Owned<CatalogueArtist>, Owned<CatalogueAlbum>>;
export type AlbumVersion = {
	release_mbid: string; title: string; year: number | null; countries: string[]; track_count: number; playable_count: number;
};
export type AlbumDetail<T extends ListedTrack = ListedTrack, A extends CatalogueAlbum = CatalogueAlbum> = {
	album: A; tracks: T[]; versions: AlbumVersion[];
};
export type OwnedAlbumDetail = AlbumDetail<Owned<ListedTrack>, Owned<CatalogueAlbum>>;
export type ChartPeriod = 'day' | 'week';
export type ChartTrack<T = CatalogueTrack> = { rank: number; plays: number; track: T };
export type ChartAlbum = { rank: number; plays: number; album: CatalogueAlbum };

const MBID = /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i;
export const isMbid = (value: string) => MBID.test(value);
const ROW_LIMIT = 500;
const GENRE_LIMIT = 5000;
export type Json = Record<string, unknown>;

export const obj = (value: unknown): Json | null =>
	typeof value === 'object' && value !== null && !Array.isArray(value) ? (value as Json) : null;
export const text = (value: unknown) => (typeof value === 'string' && value.trim() ? value : null);
export const id = (value: unknown) => (typeof value === 'string' && MBID.test(value) ? value.toLowerCase() : null);
const count = (value: unknown) => (typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null);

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
		release_mbid, art_url: albumArt(mbid, release_mbid, row.art_url),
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
	// Search names a song's place on its edition as one `position` pair.
	const [medium_no, track_no] = Array.isArray(row.position) ? row.position : [row.medium_no, row.track_no];
	const artists = credits(row.artists), artist_credit = text(row.artist_credit);
	return {
		mbid, title, artist: text(row.artist), artist_mbid: id(row.artist_mbid), release_mbid, release: text(row.release),
		year: count(row.year), duration_ms: count(row.duration_ms), medium_no: count(medium_no), track_no: count(track_no),
		art_url: catalogueArt('release', release_mbid, row.art_url), available: row.available,
		...(artists.length && { artists }), ...(artist_credit && { artist_credit }),
		...(plays !== null && { plays }), ...(track_id && { track_id }), ...(row.other_version === true && { other_version: true as const }), ...(row.explicit === true && { explicit: true as const })
	};
}

export const parseTracks = (value: unknown) => rows(value, track);

export function parseSearch(value: unknown): SearchResults<ListedTrack> {
	const body = obj(value) ?? {};
	return { query: text(body.query) ?? '', artists: rows(body.artists, artist), albums: rows(body.albums, album), tracks: rows(body.tracks, track) };
}

export function parseArtist(value: unknown): ArtistDetail {
	const body = obj(value) ?? {};
	const head = artist(obj(body.artist) ?? {});
	if (!head) throw new Error('Invalid artist');
	// The API limits the shared cards and adds every one this member can play.
	const albums = rows(body.albums, album, Infinity);
	// A group link can open the most playable edition, even when it already has its own card.
	const editions = new Set(albums.filter(a => !a.original && a.release_mbid).map(a => a.mbid));
	for (const a of albums) if (a.original && editions.has(a.mbid)) a.hasSeparateEdition = true;
	return { artist: head, albums, top_tracks: rows(body.top_tracks, track) };
}

export function parseAlbum(value: unknown): AlbumDetail {
	const body = obj(value) ?? {};
	const head = album(obj(body.album) ?? {});
	if (!head) throw new Error('Invalid album');
	// Read the full edition returned by the album API so later positions remain playable.
	const tracks = rows(body.tracks, (row) => track({ ...row, release_mbid: row.release_mbid ?? head.release_mbid }), Infinity)
		.map((row) => ({ ...row, release: row.release ?? head.title, art_url: row.art_url ?? head.art_url }));
	return { album: head, tracks, versions: rows(body.versions, version) };
}

const CHART_LIMIT = 50;

function chartRows<T extends { rank: number }>(value: unknown, parse: (row: Json) => T | null): T[] {
	return rows(obj(value)?.items, parse).sort((a, b) => a.rank - b.rank).slice(0, CHART_LIMIT);
}

export const parseTrackChart = (value: unknown): ChartTrack<ListedTrack>[] => chartRows(value, (row) => {
	const rank = count(row.rank), plays = count(row.plays), item = track(obj(row.track) ?? {});
	return rank && plays !== null && item?.available ? { rank, plays, track: item } : null;
});

export const parseAlbumChart = (value: unknown): ChartAlbum[] => chartRows(value, (row) => {
	const rank = count(row.rank), plays = count(row.plays), item = album(obj(row.album) ?? {});
	return rank && plays !== null && item ? { rank, plays, album: item } : null;
});

const playable = (tracks: ListedTrack[], only: boolean) => (only ? tracks.filter((row) => row.available) : tracks);

export async function searchCatalogue(owner: ListenerOwner, q: string, type: 'artist' | 'album' | 'track' | undefined, signal: AbortSignal, limit?: number, playableOnly = false): Promise<SearchResults<Owned<ListedTrack>>> {
	const query = new URLSearchParams({ q: q.trim(), ...(type && { type }), ...(limit && { limit: String(limit) }), ...(playableOnly && { playable: '1' }) });
	const found = parseSearch(await owner.api.get(`/v1/search?${query}`, undefined, signal));
	return { ...found, tracks: owner.ownAll(playable(found.tracks, playableOnly)) };
}

const TAG = /(?:^|\s)(?:(?:artist|album|track|genre|label):(?:"[^"]*"|\S+)|year:\d{4}(?:-\d{4})?|tag:new)(?=\s|$)/gi;
const LYRICS_WORDS = 3;
const lyricsText = (q: string) => q.replace(TAG, ' ').trim().replace(/\s+/g, ' ');
/** Counts words as the API does or fewer: it answers a query it counts under three words in with an error. */
export const lyricsSearchable = (q: string) => (lyricsText(q).match(/[\p{L}\p{N}][\p{L}\p{M}\p{N}]*/gu)?.length ?? 0) >= LYRICS_WORDS;

export async function searchLyrics(owner: ListenerOwner, q: string, signal: AbortSignal, limit?: number, playableOnly = false): Promise<Owned<ListedTrack>[]> {
	const query = new URLSearchParams({ q: lyricsText(q), ...(limit && { limit: String(limit) }), ...(playableOnly && { playable: '1' }) });
	const body = obj(await owner.api.get(`/v1/search/lyrics?${query}`, undefined, signal));
	return owner.ownAll(playable(rows(body?.items, (row) => {
		const parsed = track(row), snippet = text(row.snippet);
		return parsed && snippet ? { ...parsed, snippet } : null;
	}), playableOnly));
}

export async function readArtist(owner: ListenerOwner, mbid: string, signal: AbortSignal, playableOnly = false): Promise<OwnedArtistDetail> {
	if (!id(mbid)) throw new TypeError('Invalid artist MBID');
	const detail = parseArtist(await owner.api.get(`/v1/artists/${mbid}${playableOnly ? '?playable=1' : ''}`, undefined, signal));
	return {
		artist: owner.own(detail.artist),
		albums: owner.ownAll(detail.albums),
		top_tracks: owner.ownAll(playable(detail.top_tracks, playableOnly))
	};
}

export async function readAlbum(owner: ListenerOwner, mbid: string, signal: AbortSignal, playableOnly = false): Promise<OwnedAlbumDetail> {
	const detail = await readBoundAlbum(owner.api, mbid, signal, playableOnly);
	return {
		album: owner.own(detail.album),
		tracks: owner.ownAll(detail.tracks),
		versions: detail.versions
	};
}

export type Reader = Pick<ListenerOwner['api'], 'get'>;

export function parseTrack(value: unknown): CatalogueTrack | null {
	const row = obj(value);
	return row ? track({ available: true, ...row }) : null;
}

export async function readBoundAlbum(client: Reader, mbid: string, signal: AbortSignal, playableOnly = false) {
	const releaseId = id(mbid);
	if (!releaseId) throw new TypeError('Invalid album MBID');
	const body = await client.get(`/v1/release-groups/${releaseId}${playableOnly ? '?playable=1' : ''}`, undefined, signal)
		.catch(async (cause: unknown) => {
			if (!(cause instanceof ApiError && cause.status === 404)) throw cause;
			// A release without a catalogue group still has its own track list.
			const detail = obj(await client.get(`/v1/releases/${releaseId}`, undefined, signal));
			const release = obj(detail?.release);
			if (!release || id(release.mbid) !== releaseId) throw new Error('Invalid release');
			return {
				album: { ...release, type: release.release_type, release_mbid: releaseId },
				tracks: detail?.tracks
			};
		});
	const detail = parseAlbum(body);
	const versions = playableOnly
		? detail.versions.filter((v) => v.playable_count > 0 || v.release_mbid === detail.album.release_mbid)
		: detail.versions;
	return { ...detail, tracks: playable(detail.tracks, playableOnly), versions };
}

/** A saved song: its recording and, when it was saved on one, the edition and place it plays. */
export type SavedSong = { mbid: RecordingId; release_mbid?: string | null; place?: { medium_no: number; track_no: number } | null };
/** One key per saved song: a recording alone, or with its edition. */
export const songKey = (song: RecordingId | SavedSong) => typeof song === 'string' ? song
	: [song.mbid, song.release_mbid, song.release_mbid && song.place && `${song.place.medium_no}.${song.place.track_no}`].filter(Boolean).join('@');

/** A song saved on an edition reads as that edition's copy or as unavailable, never as another edition's. */
export async function readBoundTrack(client: Reader, song: RecordingId | SavedSong, signal: AbortSignal): Promise<CatalogueTrack | null> {
	const { mbid, release_mbid: release, place } = typeof song === 'string' ? { mbid: song } : song;
	if (!id(mbid) || (release && !id(release))) return null;
	const at = place ? `&disc=${place.medium_no}&track=${place.track_no}` : '';
	try {
		const row = obj(await client.get(`/v1/tracks/${mbid}${release ? `?release=${release}${at}` : ''}`, undefined, signal));
		return row && track({ available: true, ...row });
	} catch (cause) {
		if (cause instanceof ApiError && cause.status === 404) return null;
		throw cause;
	}
}

export async function readTrack(owner: ListenerOwner, song: RecordingId | SavedSong, signal: AbortSignal) {
	const track = await readBoundTrack(owner.api, song, signal);
	return track && owner.own(track);
}

export async function readTracks(owner: ListenerOwner, songs: readonly (RecordingId | SavedSong)[], signal: AbortSignal, cache = new Map<string, Owned<CatalogueTrack> | null>()) {
	const todo = [...new Map(songs.map((song) => [songKey(song), song])).entries()].filter(([key]) => !cache.has(key));
	let next = 0;
	const lane = async () => {
		for (let item = todo[next++]; item; item = todo[next++]) cache.set(item[0], await readTrack(owner, item[1], signal));
	};
	await Promise.all(Array.from({ length: Math.min(4, todo.length) }, lane));
	return cache;
}

export type AreaRef = { mbid: string; name: string; iso_3166_1: string | null };
export type GenreRef = { mbid: string; name: string };
/** MusicBrainz date precision: `YYYY`, `YYYY-MM` or `YYYY-MM-DD`. */
export type PartialDate = string;
export type ArtistFacts = {
	artist: CatalogueArtist; area: AreaRef | null; begin_area: AreaRef | null;
	life_span: { begin: PartialDate | null; end: PartialDate | null; ended: boolean };
	aliases: { name: string; locale: string | null; primary: boolean }[];
	genres: GenreRef[];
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

export const readArtistAbout = async (owner: ListenerOwner, mbid: string, signal: AbortSignal) =>
	orNull(owner.api.get(`/v1/artists/${checked(mbid, 'artist')}/about`, undefined, signal).then(parseArtistAbout));

export const readRelatedArtists = async (owner: ListenerOwner, mbid: string, signal: AbortSignal, limit?: number) =>
	orNull(owner.api.get(`/v1/artists/${checked(mbid, 'artist')}/related${limit ? `?limit=${limit}` : ''}`, undefined, signal).then(parseRelated));

export const readGenres = (owner: ListenerOwner, signal: AbortSignal) => owner.api.get('/v1/genres', undefined, signal).then(parseGenres);

export async function readGenreArtists(owner: ListenerOwner, mbid: string, signal: AbortSignal, page: { limit?: number; cursor?: string } = {}) {
	const query = new URLSearchParams({ ...(page.limit && { limit: String(page.limit) }), ...(page.cursor && { cursor: page.cursor }) });
	return orNull(owner.api.get(`/v1/genres/${checked(mbid, 'genre')}/artists${query.size ? `?${query}` : ''}`, undefined, signal).then(parseGenreArtists));
}

export const readReleaseInfo = async (owner: ListenerOwner, mbid: string, signal: AbortSignal) =>
	orNull(owner.api.get(`/v1/release-groups/${checked(mbid, 'album')}/info`, undefined, signal).then(parseReleaseInfo));

export const readTrackCredits = async (owner: ListenerOwner, mbid: RecordingId, signal: AbortSignal) =>
	orNull(owner.api.get(`/v1/tracks/${checked(mbid, 'track')}/credits`, undefined, signal).then(parseCredits));

export const artistImagePath = (mbid: string, size: ArtSize = 500) => artUrl('artist', mbid, size);

export type ArtistLink = { label: string; url: string };
export type ArtistAbout = {
	type: string | null; country: string | null; links: ArtistLink[];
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

export const parseArtistExtras = (value: unknown): ArtistAbout => about(obj(obj(value)?.about) ?? {});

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

export async function readArtistExtras(owner: ListenerOwner, mbid: string, signal: AbortSignal) {
	if (!id(mbid)) throw new TypeError('Invalid artist MBID');
	return parseArtistExtras(await owner.api.get(`/v1/artists/${mbid}/extras`, undefined, signal));
}

export async function readArtistPick(owner: ListenerOwner, mbid: string, signal: AbortSignal): Promise<Owned<CatalogueTrack> | null> {
	if (!id(mbid)) throw new TypeError('Invalid artist MBID');
	const pick = parseArtistPick(await owner.api.get(`/v1/artists/${mbid}/pick`, undefined, signal));
	return pick ? owner.own(pick) : null;
}

export async function readArtistSection(owner: ListenerOwner, mbid: string, section: ArtistSection['section'], signal: AbortSignal) {
	if (!id(mbid)) throw new TypeError('Invalid artist MBID');
	return parseArtistSection(await owner.api.get(`/v1/artists/${mbid}/sections/${section}`, undefined, signal));
}

export async function readTrackChart(owner: ListenerOwner, period: ChartPeriod, signal: AbortSignal): Promise<ChartTrack<Owned<ListedTrack>>[]> {
	return parseTrackChart(await owner.api.get(`/v1/charts/tracks/${period}`, undefined, signal))
		.map((entry) => ({ ...entry, track: owner.own(entry.track) }));
}

export async function readAlbumChart(owner: ListenerOwner, period: ChartPeriod, signal: AbortSignal) {
	return parseAlbumChart(await owner.api.get(`/v1/charts/albums/${period}`, undefined, signal));
}

export async function readTrending(owner: ListenerOwner, signal: AbortSignal): Promise<ChartTrack<Owned<ListedTrack>>[]> {
	return parseTrackChart(await owner.api.get('/v1/charts/trending', undefined, signal))
		.map((entry) => ({ ...entry, track: owner.own(entry.track) }));
}
