import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiError } from '../api/client.js';
import {
	PlaylistClient, type LocalPlaylist, type PlaylistDetail, type PlaylistFolder, type PlaylistLibrary, type PlaylistPatch, type PlaylistSummary
} from '../api/playlist-client.js';
import { AUTH_GENERATION_KEY, AUTH_LOCK, observeAccountSession, signInSettled, subscribeAuthFenceInvalidation } from '../auth-fence.js';
import { isMbid, parseTracks, type ListedTrack } from '../catalogue/client.js';
import type { RecordingId } from '../catalogue/ids.js';
import { pushToast } from '../shell/toasts.js';
import { saved } from './saved.svelte.js';

export const MAX_PLAYLIST_NAME = 100;
export const MAX_PLAYLIST_DESCRIPTION = 300;

export type PlaylistRead = { own: boolean; playlist: PlaylistDetail };

export type PlaylistLibraryState =
	| { kind: 'idle' }
	| { kind: 'loading' }
	| { kind: 'loaded'; playlists: PlaylistSummary[]; folders: PlaylistFolder[] }
	| { kind: 'failed'; reason: 'auth' | 'error'; reference?: string };

class MissingSessionError extends Error {}

const cleanName = (name: string) => name.trim().slice(0, MAX_PLAYLIST_NAME);
const now = () => Math.floor(Date.now() / 1000);
const readGeneration = () => {
	try { return window.localStorage.getItem(AUTH_GENERATION_KEY); } catch { return null; }
};

async function isAuthLockBusy(): Promise<boolean> {
	try {
		return await globalThis.navigator?.locks?.request(AUTH_LOCK, { mode: 'shared', ifAvailable: true }, (lock) => !lock) ?? false;
	} catch {
		return false;
	}
}

function createMemberPlaylists() {
	let state = $state.raw<PlaylistLibraryState>({ kind: 'idle' });
	// An owner can open and edit a playlist before the library request succeeds.
	let details = $state.raw<PlaylistSummary[]>([]);
	let tracks = $state.raw<ReadonlyMap<string, readonly string[]>>(new Map());
	const currentPlaylists = () => (state.kind === 'loaded' ? state.playlists : details);
	function setPlaylists(playlists: PlaylistSummary[]) {
		if (state.kind === 'loaded') state = { ...state, playlists };
		else details = playlists;
	}
	const currentFolders = () => (state.kind === 'loaded' ? state.folders : []);
	const updateLoaded = (
		change: (loaded: { playlists: PlaylistSummary[]; folders: PlaylistFolder[] }) => { playlists: PlaylistSummary[]; folders: PlaylistFolder[] }
	) => {
		if (state.kind === 'loaded') state = { kind: 'loaded', ...change(state) };
	};
	const setTracks = (id: string, order: readonly string[]) => (tracks = new Map(tracks).set(id, order));
	const dropTracks = (id: string) => (tracks = new Map([...tracks].filter(([key]) => key !== id)));
	let allowInit = true;
	let epoch = 0;
	let loading: Promise<void> | undefined;
	let refreshing: Promise<void> | undefined;
	let importing = false;
	const lanes = new Map<string, Promise<unknown>>();

	function reset() {
		allowInit = false;
		if (state.kind === 'idle' && !loading && !refreshing && !tracks.size && !details.length) return;
		const wasLoading = loading !== undefined;
		epoch++;
		state = { kind: 'idle' };
		details = [];
		loading = refreshing = undefined;
		tracks = new Map();
		if (wasLoading) queueMicrotask(() => void load());
	}

	const account = observeAccountSession(reset);
	if (typeof window !== 'undefined') subscribeAuthFenceInvalidation(reset, new AbortController().signal);

	async function client() {
		account.prepare();
		const owner = await account.capture();
		if (!owner) throw new Error('No account session');
		return new PlaylistClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } });
	}

	async function settledClient(at: number) {
		const readOnly = !allowInit;
		for (let turn = 0; turn < 3; turn++) {
			await signInSettled();
			if (at !== epoch) throw new DOMException('Account session ended', 'AbortError');
			const before = readGeneration();
			account.prepare();
			if (at !== epoch) throw new DOMException('Account session ended', 'AbortError');
			const owner = await account.capture({ readOnly });
			if (at !== epoch) throw new DOMException('Account session ended', 'AbortError');
			if (owner) return new PlaylistClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } });
			const after = readGeneration();
			const busy = await isAuthLockBusy();
			if (!busy && (!after || after === before)) {
				throw !after && readOnly ? new MissingSessionError('No account session') : new Error('No account session');
			}
		}
		throw new Error('No account session');
	}

	function fail(cause: unknown, message: string) {
		if (cause instanceof DOMException && cause.name === 'AbortError') return;
		const requestId = cause instanceof ApiError && cause.status < 500 ? cause.requestId : undefined;
		pushToast(message, { requestId });
	}

	function apply({ playlists: rows, folders: groups }: PlaylistLibrary) {
		details = [];
		state = { kind: 'loaded', playlists: rows, folders: groups };
	}

	function refresh(): Promise<void> {
		const at = epoch;
		return (refreshing ??= (async () => {
			try {
				const library = await (await settledClient(at)).listPlaylists();
				account.prepare();
				if (at === epoch) apply(library);
			} catch {
				account.prepare();
			} finally {
				if (at === epoch) refreshing = undefined;
			}
		})());
	}

	async function load(): Promise<void> {
		account.prepare();
		if (state.kind === 'loaded') return;
		const at = epoch;
		await (loading ??= (async () => {
			state = { kind: 'loading' };
			try {
				const library = await (await settledClient(at)).listPlaylists();
				account.prepare();
				if (at !== epoch) return;
				apply(library);
				void importLegacy();
			} catch (cause) {
				account.prepare();
				if (at !== epoch) return;
				state = cause instanceof MissingSessionError || (cause instanceof ApiError && cause.status === 401)
					? { kind: 'failed', reason: 'auth' }
					: { kind: 'failed', reason: 'error', reference: cause instanceof ApiError ? cause.requestId : undefined };
			} finally {
				if (at === epoch) loading = undefined;
			}
		})());
	}

	async function importLegacy() {
		if (importing || state.kind !== 'loaded') return;
		importing = true;
		const at = epoch;
		try {
			saved.sync();
			await saved.settled();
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
		} catch {} finally {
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
		setPlaylists(currentPlaylists().map((row) => (row.id === id ? { ...row, ...change } : row)));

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

	function freeName(base: string) {
		const taken = new Set(currentPlaylists().map((row) => row.name));
		let n = 1;
		while (taken.has(n === 1 ? base : `${base} ${n}`)) n++;
		return n === 1 ? base : `${base} ${n}`;
	}

	const nameOf = (id: string) => currentPlaylists().find((row) => row.id === id)?.name ?? 'your playlist';

	function newName() {
		const rows = currentPlaylists();
		const taken = new Set(rows.map((row) => row.name));
		let n = rows.length + 1;
		while (taken.has(`My playlist #${n}`)) n++;
		return `My playlist #${n}`;
	}

	return {
		get state() { return state; },
		get playlists() { return state.kind === 'loaded' ? state.playlists : []; },
		get folders() { return currentFolders(); },
		get status() { return state.kind === 'loaded' ? 'ready' : state.kind === 'failed' ? 'error' : state.kind; },
		get: (id: string) => currentPlaylists().find((row) => row.id === id),
		freeName,
		load,
		client,
		tracksOf: (id: string): readonly string[] | undefined => tracks.get(id),
		holds: (id: string, mbid: RecordingId) => tracks.get(id)?.includes(mbid) ?? false,

		async read(id: string, signal?: AbortSignal): Promise<PlaylistRead | null> {
			const at = epoch;
			const api = await client();
			try {
				const playlist = await api.readPlaylist(id, signal);
				if (at === epoch) {
					setTracks(id, playlist.track_mbids);
					const rows = currentPlaylists();
					if (!rows.some((row) => row.id === id)) setPlaylists([playlist, ...rows]);
				}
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

		async recommendations(id: string, signal?: AbortSignal): Promise<ListedTrack[]> {
			const body = await (await client()).playlistRecommendations(id, 20, signal) as { tracks?: unknown } | null;
			return parseTracks(body?.tracks);
		},

		async create(options: { name?: string; tracks?: readonly string[]; folder?: string } = {}): Promise<PlaylistSummary | undefined> {
			const at = epoch;
			try {
				const track_mbids = [...new Set(options.tracks?.filter(isMbid))];
				const row = await (await client()).createPlaylist({
					name: options.name ?? newName(), ...(track_mbids.length && { track_mbids }), ...(options.folder && { folder_id: options.folder })
				});
				if (at !== epoch) return;
				if (state.kind === 'loaded') state = { kind: 'loaded', playlists: [row, ...state.playlists], folders: state.folders };
				else void load();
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
				setPlaylists(currentPlaylists().filter((row) => row.id !== id));
				dropTracks(id);
			}, (api) => api.deletePlaylist(id));
		},

		async duplicate(id: string): Promise<PlaylistSummary | undefined> {
			const at = epoch;
			try {
				const row = await (await client()).duplicatePlaylist(id);
				if (at !== epoch) return;
				if (state.kind === 'loaded') state = { kind: 'loaded', playlists: [row, ...state.playlists], folders: state.folders };
				else void load();
				return row;
			} catch (cause) {
				fail(cause, 'We couldn’t duplicate that playlist.');
			}
		},

		async add(id: string, ids: readonly RecordingId[]): Promise<boolean> {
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
					patchRow(id, { track_count: (currentPlaylists().find((row) => row.id === id)?.track_count ?? 0) + fresh.length });
				}
			}, (api) => api.addPlaylistTracks(id, fresh), id);
			if (sent) {
				pushToast(`Added to ${nameOf(id)}`);
				void refresh();
			}
			return sent;
		},

		removeTrack(id: string, mbid: RecordingId) {
			const have = tracks.get(id);
			return change('We couldn’t remove that song.', () => {
				if (have) setTracks(id, have.filter((entry) => entry !== mbid));
				patchRow(id, { track_count: Math.max(0, (currentPlaylists().find((row) => row.id === id)?.track_count ?? 1) - 1) });
			}, (api) => api.removePlaylistTrack(id, mbid), id);
		},

		reorderTracks(id: string, order: readonly string[]) {
			return change('We couldn’t save the new order.', () => setTracks(id, order), (api) => api.reorderPlaylistTracks(id, order), id);
		},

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
				if (state.kind === 'loaded') state = { kind: 'loaded', playlists: state.playlists, folders: [...state.folders, row] };
				else void load();
				return row;
			} catch (cause) {
				fail(cause, 'We couldn’t make that folder.');
			}
		},

		renameFolder(id: string, name: string) {
			const clean = cleanName(name);
			if (!clean) return Promise.resolve(false);
			return change('We couldn’t rename that folder.', () => updateLoaded((current) => ({
				...current,
				folders: current.folders.map((row) => (row.id === id ? { ...row, name: clean } : row))
			})), (api) => api.renamePlaylistFolder(id, clean));
		},

		async deleteFolder(id: string) {
			const done = await change('We couldn’t delete that folder.', () => updateLoaded((current) => ({
				folders: current.folders.filter((row) => row.id !== id),
				playlists: current.playlists.map((row) => (row.folder_id === id ? { ...row, folder_id: null } : row))
			})), (api) => api.deletePlaylistFolder(id));
			if (done) await refresh();
			return done;
		}
	};
}

export const memberPlaylists = createMemberPlaylists();
