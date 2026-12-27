import { untrack } from 'svelte';
import { ApiError, type HiddenArtist, type HiddenTrack } from '../api/client.js';
import type { RecordingId } from '../catalogue/ids.js';
import { defineListenerStore, listener, ownerOfItem, type ListenerOwner } from '../listener/index.svelte.js';
import { recordingOf, type Track } from '../player/queue.js';

export type HideTarget = { recordingMbid?: RecordingId | null; artistMbid?: string | null };

type Kind = 'track' | 'artist';
const MBID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export interface HiddenStore {
	readonly tracks: readonly HiddenTrack[];
	readonly artists: readonly HiddenArtist[];
	readonly loaded: boolean;
	load(): Promise<void>;
	isTrackHidden(target: HideTarget): boolean;
	isArtistHidden(target: HideTarget): boolean;
	isBlocked(target: HideTarget): boolean;
	hideTrack(id: RecordingId, title: string, artist: string): Promise<boolean>;
	unhideTrack(id: RecordingId): Promise<boolean>;
	hideArtist(id: string, name: string): Promise<boolean>;
	unhideArtist(id: string): Promise<boolean>;
}

const has = (map: ReadonlyMap<string, unknown>, id: string | null | undefined) => !!id && map.has(id.toLowerCase());

function createOwnerHidden(owner: ListenerOwner): HiddenStore {
	let tracks = $state.raw<ReadonlyMap<string, HiddenTrack>>(new Map());
	let artists = $state.raw<ReadonlyMap<string, HiddenArtist>>(new Map());
	let loaded = $state(false);
	let pending: Promise<void> | undefined;
	let saves: Promise<unknown> = Promise.resolve();

	function load() {
		if (!owner.isCurrent()) return Promise.resolve();
		return (pending ??= (async () => {
			try {
				const list = await owner.api.getHidden(owner.signal);
				if (!owner.isCurrent()) return;
				tracks = new Map([...[...list.tracks].reverse().map((t) => [t.id, t] as const), ...tracks]);
				artists = new Map([...[...list.artists].reverse().map((a) => [a.id, a] as const), ...artists]);
				loaded = true;
			} catch (cause) {
				if (owner.isCurrent() && !(cause instanceof ApiError && cause.status === 401)) pending = undefined;
			}
		})());
	}

	async function change(kind: Kind, id: string, next: HiddenTrack | HiddenArtist | null): Promise<boolean> {
		if (!owner.ensureCurrent()) return false;
		const key = id.toLowerCase();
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
			if (!owner.isCurrent()) throw new Error('Account changed');
			if (next && kind === 'track') await owner.api.hide({ kind, id: key, title: (next as HiddenTrack).title, artist: (next as HiddenTrack).artist });
			else if (next) await owner.api.hide({ kind: 'artist', id: key, name: (next as HiddenArtist).name });
			else await owner.api.unhide(kind, key);
		});
		saves = save.catch(() => {});
		try {
			await save;
			return true;
		} catch {
			if (owner.isCurrent() && map().get(key) === (next ?? undefined)) write(before);
			return false;
		}
	}

	return {
		get tracks(): readonly HiddenTrack[] { return [...tracks.values()].reverse(); },
		get artists(): readonly HiddenArtist[] { return [...artists.values()].reverse(); },
		get loaded() { return loaded; },
		load,
		isTrackHidden: (target: HideTarget) => has(tracks, target.recordingMbid),
		isArtistHidden: (target: HideTarget) => has(artists, target.artistMbid),
		isBlocked: (target: HideTarget) => has(tracks, target.recordingMbid) || has(artists, target.artistMbid),
		hideTrack: (id: RecordingId, title: string, artist: string) => change('track', id, { id: id.toLowerCase(), title, artist }),
		unhideTrack: (id: RecordingId) => change('track', id, null),
		hideArtist: (id: string, name: string) => change('artist', id, { id: id.toLowerCase(), name }),
		unhideArtist: (id: string) => change('artist', id, null)
	};
}

const emptyHidden = (): HiddenStore => ({
	tracks: [],
	artists: [],
	loaded: false,
	load: async () => {},
	isTrackHidden: () => false,
	isArtistHidden: () => false,
	isBlocked: () => false,
	hideTrack: async () => false,
	unhideTrack: async () => false,
	hideArtist: async () => false,
	unhideArtist: async () => false
});

const hiddenStore = defineListenerStore(createOwnerHidden, emptyHidden);

export const hiddenFor = (owner: ListenerOwner): HiddenStore => hiddenStore.forOwner(owner);

async function activeHidden(): Promise<HiddenStore | undefined> {
	const owner = listener.current?.isCurrent() ? listener.current : await listener.acquire();
	return owner ? hiddenStore.forOwner(owner) : undefined;
}

async function mutateHidden(run: (store: HiddenStore) => Promise<boolean>): Promise<boolean> {
	const owner = untrack(() => listener.current);
	if (!owner || !owner.ensureCurrent()) return false;
	return run(hiddenStore.forOwner(owner));
}

export const hidden: HiddenStore = {
	get tracks() { return hiddenStore.current.tracks; },
	get artists() { return hiddenStore.current.artists; },
	get loaded() { return hiddenStore.current.loaded; },
	async load() { await (await activeHidden())?.load(); },
	isTrackHidden: (target) => hiddenStore.current.isTrackHidden(target),
	isArtistHidden: (target) => hiddenStore.current.isArtistHidden(target),
	isBlocked: (target) => hiddenStore.current.isBlocked(target),
	hideTrack: (id, title, artist) => mutateHidden((store) => store.hideTrack(id, title, artist)),
	unhideTrack: (id) => mutateHidden((store) => store.unhideTrack(id)),
	hideArtist: (id, name) => mutateHidden((store) => store.hideArtist(id, name)),
	unhideArtist: (id) => mutateHidden((store) => store.unhideArtist(id))
};

const sameId = (a: string, b: string) => a.toLowerCase() === b.toLowerCase();

export const isQueueTrackBlocked = (track: Track, owner = ownerOfItem(track)) => {
	const store = owner ? hiddenFor(owner) : hidden;
	const playId = track.id as string;
	return store.isBlocked({ recordingMbid: recordingOf(track), artistMbid: track.artistMbid }) ||
		(!sameId(recordingOf(track), playId) && store.isTrackHidden({ recordingMbid: playId }));
};

export function queueTrackHiddenIds(track: Track): RecordingId[] {
	const owner = ownerOfItem(track);
	const store = owner ? hiddenFor(owner) : hidden;
	const recording = recordingOf(track);
	const playId = track.id as string;
	const ids: RecordingId[] = [];
	if (MBID.test(recording) && store.isTrackHidden({ recordingMbid: recording })) ids.push(recording);
	if (!sameId(recording, playId) && MBID.test(playId) && store.isTrackHidden({ recordingMbid: playId })) ids.push(playId);
	return ids;
}

export function queueTrackHideTarget(track: Track): RecordingId {
	return queueTrackHiddenIds(track)[0] ?? recordingOf(track);
}

export const queueTrackMenuActions = (
	track: Track,
	details?: { title?: string; artist?: string | null; artistMbid?: string | null }
) => {
	const owner = ownerOfItem(track) ?? untrack(() => listener.current);
	const title = details?.title ?? track.title;
	const artist = details && 'artist' in details ? details.artist : (track.artistName ?? track.artist);
	const artistMbid = details && 'artistMbid' in details ? details.artistMbid : track.artistMbid;
	const hiddenIds = queueTrackHiddenIds(track);
	if (hiddenIds.length > 0) {
		return [
			{ label: 'Show this song', run: () => { if (owner?.ensureCurrent()) for (const id of hiddenIds) void hiddenFor(owner).unhideTrack(id); } },
			...hiddenMenuActions({ title, artist, artistMbid }, owner)
		];
	}
	return hiddenMenuActions({ recordingMbid: recordingOf(track), title, artist, artistMbid }, owner);
};

export function hiddenMenuActions(
	song: { recordingMbid?: RecordingId | null; title: string; artist?: string | null; artistMbid?: string | null },
	explicitOwner?: ListenerOwner | null
): { label: string; run: () => void }[] {
	const owner = explicitOwner ?? ownerOfItem(song) ?? untrack(() => listener.current);
	const store = owner ? hiddenFor(owner) : hidden;
	const recordingMbid = MBID.test(song.recordingMbid ?? '') ? song.recordingMbid : null;
	const artistMbid = MBID.test(song.artistMbid ?? '') ? song.artistMbid : null;
	const artist = song.artist?.trim() ?? '';
	const runWithOwner = (fn: (active: HiddenStore) => Promise<boolean>) => () => {
		if (!owner || !owner.ensureCurrent()) return;
		void fn(hiddenFor(owner));
	};
	return [
		...(recordingMbid
			? [store.isTrackHidden({ recordingMbid })
				? { label: 'Show this song', run: runWithOwner((active) => active.unhideTrack(recordingMbid)) }
				: { label: 'Hide this song', run: runWithOwner((active) => active.hideTrack(recordingMbid, song.title, artist)) }]
			: []),
		...(artistMbid && artist
			? [store.isArtistHidden({ artistMbid })
				? { label: 'Play this artist again', run: runWithOwner((active) => active.unhideArtist(artistMbid)) }
				: { label: 'Don’t play this artist', run: runWithOwner((active) => active.hideArtist(artistMbid, artist)) }]
			: [])
	];
}
