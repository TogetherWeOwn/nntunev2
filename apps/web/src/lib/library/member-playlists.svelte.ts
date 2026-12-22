import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiError } from '../api/client.js';
import {
	PlaylistClient, type LocalPlaylist, type PlaylistDetail, type PlaylistFolder, type PlaylistPatch, type PlaylistSummary
} from '../api/playlist-client.js';
import { observeAccountSession } from '../auth-fence.js';
import { isMbid, parseTracks, type CatalogueTrack } from '../catalogue/client.js';
import { clearToasts, pushToast } from '../shell/toasts.js';
import { playlistDialogs } from './playlist-dialogs.svelte.js';
import { saved } from './saved.svelte.js';

export const MAX_PLAYLIST_NAME = 100;
export const MAX_PLAYLIST_DESCRIPTION = 300;

export type PlaylistRead = { own: boolean; playlist: PlaylistDetail };

const cleanName = (name: string) => name.trim().slice(0, MAX_PLAYLIST_NAME);
const now = () => Math.floor(Date.now() / 1000);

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
	const lanes = new Map<string, Promise<void>>();
	let edits: Promise<void> | undefined;
	let reads = 0;
	/** Own playlists read one by one, and when: a list asked for before that must not undo it. */
	const details = new Map<string, { at: number; playlist: PlaylistSummary }>();

	const account = observeAccountSession(() => {
		epoch++;
		playlists = [];
		folders = [];
		status = 'idle';
		loading = refreshing = edits = undefined;
		lanes.clear();
		details.clear();
		tracks = new Map();
		playlistDialogs.close();
		clearToasts();
	});

	/** False once the account that started the work has gone. */
	function current(at: number) {
		account.prepare();
		return at === epoch;
	}

	async function client(at?: number) {
		account.prepare();
		at ??= epoch;
		const owner = await account.capture();
		if (!owner || at !== epoch) throw new Error('No account session');
		return new PlaylistClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } });
	}

	function fail(cause: unknown, message: string) {
		if (cause instanceof DOMException && cause.name === 'AbortError') return;
		const requestId = cause instanceof ApiError && cause.status < 500 ? cause.requestId : undefined;
		pushToast(message, { requestId });
	}

	/** Keeps the folder of a row the list has: a reply can still name one that is being deleted. */
	function put(playlist: PlaylistSummary) {
		const row = playlists.find(({ id }) => id === playlist.id);
		if (row) patchRow(row.id, { ...playlist, folder_id: row.folder_id });
		else playlists = [playlist, ...playlists];
	}

	/** A reply that overlaps an edit can predate it, so read once the last edit has settled. */
	async function settled<T>(last: () => Promise<void> | undefined, read: () => Promise<T>, signal?: AbortSignal): Promise<T> {
		const cancelled = signal && new Promise<never>((_, reject) => {
			signal.throwIfAborted();
			signal.addEventListener('abort', () => reject(signal.reason), { once: true });
		});
		for (;;) {
			const edit = last();
			await (cancelled ? Promise.race([edit, cancelled]) : edit);
			const found = await read();
			if (last() === edit) return found;
		}
	}

	async function readLibrary(at: number) {
		const api = await client();
		let asked = 0;
		const library = await settled(() => edits, () => {
			asked = ++reads;
			return api.listPlaylists();
		});
		if (at !== epoch) return;
		({ playlists, folders } = library);
		for (const detail of details.values()) if (detail.at > asked) put(detail.playlist);
	}

	function refresh(): Promise<void> {
		const at = epoch;
		return (refreshing ??= (async () => {
			try {
				await readLibrary(at);
			} catch {} finally {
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
				await readLibrary(at);
				if (at !== epoch) return;
				status = 'ready';
				void importLegacy();
			} catch {
				if (at !== epoch) return;
				loading = undefined;
				status = 'error';
			}
		})());
	}

	async function importLegacy() {
		if (status !== 'ready') return;
		const at = epoch;
		try {
			saved.sync();
			await saved.settled();
			if (!current(at)) return;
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
				await write((api) => api.importPlaylists(part));
				if (!current(at)) return;
				saved.dropLegacy(part.map(({ local_id }) => local_id));
			}
			if (parts.length) await refresh();
		} catch {}
	}

	/** Sends an edit as the account that made it, after the earlier ones to the same playlist, or only after those in `lane`. */
	function write<T>(send: (api: PlaylistClient) => Promise<T>, id?: string, lane = id): Promise<T> {
		const api = client(epoch), others = edits, earlier = id && lanes.get(id);
		const run = Promise.allSettled([api, lane && lanes.get(lane)]).then(async () => send(await api));
		const done = run.then(() => {}, () => {});
		if (id) lanes.set(id, Promise.all([done, earlier]).then(() => {}));
		if (lane && lane !== id) lanes.set(lane, done);
		edits = done.then(() => others);
		return run;
	}

	const patchRow = (id: string, change: Partial<PlaylistSummary>) =>
		(playlists = playlists.map((row) => (row.id === id ? { ...row, ...change } : row)));

	/** Reads the library again after a failed edit, because the server may have made it. */
	async function recover(at: number, cause: unknown, message: string, id?: string) {
		if (!current(at)) return;
		fail(cause, message);
		if (id) dropTracks(id);
		await refresh();
	}

	/** True for an edit to a row this library does not have: the account before had it, or another device deleted it. */
	function gone(id: string, message: string) {
		if ([...playlists, ...folders].some((row) => row.id === id)) return false;
		if (status === 'ready') {
			dropTracks(id);
			pushToast(message);
		}
		return true;
	}

	/** Shows the edit at once. One with `leaving` takes access away, so it shows only that until the server confirms it. */
	async function change(
		message: string, show: () => unknown, send: (api: PlaylistClient) => Promise<unknown>, id: string, after?: () => unknown,
		{ lane, leaving }: { lane?: string; leaving?: PlaylistSummary['leaving'] } = {}
	): Promise<boolean> {
		if (gone(id, message)) return false;
		const at = epoch;
		const settle = () => leaving && playlists.find((row) => row.id === id)?.leaving === leaving && patchRow(id, { leaving: undefined });
		if (leaving) patchRow(id, { leaving });
		else show();
		try {
			await write(send, id, lane);
			if (!current(at)) return false;
			if (leaving) {
				await show();
				settle();
			}
			await after?.();
			return true;
		} catch (cause) {
			if (current(at)) settle();
			await recover(at, cause, message, id);
			return false;
		}
	}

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
		load,
		client,
		tracksOf: (id: string): readonly string[] | undefined => tracks.get(id),
		holds: (id: string, mbid: string) => tracks.get(id)?.includes(mbid) ?? false,

		async read(id: string, signal?: AbortSignal): Promise<PlaylistRead | null> {
			const api = await client(), at = epoch;
			try {
				const playlist = await settled(() => lanes.get(id), () => api.readPlaylist(id, signal), signal);
				if (at !== epoch) throw new Error('No account session');
				setTracks(id, playlist.track_mbids);
				details.set(id, { at: ++reads, playlist });
				put(playlist);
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
			const body = await (await client(epoch)).playlistRecommendations(id, 20, signal) as { tracks?: unknown } | null;
			return parseTracks(body?.tracks);
		},

		/** `done` runs only while the account that asked is still signed in. */
		async create(options: { name?: string; tracks?: readonly string[]; folder?: string } = {}, done?: (row: PlaylistSummary) => void): Promise<PlaylistSummary | undefined> {
			if (options.folder && gone(options.folder, 'We couldn’t make that playlist.')) return;
			const at = epoch;
			try {
				const track_mbids = [...new Set(options.tracks?.filter(isMbid))];
				const name = options.name ?? newName();
				const row = await write((api) => api.createPlaylist({
					name, ...(track_mbids.length && { track_mbids }), ...(options.folder && { folder_id: options.folder })
				}));
				if (!current(at)) return;
				playlists = [row, ...playlists];
				setTracks(row.id, track_mbids);
				done?.(row);
				return row;
			} catch (cause) {
				await recover(at, cause, 'We couldn’t make that playlist.');
			}
		},

		update(id: string, patch: PlaylistPatch) {
			const name = patch.name === undefined ? undefined : cleanName(patch.name);
			if (name === '') return Promise.resolve(false);
			const next = { ...patch, ...(name !== undefined && { name }) };
			// Who can open it does not depend on the other edits, so it does not wait for them.
			const access = patch.is_public === undefined ? {} : { lane: `access ${id}`, leaving: patch.is_public ? undefined : 'Making private…' as const };
			return change('We couldn’t save that change.', () => patchRow(id, { ...next, updated_at: now() }), (api) => api.patchPlaylist(id, next), id, undefined, access);
		},

		async remove(id: string, done?: () => unknown): Promise<boolean> {
			if (playlists.find((row) => row.id === id)?.leaving === 'Deleting…') return false;
			return change('We couldn’t delete that playlist.', async () => {
				await done?.();
				playlists = playlists.filter((row) => row.id !== id);
				dropTracks(id);
			}, (api) => api.deletePlaylist(id), id, undefined, { lane: `copy ${id}`, leaving: 'Deleting…' });
		},

		async duplicate(id: string, done?: (row: PlaylistSummary) => void): Promise<PlaylistSummary | undefined> {
			if (gone(id, 'We couldn’t duplicate that playlist.')) return;
			const at = epoch;
			try {
				const made = write((api) => api.duplicatePlaylist(id), id);
				lanes.set(`copy ${id}`, lanes.get(id)!);
				const row = await made;
				if (!current(at)) return;
				playlists = [row, ...playlists];
				done?.(row);
				return row;
			} catch (cause) {
				await recover(at, cause, 'We couldn’t duplicate that playlist.');
			}
		},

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
			return change('We couldn’t add that song.', () => {
				if (have) {
					setTracks(id, [...have, ...fresh]);
					patchRow(id, { track_count: (playlists.find((row) => row.id === id)?.track_count ?? 0) + fresh.length });
				}
			}, (api) => api.addPlaylistTracks(id, fresh), id, () => {
				pushToast(`Added to ${nameOf(id)}`);
				void refresh();
			});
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

		setCover(id: string, cover: Blob | null) {
			return change('We couldn’t save the cover.', () => {}, (api) => api.writePlaylistCover(id, cover), id, refresh);
		},

		async createFolder(name: string): Promise<PlaylistFolder | undefined> {
			const clean = cleanName(name);
			if (!clean) return;
			const at = epoch;
			try {
				const row = await write((api) => api.createPlaylistFolder(clean));
				if (at !== epoch) return;
				folders = [...folders, row];
				return row;
			} catch (cause) {
				await recover(at, cause, 'We couldn’t make that folder.');
			}
		},

		renameFolder(id: string, name: string) {
			const clean = cleanName(name);
			if (!clean) return Promise.resolve(false);
			return change('We couldn’t rename that folder.', () => (folders = folders.map((row) => (row.id === id ? { ...row, name: clean } : row))),
				(api) => api.renamePlaylistFolder(id, clean), id);
		},

		deleteFolder(id: string) {
			return change('We couldn’t delete that folder.', () => {
				folders = folders.filter((row) => row.id !== id);
				playlists = playlists.map((row) => (row.folder_id === id ? { ...row, folder_id: null } : row));
			}, (api) => api.deletePlaylistFolder(id), id, refresh);
		}
	};
}

export const memberPlaylists = createMemberPlaylists();
