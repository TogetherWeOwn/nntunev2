import { accountClient, ApiError, bindPress, reloadAfterSwitch, type HiddenArtist, type HiddenTrack } from '../api/client.js';
import { observeAccountSession, type AccountSession } from '../auth-fence.js';
import type { RecordingId } from '../catalogue/ids.js';
import { recordingOf, type Track } from '../player/queue.js';
import { pushToast } from '../shell/toasts.js';

export type HideTarget = { recordingMbid?: RecordingId | null; artistMbid?: string | null };

type Kind = 'track' | 'artist';
const MBID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

function createHidden() {
	let tracks = $state.raw<ReadonlyMap<string, HiddenTrack>>(new Map());
	let artists = $state.raw<ReadonlyMap<string, HiddenArtist>>(new Map());
	let loaded = $state(false);
	let pending: Promise<void> | undefined;
	/** The server answered 401. Nothing asks again until the member presses Play or the account changes. */
	let signedOut = false;
	let epoch = 0;
	let saves: Promise<unknown> = Promise.resolve();

	const account = observeAccountSession(() => {
		const wanted = pending !== undefined;
		epoch++;
		saves = Promise.resolve();
		pending = undefined;
		signedOut = false;
		loaded = false;
		tracks = new Map();
		artists = new Map();
		if (wanted) reload.start();
	});
	const reload = reloadAfterSwitch(() => load());

	function load() {
		account.prepare();
		return (pending ??= (async () => {
			const run = epoch;
			try {
				const list = await (await accountClient(account)).getHidden();
				if (run !== epoch) return;
				tracks = new Map([...[...list.tracks].reverse().map((t) => [t.id, t] as const), ...tracks]);
				artists = new Map([...[...list.artists].reverse().map((a) => [a.id, a] as const), ...artists]);
				loaded = true;
				reload.done();
			} catch (cause) {
				if (run !== epoch) return;
				if (cause instanceof ApiError && cause.status === 401) signedOut = true;
				else pending = undefined;
				reload.failed(cause);
			}
		})());
	}

	/** For a press: whether this listener's list is here, after waiting up to `ms` for it. An empty list is known. One that is late or failed is not. */
	async function known(ms: number): Promise<boolean> {
		account.prepare();
		if (loaded) return true;
		if (signedOut) {
			signedOut = false;
			pending = undefined;
		}
		let timer: ReturnType<typeof setTimeout> | undefined;
		await Promise.race([load(), new Promise((resolve) => { timer = setTimeout(resolve, ms); })]);
		clearTimeout(timer);
		return loaded;
	}

	/** False if it failed, and undefined if the listener who pressed has gone while it waited. */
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
			if (run === epoch && map().get(key) === (next ?? undefined)) write(before);
			return await presser.tells(run === epoch) ? false : undefined;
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
		get hasArtists() {
			return artists.size > 0;
		},
		get loaded() {
			return loaded;
		},
		get signedOut() {
			return signedOut;
		},
		load,
		known,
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

const sameId = (a: string, b: string) => a.toLowerCase() === b.toLowerCase();

export const isQueueTrackBlocked = (track: Track) => {
	const playId = track.id as string;
	return (!!track.artistUnknown && hidden.hasArtists) ||
		hidden.isBlocked({ recordingMbid: recordingOf(track), artistMbid: track.artistMbid }) ||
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

const say = (saved: Promise<boolean | undefined>) => void saved.then((done) => { if (done === false) pushToast('We couldn’t do that. Try again.'); });

/** For a button that shows a hidden song again, or a song of a hidden artist. */
export const showAgain = (target: HideTarget) =>
	say(hidden.isTrackHidden(target) ? hidden.unhideTrack(target.recordingMbid!) : hidden.unhideArtist(target.artistMbid!));

export function hiddenMenuActions(song: { recordingMbid?: RecordingId | null; title: string; artist?: string | null; artistMbid?: string | null }, asker?: AccountSession): { label: string; run: () => void }[] {
	const recordingMbid = MBID.test(song.recordingMbid ?? '') ? song.recordingMbid : null;
	const artistMbid = MBID.test(song.artistMbid ?? '') ? song.artistMbid : null;
	const artist = song.artist?.trim() ?? '';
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
