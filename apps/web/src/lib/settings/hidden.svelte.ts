import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiClient, ApiError, type HiddenArtist, type HiddenTrack } from '../api/client.js';
import { observeAccountSession, type AccountSession } from '../auth-fence.js';
import type { Track } from '../player/queue.js';

export type HideTarget = { recordingMbid?: string | null; artistMbid?: string | null };

type Kind = 'track' | 'artist';
const MBID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/** Sends one request as `owner`. The lock keeps another account from signing in until it has left.
 *  Kept in this file because one of its own adds a chunk to every page's list, and /login is at its limit. */
export async function asOwner<T>(owner: AccountSession, send: (api: ApiClient) => Promise<T>): Promise<T> {
	const sent = await owner.run(() => ({ reply: send(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } })) }));
	if (!sent) throw new Error('Account changed');
	return sent.reply;
}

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

	function load() {
		account.prepare();
		return (pending ??= (async () => {
			const run = epoch;
			try {
				const list = await (await client()).getHidden();
				if (run !== epoch) return;
				tracks = new Map([...[...list.tracks].reverse().map((t) => [t.id, t] as const), ...tracks]);
				artists = new Map([...[...list.artists].reverse().map((a) => [a.id, a] as const), ...artists]);
				loaded = true;
			} catch (cause) {
				if (run === epoch && !(cause instanceof ApiError && cause.status === 401)) pending = undefined;
			}
		})());
	}

	async function change(kind: Kind, id: string, next: HiddenTrack | HiddenArtist | null, asker?: AccountSession): Promise<boolean> {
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
			const send = (api: ApiClient) => {
				if (!next) return api.unhide(kind, key);
				return api.hide(kind === 'track' ? { kind, id: key, title: (next as HiddenTrack).title, artist: (next as HiddenTrack).artist }
					: { kind, id: key, name: (next as HiddenArtist).name });
			};
			await (asker ? asOwner(asker, send) : send(await client()));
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
		hideTrack: (id: string, title: string, artist: string, asker?: AccountSession) => change('track', id, { id: id.toLowerCase(), title, artist }, asker),
		unhideTrack: (id: string, asker?: AccountSession) => change('track', id, null, asker),
		hideArtist: (id: string, name: string, asker?: AccountSession) => change('artist', id, { id: id.toLowerCase(), name }, asker),
		unhideArtist: (id: string, asker?: AccountSession) => change('artist', id, null, asker)
	};
	return api;
}

export const hidden = createHidden();

export const isQueueTrackBlocked = (track: Track) =>
	hidden.isBlocked({ recordingMbid: track.recordingMbid ?? track.id, artistMbid: track.artistMbid });

export const queueTrackMenuActions = (track: Track) =>
	hiddenMenuActions({ recordingMbid: track.recordingMbid ?? track.id, title: track.title, artist: track.artistName ?? track.artist, artistMbid: track.artistMbid });

export function hiddenMenuActions(song: { recordingMbid?: string | null; title: string; artist?: string | null; artistMbid?: string | null }, asker?: AccountSession): { label: string; run: () => void }[] {
	const recordingMbid = MBID.test(song.recordingMbid ?? '') ? song.recordingMbid : null;
	const artistMbid = MBID.test(song.artistMbid ?? '') ? song.artistMbid : null;
	const artist = song.artist?.trim() ?? '';
	return [
		...(recordingMbid
			? [hidden.isTrackHidden({ recordingMbid })
				? { label: 'Show this song', run: () => void hidden.unhideTrack(recordingMbid, asker) }
				: { label: 'Hide this song', run: () => void hidden.hideTrack(recordingMbid, song.title, artist, asker) }]
			: []),
		...(artistMbid && artist
			? [hidden.isArtistHidden({ artistMbid })
				? { label: 'Play this artist again', run: () => void hidden.unhideArtist(artistMbid, asker) }
				: { label: 'Don’t play this artist', run: () => void hidden.hideArtist(artistMbid, artist, asker) }]
			: [])
	];
}
