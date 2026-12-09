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
	{ id: 'all', label: 'Popular releases', match: (_: CatalogueAlbum) => true },
	{ id: 'albums', label: 'Albums', match: (album: CatalogueAlbum) => album.type === 'Album' },
	{ id: 'singles', label: 'Singles and EPs', match: (album: CatalogueAlbum) => album.type === 'Single' || album.type === 'EP' }
];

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
