import { ApiError, isOtherSignIn, needsReload, ownChoices, reloadAfterSwitch, type HiddenArtist, type HiddenTrack } from '../api/client.js';
import { observeAccountSession, type AccountSession } from '../auth-fence.js';
import type { RecordingId } from '../catalogue/ids.js';
import { recordingOf, type Track } from '../player/queue.js';
import { pushToast } from '../shell/toasts.js';

/** False if it failed, `reload` if the request named no sign-in, and undefined if the listener who pressed has gone while it waited. */
export type Saved = boolean | 'reload' | undefined;
export type HideTarget = { recordingMbid?: RecordingId | null; artistMbid?: string | null };

type Kind = 'track' | 'artist';
type Row = HiddenTrack | HiddenArtist;
const byKind = <T>() => ({ track: new Map<string, T>(), artist: new Map<string, T>() });
const MBID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

function createHidden() {
	let tracks = $state.raw<ReadonlyMap<string, HiddenTrack>>(new Map());
	let artists = $state.raw<ReadonlyMap<string, HiddenArtist>>(new Map());
	/** What the server has or, until the list has come, what it took from this page. Null is for what is shown again. Presses that it has not answered go over that. */
	let stored = byKind<Row | null>(), pressed = byKind<{ next: Row | null }>();
	let loaded = $state(false);
	let pending: Promise<void> | undefined;
	/** The server answered 401. Nothing asks again until the member presses Play or the account changes. */
	let signedOut = false;
	let wanted = false;
	let epoch = 0;
	let saves: Promise<unknown> = Promise.resolve();

	function show() {
		const rows = (kind: Kind) => new Map([...new Map([...stored[kind], ...[...pressed[kind]].map(([id, { next }]) => [id, next] as const)])].filter(([, row]) => row));
		tracks = rows('track') as Map<string, HiddenTrack>;
		artists = rows('artist') as Map<string, HiddenArtist>;
	}
	const forget = () => {
		epoch++;
		saves = Promise.resolve();
		pending = undefined;
		signedOut = false;
		loaded = false;
		stored = byKind();
		pressed = byKind();
		show();
		if (wanted) reload.start();
	};
	const account = observeAccountSession(forget);
	const own = ownChoices(account, () => {
		wanted = true;
		forget();
	});
	const reload = reloadAfterSwitch(() => load());

	function load() {
		wanted = true;
		account.prepare();
		return (pending ??= (async () => {
			const run = epoch;
			try {
				const list = await own.read((api) => api.getHidden(), true);
				if (run !== epoch) return;
				// The list can be from before what the server took since it was asked for.
				const all = (kind: Kind, rows: readonly Row[]) => new Map([...[...rows].reverse().map((row) => [row.id, row] as const), ...stored[kind]]);
				stored = { track: all('track', list.tracks), artist: all('artist', list.artists) };
				show();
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

	async function change(kind: Kind, id: string, next: Row | null, asker?: AccountSession): Promise<Saved> {
		const key = id.toLowerCase();
		const presser = own.press(asker);
		const run = epoch;
		const press = { next };
		pressed[kind].set(key, press);
		show();
		const settle = () => {
			if (pressed[kind].get(key) === press) pressed[kind].delete(key);
			show();
		};
		const save = saves.then(async () => {
			if (run !== epoch) throw new Error('Account changed');
			await presser.send((api, named) => {
				if (!next) return api.unhide(kind, key, named);
				return api.hide(kind === 'track' ? { kind, id: key, title: (next as HiddenTrack).title, artist: (next as HiddenTrack).artist }
					: { kind, id: key, name: (next as HiddenArtist).name }, named);
			});
		});
		saves = save.catch(() => {});
		try {
			await save;
			if (run === epoch) {
				stored[kind].delete(key);
				stored[kind].set(key, next);
				settle();
				if (presser.retryList && wanted && !pending) await load();
			}
			return true;
		} catch (cause) {
			if (run === epoch) settle();
			if (needsReload(cause)) return 'reload';
			return isOtherSignIn(cause) || await presser.tells(run === epoch) ? false : undefined;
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
		/** Next can use the preferences already here after a failure or timeout, but never cross listeners. */
		waitForNext(ms: number) {
			account.prepare();
			if (loaded) return;
			const run = epoch;
			return known(ms).then(() => !account.prepare() && run === epoch);
		},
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

export const HIDDEN_WAIT_MS = 2_000;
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

const say = (saved: Promise<Saved>) => void saved.then((done) => {
	if (done === false || done === 'reload') pushToast(`We couldn’t do that. ${done ? 'Reload this page and try' : 'Try'} again.`);
});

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
