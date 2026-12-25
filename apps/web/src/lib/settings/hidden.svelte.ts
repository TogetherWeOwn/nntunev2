import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiClient, ApiError, type HiddenArtist, type HiddenTrack } from '../api/client.js';
import { observeAccountSession, signInSettled } from '../auth-fence.js';
import type { RecordingId } from '../catalogue/ids.js';
import { recordingOf, type Track } from '../player/queue.js';

export type HideTarget = { recordingMbid?: RecordingId | null; artistMbid?: string | null };

type Kind = 'track' | 'artist';
const SIGN_IN_TURNS = 3;
const MBID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

function createHidden() {
	let tracks = $state.raw<ReadonlyMap<string, HiddenTrack>>(new Map());
	let artists = $state.raw<ReadonlyMap<string, HiddenArtist>>(new Map());
	let loaded = $state(false);
	let pending: Promise<void> | undefined;
	let epoch = 0;
	let saves: Promise<unknown> = Promise.resolve();

	const account = observeAccountSession(() => {
		const wanted = pending !== undefined;
		epoch++;
		pending = undefined;
		loaded = false;
		tracks = new Map();
		artists = new Map();
		if (wanted) queueMicrotask(() => void load());
	});

	async function client() {
		account.prepare();
		const owner = await account.capture();
		if (!owner) throw new Error('No account session');
		return new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } });
	}

	/** Another sign-in can take the lock as soon as the last one lets go, so this waits again behind it. */
	async function settledClient() {
		for (let turn = 1; ; turn++) {
			await signInSettled();
			try { return await client(); } catch (cause) { if (turn === SIGN_IN_TURNS) throw cause; }
		}
	}

	function load() {
		account.prepare();
		return (pending ??= (async () => {
			const run = epoch;
			try {
				const list = await (await settledClient()).getHidden();
				if (run !== epoch) return;
				tracks = new Map([...[...list.tracks].reverse().map((t) => [t.id, t] as const), ...tracks]);
				artists = new Map([...[...list.artists].reverse().map((a) => [a.id, a] as const), ...artists]);
				loaded = true;
			} catch (cause) {
				if (run === epoch && !(cause instanceof ApiError && cause.status === 401)) pending = undefined;
			}
		})());
	}

	async function change(kind: Kind, id: string, next: HiddenTrack | HiddenArtist | null): Promise<boolean> {
		const key = id.toLowerCase();
		const run = epoch;
		const map = () => (kind === 'track' ? tracks : artists) as ReadonlyMap<string, HiddenTrack | HiddenArtist>;
		const write = (value: HiddenTrack | HiddenArtist | undefined) => {
			const copy = new Map(map());
			if (value) copy.set(key, value);
			else copy.delete(key);
			if (kind === 'track') tracks = copy as Map<string, HiddenTrack>;
			else artists = copy as Map<string, HiddenArtist>;
		};
		const before = map().get(key);
		write(next ?? undefined);
		const save = saves.then(async () => {
			if (run !== epoch) throw new Error('Account changed');
			const api = await client();
			if (next && kind === 'track') await api.hide({ kind, id: key, title: (next as HiddenTrack).title, artist: (next as HiddenTrack).artist });
			else if (next) await api.hide({ kind: 'artist', id: key, name: (next as HiddenArtist).name });
			else await api.unhide(kind, key);
		});
		saves = save.catch(() => {});
		try {
			await save;
			return true;
		} catch {
			if (run === epoch && map().get(key) === (next ?? undefined)) write(before);
			return false;
		}
	}

	const has = (map: ReadonlyMap<string, unknown>, id: string | null | undefined) => !!id && map.has(id.toLowerCase());

	const api = {
		get tracks(): readonly HiddenTrack[] {
			return [...tracks.values()].reverse();
		},
		get artists(): readonly HiddenArtist[] {
			return [...artists.values()].reverse();
		},
		get loaded() {
			return loaded;
		},
		load,
		isTrackHidden: (target: HideTarget) => has(tracks, target.recordingMbid),
		isArtistHidden: (target: HideTarget) => has(artists, target.artistMbid),
		isBlocked: (target: HideTarget) => has(tracks, target.recordingMbid) || has(artists, target.artistMbid),
		hideTrack: (id: RecordingId, title: string, artist: string) => change('track', id, { id: id.toLowerCase(), title, artist }),
		unhideTrack: (id: RecordingId) => change('track', id, null),
		hideArtist: (id: string, name: string) => change('artist', id, { id: id.toLowerCase(), name }),
		unhideArtist: (id: string) => change('artist', id, null)
	};
	return api;
}

export const hidden = createHidden();

const sameId = (a: string, b: string) => a.toLowerCase() === b.toLowerCase();

export const isQueueTrackBlocked = (track: Track) => {
	const playId = track.id as string;
	return hidden.isBlocked({ recordingMbid: recordingOf(track), artistMbid: track.artistMbid }) ||
		(!sameId(recordingOf(track), playId) && hidden.isTrackHidden({ recordingMbid: playId }));
};

export function queueTrackHiddenIds(track: Track): RecordingId[] {
	const recording = recordingOf(track);
	const playId = track.id as string;
	const ids: RecordingId[] = [];
	if (MBID.test(recording) && hidden.isTrackHidden({ recordingMbid: recording })) ids.push(recording);
	if (!sameId(recording, playId) && MBID.test(playId) && hidden.isTrackHidden({ recordingMbid: playId })) ids.push(playId);
	return ids;
}

export function queueTrackHideTarget(track: Track): RecordingId {
	return queueTrackHiddenIds(track)[0] ?? recordingOf(track);
}

export const queueTrackMenuActions = (
	track: Track,
	details?: { title?: string; artist?: string | null; artistMbid?: string | null }
) => {
	const title = details?.title ?? track.title;
	const artist = details && 'artist' in details ? details.artist : (track.artistName ?? track.artist);
	const artistMbid = details && 'artistMbid' in details ? details.artistMbid : track.artistMbid;
	const hiddenIds = queueTrackHiddenIds(track);
	if (hiddenIds.length > 0) {
		return [
			{ label: 'Show this song', run: () => { for (const id of hiddenIds) void hidden.unhideTrack(id); } },
			...hiddenMenuActions({ title, artist, artistMbid })
		];
	}
	return hiddenMenuActions({ recordingMbid: recordingOf(track), title, artist, artistMbid });
};

export function hiddenMenuActions(song: { recordingMbid?: RecordingId | null; title: string; artist?: string | null; artistMbid?: string | null }): { label: string; run: () => void }[] {
	const recordingMbid = MBID.test(song.recordingMbid ?? '') ? song.recordingMbid : null;
	const artistMbid = MBID.test(song.artistMbid ?? '') ? song.artistMbid : null;
	const artist = song.artist?.trim() ?? '';
	return [
		...(recordingMbid
			? [hidden.isTrackHidden({ recordingMbid })
				? { label: 'Show this song', run: () => void hidden.unhideTrack(recordingMbid) }
				: { label: 'Hide this song', run: () => void hidden.hideTrack(recordingMbid, song.title, artist) }]
			: []),
		...(artistMbid && artist
			? [hidden.isArtistHidden({ artistMbid })
				? { label: 'Play this artist again', run: () => void hidden.unhideArtist(artistMbid) }
				: { label: 'Don’t play this artist', run: () => void hidden.hideArtist(artistMbid, artist) }]
			: [])
	];
}
