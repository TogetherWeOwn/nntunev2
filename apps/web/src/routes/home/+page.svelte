<script lang="ts">
	import { onMount } from 'svelte';
	import {
		browserStorage,
		invalidateLibraryCache,
		libraryItemKey,
		type LibraryItem
	} from '#lib/library/cache.js';
	import { favoritesKey, loadFavorites, selectFavoriteItems } from '#lib/library/favorites.js';
	import { mountLibraryRefresher } from '#lib/library/mount-refresher.js';
	import { displayArtist, displayTitle } from '#lib/library/order.js';
	import { loadRecentFinds, recentFindsKey } from '#lib/library/recent-finds.js';
	import { createLibraryRefresher } from '#lib/library/refresh.js';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { ApiClient } from '#lib/api/client.js';
	import { artistImagePath } from '#lib/catalogue/client.js';
	import MediaCard from '#lib/catalogue/MediaCard.svelte';
	import Shelf from '#lib/catalogue/Shelf.svelte';
	import Icon from '#lib/design/Icon.svelte';
	import { libraryArt } from '#lib/library/art.js';
	import { loadCollections, type Collection } from '#lib/library/collections.js';
	import { loadRecentPlays } from '#lib/library/recent-plays.js';
	import { saved } from '#lib/library/saved.svelte.js';
	import HomeTrackRow from './HomeTrackRow.svelte';
	import QuickAccess from './QuickAccess.svelte';
	import RecentListens from './RecentListens.svelte';
	import { greeting, quickTiles, type Tile } from './quick-access.js';

	// Home shows only the visitor's own data: their library snapshot, their
	// favorites and their recent searches. Everything loads client-side with
	// loading/error/empty states; nothing here fetches on the server.
	let items = $state<LibraryItem[]>([]);
	let loading = $state(true);
	let loadError = $state<string | null>(null);
	let libraryUnavailable = $state(false);
	let requiresSignIn = $state(false);
	let accessRefused = $state(false);
	let stateBox = $state<HTMLDivElement>();

	let session: ReturnType<typeof browserStorage> = null;
	const local = browserStorage('local');
	let favoriteIds = $state<string[]>([]);
	let recentQueries = $state<string[]>([]);
	let readyRecentFindsKey: string | null = null;
	let recentIds = $state<string[]>([]);
	let collections = $state<Collection[]>([]);
	let epoch = 0;

	const refresher = createLibraryRefresher({
		sessionStorage: () => browserStorage('session'),
		invalidateLibraryCache,
		onStateChange: (state, update) => {
			items = state.items;
			loading = state.loading;
			loadError = state.loadError;
			libraryUnavailable = state.libraryUnavailable;
			requiresSignIn = state.requiresSignIn;
			accessRefused = update.authBoundary && !state.verificationSuspended && !state.requiresSignIn;
			if (update.authBoundary) {
				epoch++;
				recentIds = [];
				collections = [];
				session = null;
				favoriteIds = [];
				readyRecentFindsKey = null;
				recentQueries = [];
			}
			// Only a current successful listing may make its history scope ready.
			void update.runIfCurrent?.(() => {
				void loadShelves(epoch);
				session = update.storageScope ?? null;
				favoriteIds = loadFavorites(session, local);
				readyRecentFindsKey = recentFindsKey(session);
				recentQueries = loadRecentFinds(session, local);
			});
		}
	});

	onMount(() => {
		const unmountRefresher = mountLibraryRefresher(refresher);
		// A null storage key means the area was cleared.

		const onStorage = (event: StorageEvent): void => {
			if (event.key === null || event.key === favoritesKey(session)) {
				favoriteIds = loadFavorites(session, local);
			}
			if (
				readyRecentFindsKey !== null &&
				(event.key === null || event.key === readyRecentFindsKey) &&
				readyRecentFindsKey === recentFindsKey(session)
			) {
				recentQueries = loadRecentFinds(session, local);
			}
		};
		window.addEventListener('storage', onStorage);
		return () => {
			window.removeEventListener('storage', onStorage);
			unmountRefresher();
		};
	});

	// Shelves beyond the library listing are extras: a failed read hides them and nothing else.
	async function loadShelves(mine: number): Promise<void> {
		const client = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL });
		const [plays, albums, artists] = await Promise.all([
			loadRecentPlays(client).catch(() => []),
			loadCollections(client, 'albums').catch(() => []),
			loadCollections(client, 'artists').catch(() => [])
		]);
		if (mine !== epoch) return;
		recentIds = [...new Set(plays.map((play) => play.trackId))].slice(0, 12);
		collections = [...albums, ...artists];
	}

	const notice = $derived(loading || requiresSignIn || accessRefused || loadError !== null || libraryUnavailable || items.length === 0);
	const preview = $derived(items.slice(0, 12));
	const byId = $derived(new Map(items.map((item) => [item.id, item])));
	const recent = $derived(recentIds.flatMap((id) => byId.get(id) ?? []));
	const albums = $derived(collections.filter((row) => row.kind === 'Album'));
	const artists = $derived(collections.filter((row) => row.kind === 'Artist'));
	const art = (path: string | null) => path && `${path}?size=250`;
	const albumHref = (row: Collection) => row.releaseGroupMbid
		? `/album/${row.releaseGroupMbid}`
		: '/library?' + new URLSearchParams({ album: row.title });
	const recentTiles = $derived(recent.map((item): Tile => ({
		key: `track:${item.id}`, title: displayTitle(item), href: trackHref(item), art: libraryArt(item, 250)
	})));
	const tiles = $derived(quickTiles(saved.items, recentTiles));
	const hello = greeting(new Date().getHours());
	const liked = $derived(selectFavoriteItems(items, favoriteIds));
	const trackHref = (item: LibraryItem) => item.id.trim()
		? '/library?' + new URLSearchParams({ track: item.id, t: '0' })
		: '/library';

	function retryDiscovery(event: MouseEvent): void {
		// Loading removes Retry, so keep its keyboard position inside the shelf.
		if (document.activeElement === event.currentTarget) stateBox?.focus();
		void refresher.refresh();
	}
</script>

{#snippet trackCard(item: LibraryItem)}
	<MediaCard title={displayTitle(item)} lines={displayArtist(item) ? [displayArtist(item) ?? ''] : []} art={libraryArt(item, 250)} href={trackHref(item)} />
{/snippet}

<svelte:head>
	<title>Home — NNTune</title>
</svelte:head>

<main class="nt-workbench-page home" id="main-content">
	<h1 class="nt-workbench-title">{hello}</h1>

	{#if !requiresSignIn && !accessRefused}<QuickAccess {tiles} />{/if}

	{#if recent.length > 0}
		<Shelf title="Recently played">
			{#each recent as item (item.id)}
				{@render trackCard(item)}
			{/each}
		</Shelf>
	{/if}

	<Shelf title="Discover your library" href={notice ? undefined : '/library'}>
		{#if notice}
			<div class="state" tabindex="-1" bind:this={stateBox}>
				{#if loading}
					<p role="status">Loading your library…</p>
				{:else if requiresSignIn}
					<p>Sign in to see your library. <a href="/login">Sign in</a></p>
				{:else if accessRefused}
					<p role="alert">You do not have access to this library.</p>
				{:else if loadError}
					<div role="alert">Could not load your library: {loadError}</div>
					<button type="button" onclick={retryDiscovery}>Retry</button>
				{:else if libraryUnavailable}
					<p>Your library is not available yet.</p>
				{:else}
					<p>Your library is empty. <a href="/library">Open Your Library</a> to add tracks.</p>
				{/if}
			</div>
		{:else}
			{#each preview as item (libraryItemKey(item))}
				{@render trackCard(item)}
			{/each}
		{/if}
	</Shelf>

	{#if albums.length > 0}
		<Shelf title="Albums in your library">
			{#each albums as row (row.id)}
				<MediaCard title={row.title} lines={[row.creator]} art={art(row.artPath)} href={albumHref(row)} />
			{/each}
		</Shelf>
	{/if}

	{#if artists.length > 0}
		<Shelf title="Artists in your library">
			{#each artists as row (row.id)}
				<MediaCard title={row.title} lines={['Artist']} art={artistImagePath(row.id, 250)} href={`/artist/${row.id}`} round />
			{/each}
		</Shelf>
	{/if}

	<div class="activity">
		<RecentListens items={notice ? [] : items} {trackHref} />

		{#if liked.length > 0}
			<section aria-labelledby="home-liked-heading">
				<header class="shelf-heading">
					<h2 class="nt-workbench-heading" id="home-liked-heading">Liked tracks</h2>
					<a href="/library/liked">All favorites <Icon name="arrow-right" size={18} /></a>
				</header>
				<ul class="home-track-list" role="list">
					{#each liked.slice(0, 5) as item (libraryItemKey(item))}
						<li><HomeTrackRow {item} href={trackHref(item)} liked /></li>
					{/each}
				</ul>
			</section>
		{/if}
	</div>

	{#if !loading && !loadError && !libraryUnavailable && recentQueries.length > 0}
		<section aria-labelledby="home-recent-heading">
			<h2 id="home-recent-heading">Recent searches</h2>
			<ul>
				{#each recentQueries as query (query)}
					<li><a href={`/search?q=${encodeURIComponent(query)}`}>{query}</a></li>
				{/each}
			</ul>
		</section>
	{/if}
</main>

<style>
	.home { display: grid; align-content: start; gap: var(--nt-space-px-24); }
	.home > h1 { margin-block-end: 0; }
	.state { flex: none; max-inline-size: 32rem; color: var(--nt-fg-muted); }
	.state p { margin: 0; }
	.shelf-heading {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: .65rem;
		margin-block: 0 .7rem;
	}
	.shelf-heading a { display: inline-flex; align-items: center; gap: .38rem; min-block-size: 2rem; font-size: .82rem; font-weight: 700; text-decoration: none; }
	.shelf-heading a:hover { text-decoration: underline; }
	.activity { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 1.2rem; }
	.activity > :global(section:only-child) { grid-column: 1 / -1; }
	.activity :global(.home-track-list) {
		list-style: none;
		margin: 0;
		padding: 0;
		overflow: hidden;
		border: 1px solid var(--nt-border);
		border-radius: .78rem;
		background: var(--nt-bg-raised);
	}
	.activity :global(.home-track-list li + li) { border-block-start: 1px solid var(--nt-border); }
	@media (width <= 799px) { .activity { grid-template-columns: minmax(0, 1fr); } }
</style>
