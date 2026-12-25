import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiClient, ApiError, bindPress, type HiddenArtist, type HiddenTrack } from '../api/client.js';
import { observeAccountSession, signInSettled, type AccountSession } from '../auth-fence.js';
import type { RecordingId } from '../catalogue/ids.js';
import { recordingOf, type Track } from '../player/queue.js';
import { pushToast } from '../shell/toasts.js';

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
		saves = Promise.resolve();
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

	/** False if it failed, and undefined if the listener who pressed has gone meanwhile. */
	async function change(kind: Kind, id: string, next: HiddenTrack | HiddenArtist | null, asker?: AccountSession): Promise<boolean | undefined> {
		const key = id.toLowerCase();
		const presser = bindPress(account, asker);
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
			await presser.send<unknown>((api) => {
				if (!next) return api.unhide(kind, key);
				return api.hide(kind === 'track' ? { kind, id: key, title: (next as HiddenTrack).title, artist: (next as HiddenTrack).artist }
					: { kind, id: key, name: (next as HiddenArtist).name });
			});
		});
		saves = save.catch(() => {});
		try {
			await save;
			return true;
		} catch {
			if (run !== epoch) return;
			if (map().get(key) === (next ?? undefined)) write(before);
			return presser.isCurrent() ? false : undefined;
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
		hideTrack: (id: RecordingId, title: string, artist: string, asker?: AccountSession) => change('track', id, { id: id.toLowerCase(), title, artist }, asker),
		unhideTrack: (id: RecordingId, asker?: AccountSession) => change('track', id, null, asker),
		hideArtist: (id: string, name: string, asker?: AccountSession) => change('artist', id, { id: id.toLowerCase(), name }, asker),
		unhideArtist: (id: string, asker?: AccountSession) => change('artist', id, null, asker)
	};
	return api;
}

export const hidden = createHidden();

export const isQueueTrackBlocked = (track: Track) =>
	hidden.isBlocked({ recordingMbid: recordingOf(track), artistMbid: track.artistMbid });

export const queueTrackMenuActions = (track: Track) =>
	hiddenMenuActions({ recordingMbid: recordingOf(track), title: track.title, artist: track.artistName ?? track.artist, artistMbid: track.artistMbid });

export function hiddenMenuActions(song: { recordingMbid?: RecordingId | null; title: string; artist?: string | null; artistMbid?: string | null }, asker?: AccountSession): { label: string; run: () => void }[] {
	const recordingMbid = MBID.test(song.recordingMbid ?? '') ? song.recordingMbid : null;
	const artistMbid = MBID.test(song.artistMbid ?? '') ? song.artistMbid : null;
	const artist = song.artist?.trim() ?? '';
	const say = (saved: Promise<boolean | undefined>) => void saved.then((done) => { if (done === false) pushToast('We couldn’t do that. Try again.'); });
	return [
		...(recordingMbid
			? [hidden.isTrackHidden({ recordingMbid })
				? { label: 'Show this song', run: () => say(hidden.unhideTrack(recordingMbid, asker)) }
				: { label: 'Hide this song', run: () => say(hidden.hideTrack(recordingMbid, song.title, artist, asker)) }]
			: []),
		...(artistMbid && artist
			? [hidden.isArtistHidden({ artistMbid })
				? { label: 'Play this artist again', run: () => say(hidden.unhideArtist(artistMbid, asker)) }
				: { label: 'Don’t play this artist', run: () => say(hidden.hideArtist(artistMbid, artist, asker)) }]
			: [])
	];
}
