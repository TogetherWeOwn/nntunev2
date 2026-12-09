import { ApiClient, ApiError, isNonEmptyString } from './client.js';

export interface PlaylistFolder { id: string; name: string }
export interface PlaylistSummary {
	id: string; name: string; description: string; is_public: boolean; folder_id: string | null;
	track_count: number; cover_url: string | null; updated_at: number;
}
export interface PlaylistDetail extends PlaylistSummary { track_mbids: string[] }
export interface PlaylistLibrary { folders: PlaylistFolder[]; playlists: PlaylistSummary[] }
export type PlaylistPatch = Partial<Pick<PlaylistSummary, 'name' | 'description' | 'is_public' | 'folder_id'>>;
export interface LocalPlaylist { local_id: string; name: string; track_mbids: string[] }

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
		updated_at: typeof row.updated_at === 'number' ? row.updated_at : 0
	};
}

function toPlaylistDetail(value: unknown, status: number): PlaylistDetail {
	const head = toPlaylist(value), mbids = record(value)?.track_mbids;
	if (!head || !Array.isArray(mbids) || !mbids.every(text)) throw invalidPlaylists(status);
	return { ...head, track_mbids: mbids };
}

const PLAYLISTS = '/v1/me/playlists';
const PLAYLIST_FOLDERS = '/v1/me/playlist-folders';
/** The member's playlists and folders. Its own module, so the pages that only sign in never load it. */
export class PlaylistClient extends ApiClient {
	/** Everything under `/v1/me/playlists` is the signed-in member's own; the Worker checks session and Origin. */
	private async playlistJson<T>(path: string, method: string, body?: unknown): Promise<T> {
		return this.request<T>(path, body === undefined ? { method } : {
			method, headers: { 'content-type': 'application/json' }, body: JSON.stringify(body)
		});
	}

	async listPlaylists(signal?: AbortSignal): Promise<PlaylistLibrary> {
		const body = record(await this.get<unknown>(PLAYLISTS, undefined, signal));
		const folders = Array.isArray(body?.folders) ? body.folders.map(toFolder) : null;
		const playlists = Array.isArray(body?.playlists) ? body.playlists.map(toPlaylist) : null;
		if (!folders?.every((row) => row) || !playlists?.every((row) => row)) throw invalidPlaylists(200);
		return { folders: folders as PlaylistFolder[], playlists: playlists as PlaylistSummary[] };
	}

	async createPlaylist(input: { name?: string; description?: string; folder_id?: string; track_mbids?: string[] }): Promise<PlaylistSummary> {
		const row = toPlaylist(await this.playlistJson<unknown>(PLAYLISTS, 'POST', input));
		if (!row) throw invalidPlaylists(201);
		return row;
	}

	async readPlaylist(id: string, signal?: AbortSignal): Promise<PlaylistDetail> {
		return toPlaylistDetail(await this.get<unknown>(`${PLAYLISTS}/${encodeURIComponent(id)}`, undefined, signal), 200);
	}

	/** A public playlist reads for any signed-in member; a private one is the same 404 as a missing one. */
	async readPublicPlaylist(id: string, signal?: AbortSignal): Promise<PlaylistDetail> {
		return toPlaylistDetail(await this.get<unknown>(`/v1/public-playlists/${encodeURIComponent(id)}`, undefined, signal), 200);
	}

	/** Public playlists whose name holds every word of `q`; no owner is named. */
	async searchPublicPlaylists(q: string, limit: number, signal?: AbortSignal): Promise<PlaylistSummary[]> {
		const items = record(await this.get<unknown>(`/v1/search/playlists?${new URLSearchParams({ q, limit: String(limit) })}`, undefined, signal))?.items;
		const rows = Array.isArray(items) ? items.map(toPlaylist) : null;
		if (!rows?.every((row) => row)) throw invalidPlaylists(200);
		return rows as PlaylistSummary[];
	}

	async patchPlaylist(id: string, patch: PlaylistPatch): Promise<PlaylistSummary> {
		const row = toPlaylist(await this.playlistJson<unknown>(`${PLAYLISTS}/${encodeURIComponent(id)}`, 'PATCH', patch));
		if (!row) throw invalidPlaylists(200);
		return row;
	}

	async deletePlaylist(id: string): Promise<void> {
		await this.playlistJson<unknown>(`${PLAYLISTS}/${encodeURIComponent(id)}`, 'DELETE');
	}

	async duplicatePlaylist(id: string): Promise<PlaylistSummary> {
		const row = toPlaylist(await this.playlistJson<unknown>(`${PLAYLISTS}/${encodeURIComponent(id)}/duplicate`, 'POST', {}));
		if (!row) throw invalidPlaylists(201);
		return row;
	}

	/** Tracks already in the playlist are skipped by the Worker. */
	async addPlaylistTracks(id: string, track_mbids: readonly string[]): Promise<void> {
		await this.playlistJson<unknown>(`${PLAYLISTS}/${encodeURIComponent(id)}/tracks`, 'POST', { track_mbids });
	}

	async removePlaylistTrack(id: string, mbid: string): Promise<void> {
		await this.playlistJson<unknown>(`${PLAYLISTS}/${encodeURIComponent(id)}/tracks/${encodeURIComponent(mbid)}`, 'DELETE');
	}

	/** The new order must hold exactly the tracks the playlist has, or the Worker answers 409. */
	async reorderPlaylistTracks(id: string, track_mbids: readonly string[]): Promise<void> {
		await this.playlistJson<unknown>(`${PLAYLISTS}/${encodeURIComponent(id)}/tracks/order`, 'PUT', { track_mbids });
	}

	/** `cover` is an already cropped 512x512 JPEG; null removes the cover. */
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

	/** Safe to repeat: the Worker keeps one playlist per `local_id`. */
	async importPlaylists(playlists: readonly LocalPlaylist[]): Promise<void> {
		await this.playlistJson<unknown>(`${PLAYLISTS}/import`, 'POST', { playlists });
	}
}
