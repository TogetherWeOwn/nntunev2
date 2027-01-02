import { ApiError } from '../api/client.js';
import { isPrivateListeningRefusal } from '../api/errors.js';
import type { PaywallModel } from '../billing/planLimit.js';
import { saved } from '../library/saved.svelte.js';
import { useListenerLoad, type ListenerView } from '../listener/index.svelte.js';
import { catalogueVisibility } from '../settings/catalogue-visibility.svelte.js';
import { isMbid, readArtist, type CatalogueAlbum, type OwnedArtistDetail } from './client.js';

export type ArtistView = ListenerView<OwnedArtistDetail> | { kind: 'paused'; paywall: PaywallModel } | { kind: 'private' };

export const releaseFilters = [
	{ id: 'all', label: 'All', match: (_: CatalogueAlbum) => true },
	{ id: 'albums', label: 'Albums', match: (album: CatalogueAlbum) => album.type === 'Album' },
	{ id: 'singles', label: 'Singles and EPs', match: (album: CatalogueAlbum) => album.type === 'Single' || album.type === 'EP' },
	{ id: 'compilations', label: 'Compilations', match: (album: CatalogueAlbum) => album.type === 'Compilation' }
];

export const cardId = (album: CatalogueAlbum) => album.original && !album.hasSeparateEdition ? album.mbid : album.release_mbid ?? album.mbid;

// The original represents the group's library entry even when its link or a prior save names a pressing.
// One saved as that pressing keeps that entry.
export const saveId = (album: CatalogueAlbum) => {
	const pressing = album.release_mbid ?? album.mbid;
	return album.original && (saved.has('album', album.mbid) || !saved.has('album', pressing)) ? album.mbid : pressing;
};
export const saveIds = (album: CatalogueAlbum) => {
	const id = saveId(album);
	const alias = album.original ? (id === album.mbid ? album.release_mbid : album.mbid) : null;
	return { id, ...(alias && alias !== id && { alias }) };
};

export function cardLines(albums: readonly CatalogueAlbum[]) {
	const key = (album: CatalogueAlbum) => `${album.title}\n${album.year}`;
	const seen = new Map<string, number>();
	for (const album of albums) seen.set(key(album), (seen.get(key(album)) ?? 0) + 1);
	return (album: CatalogueAlbum) => [
		[album.year, album.type].filter(Boolean).join(' · '),
		...(album.track_count !== undefined && seen.get(key(album))! > 1 ? [`${album.track_count} ${album.track_count === 1 ? 'song' : 'songs'}`] : [])
	];
}

export function refusedView(cause: unknown): Exclude<ArtistView, { kind: 'ready' }> {
	if (!(cause instanceof ApiError)) return { kind: 'error' };
	if (cause.status === 404) return { kind: 'missing' };
	if (cause.status === 401) return { kind: 'signin' };
	if (isPrivateListeningRefusal(cause)) return { kind: 'private' };
	if (cause.paywall?.kind === 'terminal') return { kind: 'paused', paywall: cause.paywall };
	return { kind: 'error', reference: cause.requestId };
}

export function artistView(mbid: () => string) {
	let tab = $state('all');

	const loaded = useListenerLoad(
		() => ({ id: mbid(), version: catalogueVisibility.version }),
		async (owner, { id }, signal) => {
			const playableOnly = await catalogueVisibility.playableOnly();
			if (signal.aborted) return undefined;
			return readArtist(owner, id, signal, playableOnly);
		},
		{ missingOn404: true, skip: ({ id }) => (!isMbid(id) ? 'missing' : false) }
	);

	$effect(() => {
		void mbid();
		tab = 'all';
	});

	const detail = $derived(loaded.view.kind === 'ready' ? loaded.view.data : undefined);
	const tabs = $derived(releaseFilters.filter((filter) => detail?.albums.some(filter.match)));
	const current = $derived(tabs.find((filter) => filter.id === tab) ?? tabs[0]);

	return {
		get view() { return loaded.view.kind === 'error' && loaded.view.cause ? refusedView(loaded.view.cause) : loaded.view; },
		get detail() { return detail; },
		get tabs() { return tabs; },
		get current() { return current; },
		pick: (id: string) => (tab = id),
		retry: loaded.retry
	};
}
