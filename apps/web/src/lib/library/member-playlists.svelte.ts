import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiError } from '../api/client.js';
import {
	PlaylistClient, type ImportRow, type LocalPlaylist, type NewSong, type PlaylistDetail, type PlaylistEntry, type PlaylistFolder,
	type PlaylistLibrary, type PlaylistPatch, type PlaylistSummary, type Place
} from '../api/playlist-client.js';
import { observeAccountSession, type AccountSession } from '../auth-fence.js';
import { isMbid, parseTracks, type ListedTrack } from '../catalogue/client.js';
import type { RecordingId } from '../catalogue/ids.js';
import { pushToast } from '../shell/toasts.js';
import { saved } from './saved.svelte.js';

export const MAX_PLAYLIST_NAME = 100;
export const MAX_PLAYLIST_DESCRIPTION = 300;

export type PlaylistRead = { own: boolean; playlist: PlaylistDetail };

/** Counts characters as the API does, so an emoji at the limit is kept or dropped whole. */
const cleanName = (name: string) => [...name.trim()].slice(0, MAX_PLAYLIST_NAME).join('');
const now = () => Math.floor(Date.now() / 1000);
const song = (mbid: string): PlaylistEntry => ({ id: mbid, track_mbid: mbid, release_mbid: null, title: null, artist: null, album: null });
/** Each song once, a bare recording as one that names no edition. */
function songsOf(items: readonly (string | NewSong)[] = []): NewSong[] {
	const songs = new Map<string, NewSong>();
	for (const item of items) {
		const song = typeof item === 'string' ? { track_mbid: item } : item;
		if (isMbid(song.track_mbid) && !songs.has(song.track_mbid)) songs.set(song.track_mbid, song);
	}
	return [...songs.values()];
}
const entryOf = ({ track_mbid, release_mbid, place }: NewSong): PlaylistEntry => ({ ...song(track_mbid), release_mbid: release_mbid ?? null, place });
const recordings = (entries: readonly PlaylistEntry[]) => [...new Set(entries.flatMap(({ track_mbid }) => (track_mbid ? [track_mbid] : [])))];

function createMemberPlaylists() {
	let playlists = $state.raw<PlaylistSummary[]>([]);
	let folders = $state.raw<PlaylistFolder[]>([]);
	let status = $state<'idle' | 'loading' | 'ready' | 'error'>('idle');
	let entries = $state.raw<ReadonlyMap<string, readonly PlaylistEntry[]>>(new Map());
	const setEntries = (id: string, list: readonly PlaylistEntry[]) => (entries = new Map(entries).set(id, list));
	const dropTracks = (id: string) => (entries = new Map([...entries].filter(([key]) => key !== id)));
	let epoch = 0;
	let loading: Promise<void> | undefined;
	let refreshing: Promise<void> | undefined;
	let importing = false;
	const lanes = new Map<string, Promise<unknown>>();

	const account = observeAccountSession(() => {
		epoch++;
		playlists = [];
		folders = [];
		status = 'idle';
		loading = refreshing = undefined;
		entries = new Map();
	});

	async function client(expected?: AccountSession) {
		account.prepare();
		const owner = await account.capture();
		if (!owner || (expected && owner !== expected)) throw new DOMException('Session changed', 'AbortError');
		return new PlaylistClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } });
	}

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
		const at = epoch;
		return (refreshing ??= (async () => {
			try {
				const library = await (await client()).listPlaylists();
				if (at === epoch) apply(library);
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
				const library = await (await client()).listPlaylists();
				if (at !== epoch) return;
				apply(library);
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
		if (importing || status !== 'ready') return;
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
		(playlists = playlists.map((row) => (row.id === id ? { ...row, ...change } : row)));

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
		entriesOf: (id: string): readonly PlaylistEntry[] | undefined => entries.get(id),
		tracksOf: (id: string): readonly string[] | undefined => { const list = entries.get(id); return list && recordings(list); },
		holds: (id: string, mbid: RecordingId) => entries.get(id)?.some((entry) => entry.track_mbid === mbid) ?? false,

		async read(id: string, signal?: AbortSignal): Promise<PlaylistRead | null> {
			const at = epoch;
			const api = await client();
			try {
				const playlist = await api.readPlaylist(id, signal);
				if (at === epoch) {
					setEntries(id, playlist.entries);
					if (!playlists.some((row) => row.id === id)) playlists = [playlist, ...playlists];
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

		async create(options: { name?: string; tracks?: readonly (string | NewSong)[]; folder?: string } = {}): Promise<PlaylistSummary | undefined> {
			const at = epoch;
			try {
				const tracks = songsOf(options.tracks);
				const row = await (await client()).createPlaylist({
					name: options.name ?? newName(), ...(tracks.length && { tracks }), ...(options.folder && { folder_id: options.folder })
				});
				if (at !== epoch) return;
				playlists = [row, ...playlists];
				setEntries(row.id, tracks.map(entryOf));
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

		/** Adds songs as the page had them: a song keeps the edition it played or showed. */
		async add(id: string, items: readonly (RecordingId | NewSong)[]): Promise<boolean> {
			const songs = songsOf(items);
			if (!songs.length) {
				pushToast('That song can’t go in a playlist.');
				return false;
			}
			const have = entries.get(id);
			const fresh = have ? songs.filter((item) => !have.some((entry) => entry.track_mbid === item.track_mbid)) : songs;
			if (!fresh.length) {
				pushToast(`Already in ${nameOf(id)}`);
				return true;
			}
			const at = epoch;
			const sent = await change('We couldn’t add that song.', () => {
				if (have) {
					setEntries(id, [...have, ...fresh.map(entryOf)]);
					patchRow(id, { track_count: (playlists.find((row) => row.id === id)?.track_count ?? 0) + fresh.length });
				}
			}, (api) => api.addPlaylistTracks(id, fresh), id);
			if (sent) {
				// Read back the authoritative edition and position of any new copy.
				if (at === epoch && have && fresh.some((song) => song.track_id || song.release_mbid)) dropTracks(id);
				pushToast(`Added to ${nameOf(id)}`);
				void refresh();
			}
			return sent;
		},

		/** Removes one position: `entry` is its id, which for a song added once is its recording. */
		removeTrack(id: string, entry: string) {
			const have = entries.get(id);
			return change('We couldn’t remove that song.', () => {
				if (have) setEntries(id, have.filter((row) => row.id !== entry));
				patchRow(id, { track_count: Math.max(0, (playlists.find((row) => row.id === id)?.track_count ?? 1) - 1) });
			}, (api) => api.removePlaylistTrack(id, entry), id);
		},

		/** Chooses which of its release's places a row plays, for a song the release lists more than once. */
		placeTrack(id: string, entry: string, place: Place) {
			const have = entries.get(id), row = have?.find((item) => item.id === entry);
			if (!have || !row?.track_mbid || !row.release_mbid) return Promise.resolve(false);
			const song = { track_mbid: row.track_mbid, release_mbid: row.release_mbid, seen: row.place ?? null, place };
			return change('We couldn’t save that choice.', () => setEntries(id, have.map((item) => (item === row ? { ...row, place } : item))),
				(api) => api.placePlaylistTrack(id, entry, song), id);
		},

		/** `order` lists every entry id in its new place. */
		reorderTracks(id: string, order: readonly string[]) {
			const have = new Map(entries.get(id)?.map((entry) => [entry.id, entry]));
			const next = order.flatMap((key) => have.get(key) ?? []);
			return change('We couldn’t save the new order.', () => next.length === order.length && setEntries(id, next),
				(api) => api.reorderPlaylistTracks(id, order), id);
		},

		/** Makes the playlist from a file, or finds the one this file already made. */
		async importExport(source: string, name: string, rows: readonly ImportRow[], api: PlaylistClient, receipt: string): Promise<{ id: string; created: boolean } | undefined> {
			const at = epoch;
			try {
				const made = await api.confirmImport(source, cleanName(name) || 'Imported playlist', rows, receipt);
				if (at === epoch) await refresh();
				return at === epoch ? made : undefined;
			} catch (cause) {
				if (at === epoch) fail(cause, 'We couldn’t import that playlist.');
			}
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
