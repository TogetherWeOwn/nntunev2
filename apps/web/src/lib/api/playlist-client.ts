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
export interface Place { medium_no: number; track_no: number }
export interface PlaylistEntry { id: string; track_mbid: string; release_mbid: string | null; place: Place | null }
export interface PlaylistDetail extends PlaylistSummary { track_mbids: string[]; entries?: PlaylistEntry[] }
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

function toPlaylistDetail(value: unknown, status: number): PlaylistDetail {
	const head = toPlaylist(value), mbids = record(value)?.track_mbids;
	if (!head || !Array.isArray(mbids) || !mbids.every(text)) throw invalidPlaylists(status);
	const entries = record(value)?.entries;
	if (entries === undefined) return { ...head, track_mbids: mbids };
	if (!Array.isArray(entries) || entries.length !== mbids.length) throw invalidPlaylists(status);
	const rows = entries.map((item, index): PlaylistEntry => {
		const row = record(item), mbid = mbids[index]!;
		if (!row || row.id !== mbid || row.track_mbid !== mbid || !(row.release_mbid === null || text(row.release_mbid))) throw invalidPlaylists(status);
		const place = record(row.place);
		if (row.place != null && (!row.release_mbid || !place || !Number.isInteger(place.medium_no) || !Number.isInteger(place.track_no))) throw invalidPlaylists(status);
		return { id: mbid, track_mbid: mbid, release_mbid: row.release_mbid, place: place ? { medium_no: Number(place.medium_no), track_no: Number(place.track_no) } : null };
	});
	return { ...head, track_mbids: mbids, entries: rows };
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

	async readPlaylist(id: string, signal?: AbortSignal): Promise<PlaylistDetail> {
		return toPlaylistDetail(await this.get<unknown>(`${PLAYLISTS}/${encodeURIComponent(id)}`, undefined, signal), 200);
	}

	async readPublicPlaylist(id: string, signal?: AbortSignal): Promise<PlaylistDetail> {
		return toPlaylistDetail(await this.get<unknown>(`/v1/public-playlists/${encodeURIComponent(id)}`, undefined, signal), 200);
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
		await this.playlistJson<unknown>(`${PLAYLISTS}/import`, 'POST', { session_binding: signIn, playlists });
	}
}

const PLAYLIST_CLIENT_KEY = Symbol('nntune.listener.playlistClient');

export const playlistClient = (owner: ListenerOwner): PlaylistClient =>
	owner.store(PLAYLIST_CLIENT_KEY, (scope) =>
		new PlaylistClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner: scope.session } })
	);

export const pendingPlaylistClient = (options: ConstructorParameters<typeof PlaylistClient>[0]) =>
	new PlaylistClient(options);
