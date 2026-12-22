import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiError } from '../api/client.js';
import {
	PlaylistClient, type LocalPlaylist, type PlaylistDetail, type PlaylistFolder, type PlaylistPatch, type PlaylistSummary
} from '../api/playlist-client.js';
import { observeAccountSession } from '../auth-fence.js';
import { isMbid, parseTracks, type CatalogueTrack } from '../catalogue/client.js';
import { clearToasts, dismissToast, onToasts, pushToast, showRequestReference } from '../shell/toasts.js';
import { playlistDialogs } from './playlist-dialogs.svelte.js';
import { saved } from './saved.svelte.js';

export const MAX_PLAYLIST_NAME = 100;
export const MAX_PLAYLIST_DESCRIPTION = 300;

export type PlaylistRead = { own: boolean; playlist: PlaylistDetail };
/** How to see that an edit was saved from what the server holds (`null`: no such playlist), and what to say when it cannot tell. */
type Check = { saved: (found: PlaylistDetail | null) => boolean; unsure: string };

const cleanName = (name: string) => name.trim().slice(0, MAX_PLAYLIST_NAME);
const now = () => Math.floor(Date.now() / 1000);
const missing = (cause: unknown) => cause instanceof ApiError && cause.status === 404;
const refused = (cause: unknown) => cause instanceof ApiError && cause.status >= 400 && cause.status < 500 && !missing(cause);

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
	let reads = 0, listed = 0;
	/** What each read of one playlist found (`null`: the member has no such playlist), and when it was asked for: of two reads, the one asked for last counts. */
	const details = new Map<string, { at: number; playlist: PlaylistSummary | null }>();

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
	function put(id: string, playlist: PlaylistSummary | null) {
		const row = playlists.find((row) => row.id === id);
		if (!playlist) playlists = playlists.filter((other) => other !== row);
		else if (row) patchRow(id, { ...playlist, folder_id: row.folder_id });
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
		listed = asked;
		({ playlists, folders } = library);
		for (const [id, detail] of details) if (detail.at > asked) put(id, detail.playlist);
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

	/** Takes back the bare reference that every 5xx reply shows, until it is known whether the edit failed. */
	function hideReference(reference: string | undefined) {
		onToasts((toasts) => toasts.forEach(({ id, message, requestId }) => {
			if (reference && !message && requestId === reference) dismissToast(id);
		}))();
	}

	/** Shows the edit at once. One with `leaving` takes access away, so it shows only that until the server confirms it. */
	async function change(
		message: string, show: () => unknown, send: (api: PlaylistClient) => Promise<unknown>, id: string, after?: () => unknown,
		{ lane, leaving, check }: { lane?: string; leaving?: PlaylistSummary['leaving']; check?: Check } = {}
	): Promise<boolean> {
		const shown = () => playlists.find((row) => row.id === id)?.leaving;
		if (gone(id, message) || (leaving && shown() === leaving)) return false;
		const at = epoch;
		let notice = message;
		const settle = () => leaving && shown() === leaving && patchRow(id, { leaving: undefined });
		/** A reply can fail or get lost after the server has saved, so ask what it holds before the next edit goes out. */
		const verified = async (api: PlaylistClient) => {
			try {
				await send(api);
			} catch (cause) {
				if (!check || refused(cause)) throw cause;
				const reference = cause instanceof ApiError ? cause.requestId : undefined;
				hideReference(reference);
				const found = await api.readPlaylist(id).catch((failed) => (missing(failed) ? null : undefined));
				if (found !== undefined && check.saved(found)) return;
				// The old state proves nothing while the write can still finish.
				if (found === undefined || !missing(cause)) notice = check.unsure;
				if (current(at)) showRequestReference(reference);
				throw cause;
			}
		};
		if (!leaving) show();
		else if (shown() !== 'Deleting…') patchRow(id, { leaving });
		try {
			await write(verified, id, lane);
			if (!current(at)) return false;
			if (leaving) {
				await show();
				settle();
			}
			await after?.();
			return true;
		} catch (cause) {
			if (current(at)) settle();
			await recover(at, cause, notice, id);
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
			let asked = 0;
			const learn = (playlist: PlaylistSummary | null) => {
				details.set(id, { at: asked, playlist });
				if (asked > listed) put(id, playlist);
			};
			try {
				const playlist = await settled(() => lanes.get(id), () => {
					asked = ++reads;
					return api.readPlaylist(id, signal);
				}, signal);
				if (at !== epoch) throw new Error('No account session');
				setTracks(id, playlist.track_mbids);
				learn(playlist);
				return { own: true, playlist };
			} catch (cause) {
				if (!missing(cause)) throw cause;
				if (at === epoch) learn(null);
			}
			try {
				return { own: false, playlist: await api.readPublicPlaylist(id, signal) };
			} catch (cause) {
				if (missing(cause)) return null;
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
			const { is_public } = patch;
			const access = is_public === undefined ? {} : {
				lane: `access ${id}`, leaving: is_public ? undefined : 'Making private…' as const,
				check: { saved: (found: PlaylistDetail | null) => found?.is_public === is_public, unsure: 'We couldn’t check whether that change was saved.' }
			};
			return change('We couldn’t save that change.', () => patchRow(id, { ...next, updated_at: now() }), (api) => api.patchPlaylist(id, next), id, undefined, access);
		},

		remove(id: string, done?: () => unknown): Promise<boolean> {
			return change('We couldn’t delete that playlist.', async () => {
				await done?.();
				playlists = playlists.filter((row) => row.id !== id);
				dropTracks(id);
			}, (api) => api.deletePlaylist(id), id, undefined, {
				lane: `copy ${id}`, leaving: 'Deleting…',
				check: { saved: (found) => !found, unsure: 'We couldn’t check whether that playlist was deleted.' }
			});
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
