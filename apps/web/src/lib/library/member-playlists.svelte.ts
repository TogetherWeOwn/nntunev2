import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiError } from '../api/client.js';
import {
	PlaylistClient, type LocalPlaylist, type PlaylistDetail, type PlaylistFolder, type PlaylistLibrary, type PlaylistPatch, type PlaylistSummary
} from '../api/playlist-client.js';
import { observeAccountSession } from '../auth-fence.js';
import { isMbid, parseTracks, type CatalogueTrack } from '../catalogue/client.js';
import { pushToast } from '../shell/toasts.js';
import { saved } from './saved.svelte.js';

export const MAX_PLAYLIST_NAME = 100;
export const MAX_PLAYLIST_DESCRIPTION = 300;

export type PlaylistRead = { own: boolean; playlist: PlaylistDetail };

const cleanName = (name: string) => name.trim().slice(0, MAX_PLAYLIST_NAME);
const now = () => Math.floor(Date.now() / 1000);

/**
 * The signed-in member's playlists and folders. The list is read once per account and every change
 * shows at once; a change the server refuses is reported and the list is read again, so what the
 * screen shows is what the account holds. Ordered tracks are kept only for playlists that were opened
 * or added to in this visit.
 */
function createMemberPlaylists() {
	let playlists = $state.raw<PlaylistSummary[]>([]);
	let folders = $state.raw<PlaylistFolder[]>([]);
	let status = $state<'idle' | 'loading' | 'ready' | 'error'>('idle');
	let tracks = $state.raw<ReadonlyMap<string, readonly string[]>>(new Map());
	const setTracks = (id: string, order: readonly string[]) => (tracks = new Map(tracks).set(id, order));
	const dropTracks = (id: string) => (tracks = new Map([...tracks].filter(([key]) => key !== id)));
	let epoch = 0;
	let loading: Promise<void> | undefined;
	let refreshing: Promise<void> | undefined;
	let importing = false;
	// Writes to one playlist go out one after another, so an order never overtakes the removal before it.
	const lanes = new Map<string, Promise<unknown>>();

	const account = observeAccountSession(() => {
		epoch++;
		playlists = [];
		folders = [];
		status = 'idle';
		loading = refreshing = undefined;
		tracks = new Map();
	});

	async function client() {
		account.prepare();
		const owner = await account.capture();
		if (!owner) throw new Error('No account session');
		return new PlaylistClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } });
	}

	function fail(cause: unknown, message: string) {
		if (cause instanceof DOMException && cause.name === 'AbortError') return;
		// A server error already raised its own reference toast.
		const requestId = cause instanceof ApiError && cause.status < 500 ? cause.requestId : undefined;
		pushToast(message, { requestId });
	}

	function apply({ playlists: rows, folders: groups }: PlaylistLibrary) {
		playlists = rows;
		folders = groups;
	}

	function refresh(): Promise<void> {
		const at = epoch;
		return (refreshing ??= (async () => {
			try {
				const library = await (await client()).listPlaylists();
				if (at === epoch) apply(library);
			} catch {
				// The list on screen stays; the next change or visit reads it again.
			} finally {
				if (at === epoch) refreshing = undefined;
			}
		})());
	}

	async function load(): Promise<void> {
		account.prepare();
		if (status === 'ready') return;
		const at = epoch;
		await (loading ??= (async () => {
			status = 'loading';
			try {
				apply(await (await client()).listPlaylists());
				if (at !== epoch) return;
				status = 'ready';
				void importLegacy();
			} catch {
				if (at !== epoch) return;
				// The rail and menus fall back to an empty list; a page that needs the account reports its own error.
				loading = undefined;
				status = 'error';
			}
		})());
	}

	/**
	 * Playlists an earlier version kept on this device or in the account's saved list move over once. Each part
	 * leaves the saved list only after the account has confirmed it; the import keeps one playlist per `local_id`,
	 * so a part that is sent twice changes nothing.
	 */
	async function importLegacy() {
		if (importing || status !== 'ready') return;
		importing = true;
		const at = epoch;
		try {
			saved.sync();
			await saved.settled();
			// The account takes a body of 320 KiB; a library of long playlists goes up in parts.
			const parts: LocalPlaylist[][] = [];
			let size = 0;
			for (const { id, title, trackIds } of saved.legacyPlaylists) {
				const row = { local_id: id, name: cleanName(title) || 'My playlist', track_mbids: [...new Set(trackIds.filter(isMbid))] };
				const bytes = JSON.stringify(row).length;
				if (!parts.length || size + bytes > 200_000) {
					parts.push([]);
					size = 0;
				}
				parts[parts.length - 1]!.push(row);
				size += bytes;
			}
			for (const part of parts) {
				await (await client()).importPlaylists(part);
				if (at !== epoch) return;
				saved.dropLegacy(part.map(({ local_id }) => local_id));
			}
			if (parts.length) await refresh();
		} catch {
			// Kept where it is and tried again on the next visit.
		} finally {
			importing = false;
		}
	}

	function write<T>(id: string, work: () => Promise<T>): Promise<T> {
		const run = (lanes.get(id) ?? Promise.resolve()).catch(() => undefined).then(work);
		lanes.set(id, run);
		void run.catch(() => undefined).finally(() => { if (lanes.get(id) === run) lanes.delete(id); });
		return run;
	}

	const patchRow = (id: string, change: Partial<PlaylistSummary>) =>
		(playlists = playlists.map((row) => (row.id === id ? { ...row, ...change } : row)));

	/** Shows `change` now, sends `send`, and reads the list again if the server said no. */
	async function change(message: string, show: () => void, send: (api: PlaylistClient) => Promise<unknown>, lane?: string): Promise<boolean> {
		const at = epoch;
		show();
		try {
			const api = await client();
			await (lane ? write(lane, () => send(api)) : send(api));
			return true;
		} catch (cause) {
			if (at !== epoch) return false;
			fail(cause, message);
			if (lane) dropTracks(lane);
			await refresh();
			return false;
		}
	}

	/** `base`, or `base 2`, `base 3` … when the member already has a playlist by that name. */
	function freeName(base: string) {
		const taken = new Set(playlists.map((row) => row.name));
		let n = 1;
		while (taken.has(n === 1 ? base : `${base} ${n}`)) n++;
		return n === 1 ? base : `${base} ${n}`;
	}

	const nameOf = (id: string) => playlists.find((row) => row.id === id)?.name ?? 'your playlist';

	function newName() {
		const taken = new Set(playlists.map((row) => row.name));
		let n = playlists.length + 1;
		while (taken.has(`My playlist #${n}`)) n++;
		return `My playlist #${n}`;
	}

	return {
		get playlists() { return playlists; },
		get folders() { return folders; },
		get status() { return status; },
		get: (id: string) => playlists.find((row) => row.id === id),
		freeName,
		/** Reads the list once per account, and moves any device-local playlists over. */
		load,
		/** The account's API client, for pages that read their own data. */
		client,
		/** The ordered tracks of a playlist opened or added to in this visit, or undefined. */
		tracksOf: (id: string): readonly string[] | undefined => tracks.get(id),
		/** Whether a playlist is known to hold the track; unknown counts as no. */
		holds: (id: string, mbid: string) => tracks.get(id)?.includes(mbid) ?? false,

		/** Your own playlist, or a public one of another member; null when neither exists. */
		async read(id: string, signal?: AbortSignal): Promise<PlaylistRead | null> {
			const api = await client();
			try {
				const playlist = await api.readPlaylist(id, signal);
				setTracks(id, playlist.track_mbids);
				if (!playlists.some((row) => row.id === id)) playlists = [playlist, ...playlists];
				return { own: true, playlist };
			} catch (cause) {
				if (!(cause instanceof ApiError && cause.status === 404)) throw cause;
			}
			try {
				return { own: false, playlist: await api.readPublicPlaylist(id, signal) };
			} catch (cause) {
				if (cause instanceof ApiError && cause.status === 404) return null;
				throw cause;
			}
		},

		async recommendations(id: string, signal?: AbortSignal): Promise<CatalogueTrack[]> {
			const body = await (await client()).playlistRecommendations(id, 20, signal) as { tracks?: unknown } | null;
			return parseTracks(body?.tracks);
		},

		/** Makes “My playlist #N” on the account and returns it; the caller opens it. */
		async create(options: { name?: string; tracks?: readonly string[]; folder?: string } = {}): Promise<PlaylistSummary | undefined> {
			const at = epoch;
			try {
				const track_mbids = [...new Set(options.tracks?.filter(isMbid))];
				const row = await (await client()).createPlaylist({
					name: options.name ?? newName(), ...(track_mbids.length && { track_mbids }), ...(options.folder && { folder_id: options.folder })
				});
				if (at !== epoch) return;
				playlists = [row, ...playlists];
				setTracks(row.id, track_mbids);
				return row;
			} catch (cause) {
				fail(cause, 'We couldn’t make that playlist.');
			}
		},

		update(id: string, patch: PlaylistPatch) {
			const name = patch.name === undefined ? undefined : cleanName(patch.name);
			if (name === '') return Promise.resolve(false);
			const next = { ...patch, ...(name !== undefined && { name }) };
			return change('We couldn’t save that change.', () => patchRow(id, { ...next, updated_at: now() }), (api) => api.patchPlaylist(id, next));
		},

		remove(id: string) {
			return change('We couldn’t delete that playlist.', () => {
				playlists = playlists.filter((row) => row.id !== id);
				dropTracks(id);
			}, (api) => api.deletePlaylist(id));
		},

		async duplicate(id: string): Promise<PlaylistSummary | undefined> {
			const at = epoch;
			try {
				const row = await (await client()).duplicatePlaylist(id);
				if (at !== epoch) return;
				playlists = [row, ...playlists];
				return row;
			} catch (cause) {
				fail(cause, 'We couldn’t duplicate that playlist.');
			}
		},

		/** A track appears once per playlist; ones already in are skipped. Ids that are not recordings are ignored. */
		async add(id: string, ids: readonly string[]): Promise<boolean> {
			const mbids = [...new Set(ids.filter(isMbid))];
			if (!mbids.length) {
				pushToast('That song can’t go in a playlist.');
				return false;
			}
			const have = tracks.get(id);
			const fresh = have ? mbids.filter((mbid) => !have.includes(mbid)) : mbids;
			if (!fresh.length) {
				pushToast(`Already in ${nameOf(id)}`);
				return true;
			}
			const sent = await change('We couldn’t add that song.', () => {
				if (have) {
					setTracks(id, [...have, ...fresh]);
					patchRow(id, { track_count: (playlists.find((row) => row.id === id)?.track_count ?? 0) + fresh.length });
				}
			}, (api) => api.addPlaylistTracks(id, fresh), id);
			if (sent) {
				pushToast(`Added to ${nameOf(id)}`);
				void refresh();
			}
			return sent;
		},

		removeTrack(id: string, mbid: string) {
			const have = tracks.get(id);
			return change('We couldn’t remove that song.', () => {
				if (have) setTracks(id, have.filter((entry) => entry !== mbid));
				patchRow(id, { track_count: Math.max(0, (playlists.find((row) => row.id === id)?.track_count ?? 1) - 1) });
			}, (api) => api.removePlaylistTrack(id, mbid), id);
		},

		reorderTracks(id: string, order: readonly string[]) {
			return change('We couldn’t save the new order.', () => setTracks(id, order), (api) => api.reorderPlaylistTracks(id, order), id);
		},

		/** A cropped JPEG, or null to remove the cover. */
		async setCover(id: string, cover: Blob | null) {
			const done = await change('We couldn’t save the cover.', () => {}, (api) => api.writePlaylistCover(id, cover), id);
			if (done) await refresh();
			return done;
		},

		async createFolder(name: string): Promise<PlaylistFolder | undefined> {
			const clean = cleanName(name);
			if (!clean) return;
			const at = epoch;
			try {
				const row = await (await client()).createPlaylistFolder(clean);
				if (at !== epoch) return;
				folders = [...folders, row];
				return row;
			} catch (cause) {
				fail(cause, 'We couldn’t make that folder.');
			}
		},

		renameFolder(id: string, name: string) {
			const clean = cleanName(name);
			if (!clean) return Promise.resolve(false);
			return change('We couldn’t rename that folder.', () => (folders = folders.map((row) => (row.id === id ? { ...row, name: clean } : row))),
				(api) => api.renamePlaylistFolder(id, clean));
		},

		async deleteFolder(id: string) {
			const done = await change('We couldn’t delete that folder.', () => {
				folders = folders.filter((row) => row.id !== id);
				playlists = playlists.map((row) => (row.folder_id === id ? { ...row, folder_id: null } : row));
			}, (api) => api.deletePlaylistFolder(id));
			if (done) await refresh();
			return done;
		}
	};
}

export const memberPlaylists = createMemberPlaylists();
