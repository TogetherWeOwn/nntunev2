import { SESSION_BINDING_HEADER } from '../auth-fence.js';
import { PUBLIC_API_BASE_URL } from '$app/env/public';
import type { ListenerOwner } from '../listener/ownership.js';
import { ApiClient, ApiError, isNonEmptyString } from './client.js';

export interface PlaylistFolder { id: string; name: string }
export interface PlaylistSummary {
	id: string; name: string; description: string; is_public: boolean; folder_id: string | null;
	track_count: number; cover_url: string | null; updated_at: number;
	/** Grows with every change of the cover, also a removal. An API from before it does not say. */
	cover_version?: number;
	/** The slot of the Daylist this playlist was saved from. */
	daylist?: string;
	/** Set only in this browser: what to say in place of Private or Public while that is not certain. */
	pending?: 'Making private…' | 'Making public…' | 'Deleting…' | 'Visibility unknown';
}
/** Disc and track number identifying a particular choice on a release. */
export interface Place { medium_no: number; track_no: number }
/** One position in a playlist. `id` is the recording for a song added once, else the row's own id. */
export interface PlaylistEntry {
	id: string; track_mbid: string | null; release_mbid: string | null; place?: Place; title: string | null; artist: string | null; album: string | null;
}
export interface PlaylistDetail extends PlaylistSummary { track_mbids: string[]; entries: PlaylistEntry[] }
/** A row of a playlist from another service, as its file names it. */
export interface ExportNames { title: string; artist: string; album: string }
export interface ImportChoice {
	track_mbid: string; release_mbid: string; place?: Place; title: string; artist: string; album: string; year: number | null;
	duration_ms: number | null; track_count: number; disc_count: number; country: string | null; available: boolean; edition_label?: 'clean' | 'explicit';
}
export interface ImportPreviewRow { match: 'matched' | 'uncertain' | 'not_found'; choices: ImportChoice[] }
export type ImportRow = { track_mbid: string; release_mbid: string; place?: Place } | ExportNames;
export interface PlaylistLibrary { folders: PlaylistFolder[]; playlists: PlaylistSummary[] }
export type PlaylistPatch = Partial<Pick<PlaylistSummary, 'name' | 'description' | 'is_public' | 'folder_id'>>;
export interface LocalPlaylist { local_id: string; name: string; track_mbids: string[] }
/** A song as a page had it: the published copy it played, and the edition it showed. A recording alone names neither. */
export interface NewSong { track_mbid: string; track_id?: string; release_mbid?: string; place?: Place }

const invalidPlaylists = (status: number) => new ApiError(status, 'request_failed', 'Invalid playlist response', null, false);
const record = (value: unknown): Record<string, unknown> | null =>
	typeof value === 'object' && value !== null && !Array.isArray(value) ? (value as Record<string, unknown>) : null;
const text = (value: unknown): value is string => typeof value === 'string';

function toFolder(value: unknown): PlaylistFolder | null {
	const row = record(value);
	return row && isNonEmptyString(row.id) && text(row.name) ? { id: row.id, name: row.name } : null;
}

function toPlaylist(value: unknown): PlaylistSummary | null {
	const row = record(value);
	if (!row || !isNonEmptyString(row.id) || !text(row.name) || typeof row.is_public !== 'boolean') return null;
	return {
		id: row.id, name: row.name, description: text(row.description) ? row.description : '', is_public: row.is_public,
		folder_id: isNonEmptyString(row.folder_id) ? row.folder_id : null,
		track_count: typeof row.track_count === 'number' ? row.track_count : 0,
		cover_url: isNonEmptyString(row.cover_url) && (/^\/(?!\/)/.test(row.cover_url) || row.cover_url.startsWith('https://')) ? row.cover_url : null,
		cover_version: typeof row.cover_version === 'number' ? row.cover_version : undefined,
		updated_at: typeof row.updated_at === 'number' ? row.updated_at : 0,
		daylist: isNonEmptyString(row.daylist) ? row.daylist : undefined
	};
}

const song = (mbid: string): PlaylistEntry => ({ id: mbid, track_mbid: mbid, release_mbid: null, title: null, artist: null, album: null });
const optional = (value: unknown) => (text(value) ? value : null);
const position = (n: unknown): n is number => typeof n === 'number' && Number.isInteger(n) && n >= 0 && n <= 32767;
const placeOf = (value: unknown): Place | undefined => {
	const place = record(value);
	return place && position(place.medium_no) && position(place.track_no) ? { medium_no: place.medium_no, track_no: place.track_no } : undefined;
};

function toEntry(value: unknown): PlaylistEntry | null {
	const row = record(value);
	if (!row || !isNonEmptyString(row.id)) return null;
	if (row.track_mbid != null && !text(row.track_mbid)) return null;
	if (row.release_mbid != null && !text(row.release_mbid)) return null;
	if (row.place != null && (!row.release_mbid || !placeOf(row.place))) return null;
	const entry = {
		id: row.id, track_mbid: optional(row.track_mbid), release_mbid: optional(row.release_mbid), ...(placeOf(row.place) && { place: placeOf(row.place) }),
		title: optional(row.title), artist: optional(row.artist), album: optional(row.album)
	};
	return entry.track_mbid || entry.title ? entry : null;
}

function toPlaylistDetail(value: unknown, status: number): PlaylistDetail {
	const head = toPlaylist(value), mbids = record(value)?.track_mbids, listed = record(value)?.positions ?? record(value)?.entries;
	if (!head || !Array.isArray(mbids) || !mbids.every(text)) throw invalidPlaylists(status);
	if (listed !== undefined && !Array.isArray(listed)) throw invalidPlaylists(status);
	const entries = listed ? listed.map(toEntry) : mbids.map(song);
	if (!entries.every((entry) => entry !== null) || new Set(entries.map((entry) => entry.id)).size !== entries.length) throw invalidPlaylists(status);
	const originals = entries.filter((entry) => entry.id === entry.track_mbid);
	if (originals.length !== mbids.length || originals.some((entry, i) => entry.id !== mbids[i])) throw invalidPlaylists(status);
	return { ...head, track_mbids: mbids, entries };
}

function toChoice(value: unknown): ImportChoice | null {
	const row = record(value);
	if (!row || ![row.track_mbid, row.release_mbid, row.title, row.artist, row.album].every(text) || typeof row.available !== 'boolean' || (row.place != null && !placeOf(row.place))) return null;
	const number = (field: unknown) => (typeof field === 'number' ? field : null);
	return {
		track_mbid: row.track_mbid as string, release_mbid: row.release_mbid as string, ...(placeOf(row.place) && { place: placeOf(row.place) }), title: row.title as string,
		artist: row.artist as string, album: row.album as string, year: number(row.year), duration_ms: number(row.duration_ms),
		track_count: number(row.track_count) ?? 0, disc_count: number(row.disc_count) ?? 1, country: typeof row.country === 'string' ? row.country : null, available: row.available,
		edition_label: row.edition_label === 'clean' || row.edition_label === 'explicit' ? row.edition_label : undefined
	};
}

function toPreviewRow(value: unknown): ImportPreviewRow | null {
	const row = record(value), choices = Array.isArray(row?.choices) ? row.choices.map(toChoice) : null;
	if (!row || !['matched', 'uncertain', 'not_found'].includes(row.match as string) || !choices?.every((choice) => choice)) return null;
	return { match: row.match as ImportPreviewRow['match'], choices: choices as ImportChoice[] };
}

async function orderHash(mbids: readonly string[]): Promise<string> {
	const sum = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(mbids.join().toLowerCase()));
	return Array.from(new Uint8Array(sum), (byte) => byte.toString(16).padStart(2, '0')).join('');
}

const PLAYLISTS = '/v1/me/playlists';
const PLAYLIST_FOLDERS = '/v1/me/playlist-folders';
const SESSION = '/v1/me/likes/session';
export class EditionRejected extends ApiError {}

export class PlaylistClient extends ApiClient {
	private async playlistJson<T>(path: string, method: string, body?: unknown, headers?: Record<string, string>): Promise<T> {
		return this.request<T>(path, body === undefined ? { method, headers } : {
			method, headers: { ...headers, 'content-type': 'application/json' }, body: JSON.stringify(body)
		}).catch((cause) => {
			// Older APIs reject the entire body. Retrying with MBIDs would lose the chosen copy.
			if (record(body)?.tracks && cause instanceof ApiError && cause.code === 'validation_failed' && cause.message === 'invalid request body') {
				throw Object.assign(new EditionRejected(cause.status, cause.code, cause.message), cause);
			}
			throw cause;
		});
	}

	async listPlaylists(signal?: AbortSignal): Promise<PlaylistLibrary> {
		const body = record(await this.get<unknown>(PLAYLISTS, undefined, signal));
		const folders = Array.isArray(body?.folders) ? body.folders.map(toFolder) : null;
		const playlists = Array.isArray(body?.playlists) ? body.playlists.map(toPlaylist) : null;
		if (!folders?.every((row) => row) || !playlists?.every((row) => row)) throw invalidPlaylists(200);
		return { folders: folders as PlaylistFolder[], playlists: playlists as PlaylistSummary[] };
	}

	/** With `daylist`, the playlist already saved from that slot is the answer, unchanged. It goes in the query because an API from before it refuses a body with a name it does not know. */
	async createPlaylist(input: { name?: string; description?: string; folder_id?: string; track_mbids?: string[]; tracks?: NewSong[]; request_key?: string }, daylist?: string): Promise<PlaylistSummary> {
		const path = daylist ? `${PLAYLISTS}?${new URLSearchParams({ daylist })}` : PLAYLISTS;
		const row = toPlaylist(await this.playlistJson<unknown>(path, 'POST', input));
		if (!row) throw invalidPlaylists(201);
		return row;
	}

	// Older APIs ignore the query and return a complete detail. Large responses
	// from a paging API must describe one consistent ordering before we expose it.
	private async readDetail(path: string, signal?: AbortSignal): Promise<PlaylistDetail> {
		const read = async (offset: number) => record(await this.get<unknown>(`${path}?positions=${offset}`, undefined, signal));
		const first = await read(0);
		if (!first || first.revision === undefined) return toPlaylistDetail(first, 200);
		const { revision, track_count: count } = first;
		if (!isNonEmptyString(revision) || !position(count) || count > 5000) throw invalidPlaylists(200);
		const entries: unknown[] = [];
		let page = first;
		// 5,000 rows of three 300-character labels fit well within 32 pages
		// even at four UTF-8 bytes per character. Bound a faulty server too.
		for (let n = 0; n < 32; n++) {
			if (page.id !== first.id || page.revision !== revision || page.offset !== entries.length || page.track_count !== count ||
				!Array.isArray(page.entries) || !page.entries.length || entries.length + page.entries.length > count) throw invalidPlaylists(200);
			entries.push(...page.entries);
			if (entries.length === count) return toPlaylistDetail({ ...first, entries }, 200);
			const next = await read(entries.length);
			if (!next) throw invalidPlaylists(200);
			page = next;
		}
		throw invalidPlaylists(200);
	}

	readPlaylist(id: string, signal?: AbortSignal): Promise<PlaylistDetail> {
		return this.readDetail(`${PLAYLISTS}/${encodeURIComponent(id)}`, signal);
	}

	readPublicPlaylist(id: string, signal?: AbortSignal): Promise<PlaylistDetail> {
		return this.readDetail(`/v1/public-playlists/${encodeURIComponent(id)}`, signal);
	}

	async searchPublicPlaylists(q: string, limit: number, signal?: AbortSignal): Promise<PlaylistSummary[]> {
		const items = record(await this.get<unknown>(`/v1/search/playlists?${new URLSearchParams({ q, limit: String(limit) })}`, undefined, signal))?.items;
		const rows = Array.isArray(items) ? items.map(toPlaylist) : null;
		if (!rows?.every((row) => row)) throw invalidPlaylists(200);
		return rows as PlaylistSummary[];
	}

	/** `signIn` is the session binding of who sends it. The server refuses it with 412 if it goes out with the cookie of another sign-in. */
	async patchPlaylist(id: string, patch: PlaylistPatch, signIn?: string): Promise<PlaylistSummary> {
		const row = toPlaylist(await this.playlistJson<unknown>(`${PLAYLISTS}/${encodeURIComponent(id)}`, 'PATCH', patch, signIn ? { [SESSION_BINDING_HEADER]: signIn } : undefined));
		if (!row) throw invalidPlaylists(200);
		return row;
	}

	async deletePlaylist(id: string): Promise<void> {
		await this.playlistJson<unknown>(`${PLAYLISTS}/${encodeURIComponent(id)}`, 'DELETE');
	}

	async duplicatePlaylist(id: string, request_key: string): Promise<PlaylistSummary> {
		const row = toPlaylist(await this.playlistJson<unknown>(`${PLAYLISTS}/${encodeURIComponent(id)}/duplicate`, 'POST', { request_key }));
		if (!row) throw invalidPlaylists(201);
		return row;
	}

	async addPlaylistTracks(id: string, input: { tracks: NewSong[] } | { track_mbids: string[] }): Promise<void> {
		await this.playlistJson<unknown>(`${PLAYLISTS}/${encodeURIComponent(id)}/tracks`, 'POST', input);
	}

	async enhancePlaylistTracks(id: string, input: { tracks: NewSong[] } | { track_mbids: string[] }, request_key: string): Promise<PlaylistDetail & { added_mbids: string[] }> {
		const body = await this.playlistJson<unknown>(`${PLAYLISTS}/${encodeURIComponent(id)}/tracks`, 'POST', { ...input, request_key });
		const added = record(body)?.added_mbids;
		if (!Array.isArray(added) || !added.every(text)) throw invalidPlaylists(200);
		return { ...toPlaylistDetail(body, 200), added_mbids: added };
	}

	async undoPlaylistEnhance(id: string, request_key: string): Promise<PlaylistDetail> {
		return toPlaylistDetail(await this.playlistJson<unknown>(`${PLAYLISTS}/${encodeURIComponent(id)}/tracks`, 'DELETE', { request_key }), 200);
	}

	async removePlaylistTrack(id: string, mbid: string): Promise<void> {
		await this.playlistJson<unknown>(`${PLAYLISTS}/${encodeURIComponent(id)}/tracks/${encodeURIComponent(mbid)}`, 'DELETE');
	}

	/** Chooses the place of one row, which must still hold this song on this release and the place `seen`, null for none. */
	async placePlaylistTrack(id: string, entry: string, song: { track_mbid: string; release_mbid: string; seen: Place | null; place: Place }): Promise<void> {
		await this.playlistJson<unknown>(`${PLAYLISTS}/${encodeURIComponent(id)}/tracks/${encodeURIComponent(entry)}`, 'PUT', song);
	}

	/** `from` is the order that this one changes. The server refuses with 409 if another device has saved a different one since. It goes in the query for the same reason as `daylist`. */
	async reorderPlaylistTracks(id: string, track_mbids: readonly string[], from?: readonly string[]): Promise<void> {
		const query = from ? `?${new URLSearchParams({ from: await orderHash(from) })}` : '';
		await this.playlistJson<unknown>(`${PLAYLISTS}/${encodeURIComponent(id)}/tracks/order${query}`, 'PUT', { track_mbids });
	}

	async writePlaylistCover(id: string, cover: Blob | null): Promise<void> {
		const path = `${PLAYLISTS}/${encodeURIComponent(id)}/cover`;
		if (!cover) return void await this.playlistJson<unknown>(path, 'DELETE');
		await this.request<unknown>(path, { method: 'PUT', headers: { 'content-type': 'image/jpeg' }, body: cover });
	}

	async playlistRecommendations(id: string, limit: number, signal?: AbortSignal): Promise<unknown> {
		return this.get<unknown>(`${PLAYLISTS}/${encodeURIComponent(id)}/recommendations?limit=${limit}`, undefined, signal);
	}

	async createPlaylistFolder(name: string): Promise<PlaylistFolder> {
		const row = toFolder(await this.playlistJson<unknown>(PLAYLIST_FOLDERS, 'POST', { name }));
		if (!row) throw invalidPlaylists(201);
		return row;
	}

	async renamePlaylistFolder(id: string, name: string): Promise<void> {
		await this.playlistJson<unknown>(`${PLAYLIST_FOLDERS}/${encodeURIComponent(id)}`, 'PATCH', { name });
	}

	async deletePlaylistFolder(id: string): Promise<void> {
		await this.playlistJson<unknown>(`${PLAYLIST_FOLDERS}/${encodeURIComponent(id)}`, 'DELETE');
	}

	/** True if the sign-in with this mark can change the playlists of this member no more: it has ended, or it was someone else's. `end` ends it first. */
	async isSignInOver(mark: string, end = false): Promise<boolean> {
		const headers = { [SESSION_BINDING_HEADER]: mark };
		if (end) await this.playlistJson<unknown>(SESSION, 'DELETE', undefined, headers).catch(() => {});
		const said = record(await this.get<unknown>(SESSION, headers));
		return said?.ended === true || said?.same_member === false;
	}

	/** `signIn` is the session binding that the playlists belong to. The server refuses them with 412 if the request goes out with the cookie of another sign-in. */
	async importPlaylists(playlists: readonly LocalPlaylist[], signIn: string): Promise<void> {
		const result = record(await this.playlistJson<unknown>(`${PLAYLISTS}/import`, 'POST', { session_binding: signIn, playlists }));
		// Older servers returned only IDs and could silently collapse repeated songs.
		const rows = result?.playlists;
		if (!Array.isArray(rows) || rows.length !== playlists.length || !playlists.every(({ local_id, track_mbids }, i) => {
			const row = record(rows[i]);
			return row?.local_id === local_id.trim() && (row.deleted === true || row.track_count === track_mbids.length);
		})) {
			console.warn('Playlist import did not confirm every track. Keeping device copies.');
			throw invalidPlaylists(200);
		}
	}

	/** Reads only. `playlist_id` names the playlist this file already made, if any. */
	async previewImport(source: string, rows: readonly ExportNames[], signal?: AbortSignal): Promise<{ preview: string; playlist_id: string | null; rows: ImportPreviewRow[] }> {
		const body = record(await this.request<unknown>(`${PLAYLISTS}/import/preview`, {
			method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ source, rows }), signal
		}));
		const found = Array.isArray(body?.rows) ? body.rows.map(toPreviewRow) : null;
		if (!body || !isNonEmptyString(body.preview) || !found?.every((row) => row) || found.length !== rows.length) throw invalidPlaylists(200);
		return { preview: body.preview, playlist_id: isNonEmptyString(body.playlist_id) ? body.playlist_id : null, rows: found as ImportPreviewRow[] };
	}

	async confirmImport(source: string, name: string, rows: readonly ImportRow[], preview: string): Promise<{ id: string; created: boolean }> {
		const body = record(await this.playlistJson<unknown>(`${PLAYLISTS}/import/confirm`, 'POST', { source, name, rows, preview }));
		if (!body || !isNonEmptyString(body.id) || typeof body.created !== 'boolean') throw invalidPlaylists(200);
		return { id: body.id, created: body.created };
	}
}

const PLAYLIST_CLIENT_KEY = Symbol('nntune.listener.playlistClient');

export const playlistClient = (owner: ListenerOwner): PlaylistClient =>
	owner.store(PLAYLIST_CLIENT_KEY, (scope) =>
		new PlaylistClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner: scope.session } })
	);

export const pendingPlaylistClient = (options: ConstructorParameters<typeof PlaylistClient>[0]) =>
	new PlaylistClient(options);
