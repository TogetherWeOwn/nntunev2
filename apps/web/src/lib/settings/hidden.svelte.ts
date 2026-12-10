import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiClient, ApiError, type HiddenArtist, type HiddenTrack } from '../api/client.js';
import { observeAccountSession } from '../auth-fence.js';
import type { Track } from '../player/queue.js';

/** What a song or row says about itself. Add more artist ids here when songs carry several. */
export type HideTarget = { recordingMbid?: string | null; artistMbid?: string | null };

type Kind = 'track' | 'artist';
const MBID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/** The member's hidden songs and blocked artists. Player navigation skips them; an explicit click still plays. */
function createHidden() {
	let tracks = $state.raw<ReadonlyMap<string, HiddenTrack>>(new Map());
	let artists = $state.raw<ReadonlyMap<string, HiddenArtist>>(new Map());
	let loaded = $state(false);
	let pending: Promise<void> | undefined;
	let epoch = 0;
	// Saves run one after another so the last click is the state the server keeps.
	let saves: Promise<unknown> = Promise.resolve();

	// A new account must not inherit the previous member's list.
	const account = observeAccountSession(() => {
		const wanted = pending !== undefined;
		epoch++;
		pending = undefined;
		loaded = false;
		tracks = new Map();
		artists = new Map();
		// The player reads this list on its own, so the next member's list is fetched without a reload.
		if (wanted) queueMicrotask(() => void load());
	});

	async function client() {
		account.prepare();
		const owner = await account.capture();
		if (!owner) throw new Error('No account session');
		return new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } });
	}

	// Only a 401 is remembered; any other failure is tried again on the next call.
	function load() {
		account.prepare();
		return (pending ??= (async () => {
			const run = epoch;
			try {
				const list = await (await client()).getHidden();
				if (run !== epoch) return;
				// Oldest first, so the getters can list newest first. Hides made while the read was in flight stay.
				tracks = new Map([...[...list.tracks].reverse().map((t) => [t.id, t] as const), ...tracks]);
				artists = new Map([...[...list.artists].reverse().map((a) => [a.id, a] as const), ...artists]);
				loaded = true;
			} catch (cause) {
				if (run === epoch && !(cause instanceof ApiError && cause.status === 401)) pending = undefined;
			}
		})());
	}

	/** Applies the change at once, saves it, and puts the item back as it was if saving fails. */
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
		/** Newest first. */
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
		/** True when the song is hidden or its artist is blocked: the one test every skip goes through. */
		isBlocked: (target: HideTarget) => has(tracks, target.recordingMbid) || has(artists, target.artistMbid),
		hideTrack: (id: string, title: string, artist: string) => change('track', id, { id: id.toLowerCase(), title, artist }),
		unhideTrack: (id: string) => change('track', id, null),
		hideArtist: (id: string, name: string) => change('artist', id, { id: id.toLowerCase(), name }),
		unhideArtist: (id: string) => change('artist', id, null)
	};
	return api;
}

export const hidden = createHidden();

/** The player's skip test for a queue slot. Library rows without an MBID use their id, which matches nothing. */
export const isQueueTrackBlocked = (track: Track) =>
	hidden.isBlocked({ recordingMbid: track.recordingMbid ?? track.id, artistMbid: track.artistMbid });

/** The same entries for a queue slot, whose id is a library id unless it carries a recording MBID. */
export const queueTrackMenuActions = (track: Track) =>
	hiddenMenuActions({ recordingMbid: track.recordingMbid ?? track.id, title: track.title, artist: track.artistName ?? track.artist, artistMbid: track.artistMbid });

/** Menu entries every track menu shares: hide or show the song, block or allow its artist. */
export function hiddenMenuActions(song: { recordingMbid?: string | null; title: string; artist?: string | null; artistMbid?: string | null }): { label: string; run: () => void }[] {
	// Library rows can carry a library id instead of an MBID; those cannot be hidden.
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
