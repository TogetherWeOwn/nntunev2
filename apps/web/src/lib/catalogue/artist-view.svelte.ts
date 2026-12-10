import { onMount } from 'svelte';
import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiClient, ApiError } from '../api/client.js';
import { subscribeLocalAuthTransition } from '../auth-transition.js';
import { catalogueVisibility } from '../settings/catalogue-visibility.svelte.js';
import { isMbid, readArtist, type ArtistDetail, type CatalogueAlbum } from './client.js';

export type ArtistView =
	| { kind: 'loading' }
	| { kind: 'missing' }
	| { kind: 'signed-out' }
	| { kind: 'ready'; detail: ArtistDetail }
	| { kind: 'error'; reference?: string };

export const releaseFilters = [
	{ id: 'all', label: 'All', match: (_: CatalogueAlbum) => true },
	{ id: 'albums', label: 'Albums', match: (album: CatalogueAlbum) => album.type === 'Album' },
	{ id: 'singles', label: 'Singles and EPs', match: (album: CatalogueAlbum) => album.type === 'Single' || album.type === 'EP' }
];

/** An edition card opens its own release; a card with none opens its album. */
export const cardId = (album: CatalogueAlbum) => album.release_mbid ?? album.mbid;

/** An album's first card saves as the album, as every other page saves it; its later editions save as their releases. */
export function saveIds(albums: readonly CatalogueAlbum[]) {
	const first = new Map<string, string>();
	for (const album of albums) if (!first.has(album.mbid)) first.set(album.mbid, cardId(album));
	return (album: CatalogueAlbum) => (first.get(album.mbid) === cardId(album) ? album.mbid : cardId(album));
}

/** Cards of one album that share a title and year add their song counts, so they can be told apart. */
export function cardLines(albums: readonly CatalogueAlbum[]) {
	const key = (album: CatalogueAlbum) => `${album.title}\n${album.year}`;
	const seen = new Map<string, number>();
	for (const album of albums) seen.set(key(album), (seen.get(key(album)) ?? 0) + 1);
	return (album: CatalogueAlbum) => [
		[album.year, album.type].filter(Boolean).join(' · '),
		...(album.track_count !== undefined && seen.get(key(album))! > 1 ? [`${album.track_count} ${album.track_count === 1 ? 'song' : 'songs'}`] : [])
	];
}

/** The artist page and its Discography page load the same artist and filter the same releases. */
export function artistView(mbid: () => string) {
	let view = $state.raw<ArtistView>({ kind: 'loading' });
	let attempt = $state(0);
	let tab = $state('all');

	const detail = $derived(view.kind === 'ready' ? view.detail : undefined);
	const tabs = $derived(releaseFilters.filter((filter) => detail?.albums.some(filter.match)));
	const current = $derived(tabs.find((filter) => filter.id === tab) ?? tabs[0]);

	$effect(() => {
		void attempt;
		void catalogueVisibility.version;
		const id = mbid();
		tab = 'all';
		if (!isMbid(id)) return void (view = { kind: 'missing' });
		view = { kind: 'loading' };
		const abort = new AbortController();
		catalogueVisibility.playableOnly().then((playableOnly) => readArtist(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL }), id, abort.signal, playableOnly)).then(
			(loaded) => (view = { kind: 'ready', detail: loaded }),
			(cause) => {
				if (abort.signal.aborted) return;
				const status = cause instanceof ApiError ? cause.status : 0;
				view = status === 404 ? { kind: 'missing' } : status === 401 ? { kind: 'signed-out' }
					: { kind: 'error', reference: cause instanceof ApiError ? cause.requestId : undefined };
			}
		);
		return () => abort.abort();
	});

	onMount(() => subscribeLocalAuthTransition(() => attempt++));

	return {
		get view() { return view; },
		get detail() { return detail; },
		get tabs() { return tabs; },
		get current() { return current; },
		pick: (id: string) => (tab = id),
		retry: () => attempt++
	};
}
