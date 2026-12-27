import { onDestroy, onMount } from 'svelte';
import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiClient, ApiError } from '../api/client.js';
import { observeAccountSession, signInSettled, type AccountSession } from '../auth-fence.js';
import { subscribeLocalAuthTransition } from '../auth-transition.js';
import { saved } from '../library/saved.svelte.js';
import { catalogueVisibility } from '../settings/catalogue-visibility.svelte.js';
import { isMbid, readArtist, type ArtistDetail, type CatalogueAlbum } from './client.js';

export type ArtistView =
	| { kind: 'loading' }
	| { kind: 'missing' }
	| { kind: 'signed-out' }
	| { kind: 'ready'; detail: ArtistDetail; session?: AccountSession }
	| { kind: 'error'; reference?: string };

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

export function artistView(mbid: () => string) {
	let view = $state.raw<ArtistView>({ kind: 'loading' });
	let attempt = $state(0);
	let tab = $state('all');

	const account = observeAccountSession(() => attempt++);
	onDestroy(account.dispose);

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
		const read = async () => {
			await signInSettled(abort.signal);
			const session = await account.capture();
			const playableOnly = await catalogueVisibility.playableOnly();
			return { detail: await readArtist(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL }), id, abort.signal, playableOnly), session };
		};
		read().then(
			(loaded) => { if (!abort.signal.aborted) view = { kind: 'ready', ...loaded }; },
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
		retry: () => attempt++,
		/** Another tab can change the account while this artist stays open. The press then plays nothing and loads the page for the new listener. */
		act(run: (session?: AccountSession) => unknown) {
			if (view.kind !== 'ready') return;
			if (view.session?.isCurrent() === false) attempt++;
			else void run(view.session);
		}
	};
}
