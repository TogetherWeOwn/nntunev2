import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiError } from '../api/client.js';
import {
	PlaylistClient, type LocalPlaylist, type PlaylistDetail, type PlaylistFolder, type PlaylistLibrary, type PlaylistPatch, type PlaylistSummary
} from '../api/playlist-client.js';
import { observeAccountSession } from '../auth-fence.js';
import { isMbid, parseTracks, type ListedTrack } from '../catalogue/client.js';
import type { RecordingId } from '../catalogue/ids.js';
import { pushToast } from '../shell/toasts.js';
import { saved } from './saved.svelte.js';

export const MAX_PLAYLIST_NAME = 100;
export const MAX_PLAYLIST_DESCRIPTION = 300;

export type PlaylistRead = { own: boolean; playlist: PlaylistDetail };

const cleanName = (name: string) => name.trim().slice(0, MAX_PLAYLIST_NAME);
const now = () => Math.floor(Date.now() / 1000);

// Only a client-error response is a definite refusal; transport and server errors
// can arrive after the write committed. Successful but unreadable replies are ambiguous too.
const refused = (cause: unknown) => cause instanceof ApiError && cause.status >= 400 && cause.status < 500;
const unconfirmed = 'We couldn’t confirm whether that change was saved. Check the playlist before trying again.';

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
	const lanes = new Map<string, Promise<unknown>>();
	// Keep an uncertain add's key and suggestions until its reply is recovered.
	const enhancements = new Map<string, { key: string; tracks?: readonly string[]; busy: boolean; api: PlaylistClient }>();

	const account = observeAccountSession(() => {
		epoch++;
		enhancements.clear();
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
			const priorPlaylists = playlists;
			const priorFolders = folders;
			try {
				const library = await (await client()).listPlaylists();
				if (at !== epoch) return;
				// The response may predate items saved while this request was in flight.
				const added = <T extends { id: string }>(current: T[], before: T[], incoming: T[]) =>
					current.filter((row) => !before.some(({ id }) => id === row.id) && !incoming.some(({ id }) => id === row.id));
				apply({
					playlists: [...added(playlists, priorPlaylists, library.playlists), ...library.playlists],
					folders: [...library.folders, ...added(folders, priorFolders, library.folders)]
				});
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

	async function change(message: string, show: () => void, send: (api: PlaylistClient) => Promise<unknown>, lane?: string, confirm?: (api: PlaylistClient) => Promise<boolean>, uncertain?: string): Promise<boolean> {
		const at = epoch;
		show();
		try {
			const api = await client();
			await (lane ? write(lane, () => send(api)) : send(api));
			return true;
		} catch (cause) {
			if (at !== epoch) return false;
			if ((confirm || uncertain) && !refused(cause)) {
				if (cause instanceof DOMException && cause.name === 'AbortError') return false;
				let confirmedNotSaved = false;
				if (confirm) {
					try {
						if (await confirm(await client())) {
							if (at !== epoch) return false;
							await refresh();
							return true;
						}
						confirmedNotSaved = true;
					} catch {}
				}
				if (at !== epoch) return false;
				fail(cause, confirmedNotSaved ? message : (uncertain ?? unconfirmed));
			} else fail(cause, message);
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
		tracksOf: (id: string): readonly string[] | undefined => tracks.get(id),
		holds: (id: string, mbid: RecordingId) => tracks.get(id)?.includes(mbid) ?? false,

		async read(id: string, signal?: AbortSignal): Promise<PlaylistRead | null> {
			const at = epoch;
			const api = await client();
			try {
				const playlist = await api.readPlaylist(id, signal);
				if (at === epoch) {
					setTracks(id, playlist.track_mbids);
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
			return change('We couldn’t save that change.', () => patchRow(id, { ...next, updated_at: now() }), (api) => api.patchPlaylist(id, next), undefined, async (api) => {
				const stored = await api.readPlaylist(id);
				return Object.entries(next).every(([key, value]) => stored[key as keyof PlaylistPatch] === value);
			});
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
				if (at !== epoch) return;
				fail(cause, refused(cause) ? 'We couldn’t duplicate that playlist.'
					: 'We couldn’t confirm whether the playlist was duplicated. Check your playlists before trying again.');
				await refresh();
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
			}, (api) => api.addPlaylistTracks(id, fresh), id);
			if (sent) {
				pushToast(`Added to ${nameOf(id)}`);
				void refresh();
			}
			return sent;
		},

		async enhanceTracks(id: string, suggest: () => Promise<readonly string[]>) {
			const at = epoch;
			let batch = enhancements.get(id);
			if (batch?.busy) return;
			if (!batch) {
				const api = await client();
				if (at !== epoch || enhancements.has(id)) return;
				batch = { key: crypto.randomUUID(), busy: false, api };
				enhancements.set(id, batch);
			}
			batch.busy = true;
			try {
				batch.tracks ??= await suggest();
				if (at !== epoch) return;
				if (!batch.tracks.length) {
					enhancements.delete(id);
					pushToast('We have no new songs to suggest for this playlist yet.');
					return;
				}
				const { api, key, tracks: suggestions } = batch;
				const result = await write(id, () => api.enhancePlaylistTracks(id, suggestions, key));
				if (at !== epoch) return;
				enhancements.delete(id);
				setTracks(id, result.track_mbids);
				patchRow(id, result);
				return {
					added: result.added_mbids,
					tracks: result.track_mbids,
					undo: async () => {
						if (at !== epoch) return;
						try {
							await write(id, () => api.undoPlaylistEnhance(id, key));
							const current = await api.readPlaylist(id);
							if (at === epoch) {
								setTracks(id, current.track_mbids);
								patchRow(id, current);
							}
						} catch (cause) {
							if (at === epoch) fail(cause, 'We couldn’t undo Enhance. Try again.');
						}
					}
				};
			} catch (cause) {
				// Recommendation failures have not sent a mutation and can start over.
				if (!batch.tracks && enhancements.get(id) === batch) enhancements.delete(id);
				if (at === epoch) fail(cause, 'We couldn’t enhance this playlist. Try again.');
			} finally {
				batch.busy = false;
			}
		},

		removeTrack(id: string, mbid: RecordingId) {
			const at = epoch;
			const have = tracks.get(id);
			return change('We couldn’t remove that song.', () => {
				if (have) setTracks(id, have.filter((entry) => entry !== mbid));
				patchRow(id, { track_count: Math.max(0, (playlists.find((row) => row.id === id)?.track_count ?? 1) - 1) });
			}, (api) => api.removePlaylistTrack(id, mbid), id, async (api) => {
				const stored = await api.readPlaylist(id);
				if (at === epoch) setTracks(id, stored.track_mbids);
				return !stored.track_mbids.includes(mbid);
			});
		},

		reorderTracks(id: string, order: readonly string[]) {
			return change('We couldn’t save the new order.', () => setTracks(id, order), (api) => api.reorderPlaylistTracks(id, order), id);
		},

		async setCover(id: string, cover: Blob | null) {
			const done = await change('We couldn’t save the cover.', () => {}, (api) => api.writePlaylistCover(id, cover), id, undefined, unconfirmed);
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
