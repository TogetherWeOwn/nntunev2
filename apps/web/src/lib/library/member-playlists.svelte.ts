import { ApiError } from '../api/client.js';
import {
	playlistClient, type LocalPlaylist, type PlaylistClient, type PlaylistDetail, type PlaylistFolder, type PlaylistLibrary, type PlaylistPatch, type PlaylistSummary
} from '../api/playlist-client.js';
import { isMbid, parseTracks, type ListedTrack } from '../catalogue/client.js';
import type { RecordingId } from '../catalogue/ids.js';
import { defineListenerStore, listener, type ListenerOwner, type Owned } from '../listener/index.svelte.js';
import { pushToast } from '../shell/toasts.js';
import { saved } from './saved.svelte.js';

export const MAX_PLAYLIST_NAME = 100;
export const MAX_PLAYLIST_DESCRIPTION = 300;

export type PlaylistRead = { own: boolean; playlist: Owned<PlaylistDetail> };

const cleanName = (name: string) => name.trim().slice(0, MAX_PLAYLIST_NAME);
const now = () => Math.floor(Date.now() / 1000);

export interface MemberPlaylistsStore {
	readonly playlists: PlaylistSummary[];
	readonly folders: PlaylistFolder[];
	readonly status: 'idle' | 'loading' | 'ready' | 'error';
	get(id: string): PlaylistSummary | undefined;
	freeName(base: string): string;
	load(): Promise<void>;
	tracksOf(id: string): readonly string[] | undefined;
	holds(id: string, mbid: RecordingId): boolean;
	read(id: string, signal?: AbortSignal): Promise<PlaylistRead | null>;
	recommendations(id: string, signal?: AbortSignal): Promise<Owned<ListedTrack>[]>;
	create(options?: { name?: string; tracks?: readonly string[]; folder?: string }): Promise<PlaylistSummary | undefined>;
	update(id: string, patch: PlaylistPatch): Promise<boolean>;
	remove(id: string): Promise<boolean>;
	duplicate(id: string): Promise<PlaylistSummary | undefined>;
	add(id: string, ids: readonly RecordingId[]): Promise<boolean>;
	removeTrack(id: string, mbid: RecordingId): Promise<boolean>;
	reorderTracks(id: string, order: readonly string[]): Promise<boolean>;
	setCover(id: string, cover: Blob | null): Promise<boolean>;
	createFolder(name: string): Promise<PlaylistFolder | undefined>;
	renameFolder(id: string, name: string): Promise<boolean>;
	deleteFolder(id: string): Promise<boolean>;
}

function createOwnerMemberPlaylists(owner: ListenerOwner): MemberPlaylistsStore {
	let playlists = $state.raw<PlaylistSummary[]>([]);
	let folders = $state.raw<PlaylistFolder[]>([]);
	let status = $state<'idle' | 'loading' | 'ready' | 'error'>('idle');
	let tracks = $state.raw<ReadonlyMap<string, readonly string[]>>(new Map());
	const setTracks = (id: string, order: readonly string[]) => (tracks = new Map(tracks).set(id, order));
	const dropTracks = (id: string) => (tracks = new Map([...tracks].filter(([key]) => key !== id)));
	let loading: Promise<void> | undefined;
	let refreshing: Promise<void> | undefined;
	let importing = false;
	const lanes = new Map<string, Promise<unknown>>();
	const api = (): PlaylistClient => playlistClient(owner);

	function fail(cause: unknown, message: string) {
		if (cause instanceof DOMException && cause.name === 'AbortError') return;
		const requestId = cause instanceof ApiError && cause.status < 500 ? cause.requestId : undefined;
		pushToast(message, { requestId });
	}

	function apply({ playlists: rows, folders: groups }: PlaylistLibrary) {
		playlists = rows;
		folders = groups;
	}

	function refresh(): Promise<void> {
		if (!owner.isCurrent()) return Promise.resolve();
		return (refreshing ??= (async () => {
			try {
				const library = await api().listPlaylists();
				if (owner.isCurrent()) apply(library);
			} catch {} finally {
				if (owner.isCurrent()) refreshing = undefined;
			}
		})());
	}

	async function load(): Promise<void> {
		if (!owner.isCurrent() || status === 'ready') return;
		await (loading ??= (async () => {
			status = 'loading';
			try {
				const library = await api().listPlaylists();
				if (!owner.isCurrent()) return;
				apply(library);
				status = 'ready';
				void importLegacy();
			} catch {
				if (!owner.isCurrent()) return;
				loading = undefined;
				status = 'error';
			}
		})());
	}

	async function importLegacy() {
		if (importing || status !== 'ready' || !owner.isCurrent()) return;
		importing = true;
		try {
			saved.sync();
			await saved.settled();
			if (!owner.isCurrent()) return;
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
				await api().importPlaylists(part);
				if (!owner.isCurrent()) return;
				saved.dropLegacy(part.map(({ local_id }) => local_id));
			}
			if (parts.length && owner.isCurrent()) await refresh();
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
		(playlists = playlists.map((row) => (row.id === id ? { ...row, ...change } : row)));

	async function change(message: string, show: () => void, send: (client: PlaylistClient) => Promise<unknown>, lane?: string): Promise<boolean> {
		if (!owner.ensureCurrent()) return false;
		show();
		try {
			const client = api();
			await (lane ? write(lane, () => send(client)) : send(client));
			return true;
		} catch (cause) {
			if (!owner.isCurrent()) return false;
			fail(cause, message);
			if (lane) dropTracks(lane);
			await refresh();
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
		tracksOf: (id: string): readonly string[] | undefined => tracks.get(id),
		holds: (id: string, mbid: RecordingId) => tracks.get(id)?.includes(mbid) ?? false,

		async read(id: string, signal?: AbortSignal): Promise<PlaylistRead | null> {
			const client = api();
			try {
				const playlist = await client.readPlaylist(id, signal);
				if (owner.isCurrent()) {
					setTracks(id, playlist.track_mbids);
					if (!playlists.some((row) => row.id === id)) playlists = [playlist, ...playlists];
				}
				return { own: true, playlist: owner.own(playlist) };
			} catch (cause) {
				if (!(cause instanceof ApiError && cause.status === 404)) throw cause;
			}
			try {
				return { own: false, playlist: owner.own(await client.readPublicPlaylist(id, signal)) };
			} catch (cause) {
				if (cause instanceof ApiError && cause.status === 404) return null;
				throw cause;
			}
		},

		async recommendations(id: string, signal?: AbortSignal): Promise<Owned<ListedTrack>[]> {
			const body = await api().playlistRecommendations(id, 20, signal) as { tracks?: unknown } | null;
			return owner.ownAll(parseTracks(body?.tracks));
		},

		async create(options: { name?: string; tracks?: readonly string[]; folder?: string } = {}): Promise<PlaylistSummary | undefined> {
			if (!owner.ensureCurrent()) return;
			try {
				const track_mbids = [...new Set(options.tracks?.filter(isMbid))];
				const row = await api().createPlaylist({
					name: options.name ?? newName(), ...(track_mbids.length && { track_mbids }), ...(options.folder && { folder_id: options.folder })
				});
				if (!owner.isCurrent()) return;
				playlists = [row, ...playlists];
				setTracks(row.id, track_mbids);
				return row;
			} catch (cause) {
				if (owner.isCurrent()) fail(cause, 'We couldn’t make that playlist.');
			}
		},

		update(id: string, patch: PlaylistPatch) {
			const name = patch.name === undefined ? undefined : cleanName(patch.name);
			if (name === '') return Promise.resolve(false);
			const next = { ...patch, ...(name !== undefined && { name }) };
			return change('We couldn’t save that change.', () => patchRow(id, { ...next, updated_at: now() }), (client) => client.patchPlaylist(id, next));
		},

		remove(id: string) {
			return change('We couldn’t delete that playlist.', () => {
				playlists = playlists.filter((row) => row.id !== id);
				dropTracks(id);
			}, (client) => client.deletePlaylist(id));
		},

		async duplicate(id: string): Promise<PlaylistSummary | undefined> {
			if (!owner.ensureCurrent()) return;
			try {
				const row = await api().duplicatePlaylist(id);
				if (!owner.isCurrent()) return;
				playlists = [row, ...playlists];
				return row;
			} catch (cause) {
				if (owner.isCurrent()) fail(cause, 'We couldn’t duplicate that playlist.');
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
					patchRow(id, { track_count: (playlists.find((row) => row.id === id)?.track_count ?? 0) + fresh.length });
				}
			}, (client) => client.addPlaylistTracks(id, fresh), id);
			if (sent && owner.isCurrent()) {
				pushToast(`Added to ${nameOf(id)}`);
				void refresh();
			}
			return sent;
		},

		removeTrack(id: string, mbid: RecordingId) {
			const have = tracks.get(id);
			return change('We couldn’t remove that song.', () => {
				if (have) setTracks(id, have.filter((entry) => entry !== mbid));
				patchRow(id, { track_count: Math.max(0, (playlists.find((row) => row.id === id)?.track_count ?? 1) - 1) });
			}, (client) => client.removePlaylistTrack(id, mbid), id);
		},

		reorderTracks(id: string, order: readonly string[]) {
			return change('We couldn’t save the new order.', () => setTracks(id, order), (client) => client.reorderPlaylistTracks(id, order), id);
		},

		async setCover(id: string, cover: Blob | null) {
			const done = await change('We couldn’t save the cover.', () => {}, (client) => client.writePlaylistCover(id, cover), id);
			if (done && owner.isCurrent()) await refresh();
			return done;
		},

		async createFolder(name: string): Promise<PlaylistFolder | undefined> {
			const clean = cleanName(name);
			if (!clean || !owner.ensureCurrent()) return;
			try {
				const row = await api().createPlaylistFolder(clean);
				if (!owner.isCurrent()) return;
				folders = [...folders, row];
				return row;
			} catch (cause) {
				if (owner.isCurrent()) fail(cause, 'We couldn’t make that folder.');
			}
		},

		renameFolder(id: string, name: string) {
			const clean = cleanName(name);
			if (!clean) return Promise.resolve(false);
			return change('We couldn’t rename that folder.', () => (folders = folders.map((row) => (row.id === id ? { ...row, name: clean } : row))),
				(client) => client.renamePlaylistFolder(id, clean));
		},

		async deleteFolder(id: string) {
			const done = await change('We couldn’t delete that folder.', () => {
				folders = folders.filter((row) => row.id !== id);
				playlists = playlists.map((row) => (row.folder_id === id ? { ...row, folder_id: null } : row));
			}, (client) => client.deletePlaylistFolder(id));
			if (done && owner.isCurrent()) await refresh();
			return done;
		}
	};
}

const emptyPlaylists = (): MemberPlaylistsStore => ({
	playlists: [],
	folders: [],
	status: 'idle',
	get: () => undefined,
	freeName: (base) => base,
	load: async () => {},
	tracksOf: () => undefined,
	holds: () => false,
	read: async () => null,
	recommendations: async () => [],
	create: async () => undefined,
	update: async () => false,
	remove: async () => false,
	duplicate: async () => undefined,
	add: async () => false,
	removeTrack: async () => false,
	reorderTracks: async () => false,
	setCover: async () => false,
	createFolder: async () => undefined,
	renameFolder: async () => false,
	deleteFolder: async () => false
});

const playlistsStore = defineListenerStore(createOwnerMemberPlaylists, emptyPlaylists);

export const playlistsFor = (owner: ListenerOwner): MemberPlaylistsStore => playlistsStore.forOwner(owner);

async function activePlaylists(): Promise<MemberPlaylistsStore | undefined> {
	const owner = listener.current?.isCurrent() ? listener.current : await listener.acquire();
	return owner ? playlistsStore.forOwner(owner) : undefined;
}

function runOnPlaylists<T>(run: (store: MemberPlaylistsStore) => Promise<T>, fallback: T): Promise<T> {
	const owner = listener.current;
	if (owner?.isCurrent()) return run(playlistsStore.forOwner(owner));
	return activePlaylists().then((store) => (store ? run(store) : fallback));
}

function mutatePlaylists<T>(run: (store: MemberPlaylistsStore) => Promise<T>, fallback: T): Promise<T> {
	const owner = listener.current;
	if (!owner || !owner.ensureCurrent()) return Promise.resolve(fallback);
	return run(playlistsStore.forOwner(owner));
}

export const memberPlaylists: MemberPlaylistsStore = {
	get playlists() { return playlistsStore.current.playlists; },
	get folders() { return playlistsStore.current.folders; },
	get status() { return playlistsStore.current.status; },
	get: (id) => playlistsStore.current.get(id),
	freeName: (base) => playlistsStore.current.freeName(base),
	load: () => runOnPlaylists((store) => store.load(), undefined),
	tracksOf: (id) => playlistsStore.current.tracksOf(id),
	holds: (id, mbid) => playlistsStore.current.holds(id, mbid),
	read: (id, signal) => runOnPlaylists((store) => store.read(id, signal), null),
	recommendations: (id, signal) => runOnPlaylists((store) => store.recommendations(id, signal), []),
	create: (options) => {
		const owner = listener.current;
		if (owner) {
			if (!owner.ensureCurrent()) return Promise.resolve(undefined);
			return playlistsStore.forOwner(owner).create(options);
		}
		return activePlaylists().then((store) => (store ? store.create(options) : undefined));
	},
	update: (id, patch) => mutatePlaylists((store) => store.update(id, patch), false),
	remove: (id) => mutatePlaylists((store) => store.remove(id), false),
	duplicate: (id) => mutatePlaylists((store) => store.duplicate(id), undefined),
	add: (id, ids) => mutatePlaylists((store) => store.add(id, ids), false),
	removeTrack: (id, mbid) => mutatePlaylists((store) => store.removeTrack(id, mbid), false),
	reorderTracks: (id, order) => mutatePlaylists((store) => store.reorderTracks(id, order), false),
	setCover: (id, cover) => mutatePlaylists((store) => store.setCover(id, cover), false),
	createFolder: (name) => {
		const owner = listener.current;
		if (owner) {
			if (!owner.ensureCurrent()) return Promise.resolve(undefined);
			return playlistsStore.forOwner(owner).createFolder(name);
		}
		return activePlaylists().then((store) => (store ? store.createFolder(name) : undefined));
	},
	renameFolder: (id, name) => mutatePlaylists((store) => store.renameFolder(id, name), false),
	deleteFolder: (id) => mutatePlaylists((store) => store.deleteFolder(id), false)
};
