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
	import { ARTWORK_PLACEHOLDER_SRC } from '#lib/player/artwork.js';
	import RecentListens from './RecentListens.svelte';

	// Home shows only the visitor's own data: their library snapshot, their
	// favorites and their recent searches. Everything loads client-side with
	// loading/error/empty states; nothing here fetches on the server.
	let items = $state<LibraryItem[]>([]);
	let loading = $state(true);
	let loadError = $state<string | null>(null);
	let libraryUnavailable = $state(false);
	let requiresSignIn = $state(false);
	let accessRefused = $state(false);
	let discoveryHeading: HTMLHeadingElement;

	let session: ReturnType<typeof browserStorage> = null;
	const local = browserStorage('local');
	let favoriteIds = $state<string[]>([]);
	let recentQueries = $state<string[]>([]);
	let readyRecentFindsKey: string | null = null;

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
				session = null;
				favoriteIds = [];
				readyRecentFindsKey = null;
				recentQueries = [];
			}
			// Only a current successful listing may make its history scope ready.
			void update.runIfCurrent?.(() => {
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

	const preview = $derived(items.slice(0, 5));
	const liked = $derived(selectFavoriteItems(items, favoriteIds));
	const featured = $derived(
		!loading && !loadError && !libraryUnavailable && !requiresSignIn && !accessRefused ? preview[0] : undefined
	);
	const trackHref = (item: LibraryItem) => item.id.trim()
		? '/library?' + new URLSearchParams({ track: item.id, t: '0' })
		: '/library';

	function retryDiscovery(event: MouseEvent): void {
		// Loading removes Retry, so keep its keyboard position inside the shelf.
		if (document.activeElement === event.currentTarget) discoveryHeading.focus();
		void refresher.refresh();
	}
</script>

<svelte:head>
	<title>Home — NNTune</title>
</svelte:head>

<main class="nt-wrap home" id="main-content">
	<h1>Home</h1>

	{#if featured}
		<section class="featured" aria-labelledby="home-featured">
			<p>From your library</p>
			<h2 id="home-featured">{displayTitle(featured)}</h2>
			{#if displayArtist(featured)}<p>{displayArtist(featured)}</p>{/if}
			<a class="nt-button" href={trackHref(featured)}>Open track</a>
		</section>
	{/if}

	<section aria-labelledby="home-discovery-heading">
		<header class="shelf-heading">
			<h2 id="home-discovery-heading" tabindex="-1" bind:this={discoveryHeading}>Discover your library</h2>
			{#if featured}<a href="/library">Open Your Library</a>{/if}
		</header>

		{#if loading}
			<p role="status">Loading your library…</p>
		{:else if requiresSignIn}
			<p>
				Sign in to see your library. <a href="/login">Sign in</a>
			</p>
		{:else if accessRefused}
			<p role="alert">You do not have access to this library.</p>
		{:else if loadError}
			<div role="alert">Could not load your library: {loadError}</div>
			<button type="button" onclick={retryDiscovery}>Retry</button>
		{:else if libraryUnavailable}
			<p>Your library is not available yet.</p>
		{:else if items.length === 0}
			<p>
				Your library is empty. <a href="/library">Open Your Library</a> to add tracks.
			</p>
		{:else}
			<ul class="discovery-cards" role="list">
				{#each preview as item (libraryItemKey(item))}
					<li>
						<a href={trackHref(item)}>
							<img src={ARTWORK_PLACEHOLDER_SRC} alt="" />
							<strong>{displayTitle(item)}</strong>
							{#if displayArtist(item)}<span>{displayArtist(item)}</span>{/if}
						</a>
					</li>
				{/each}
			</ul>
			<p><a href="/search">Search your library</a></p>
		{/if}
	</section>

	<div class="activity">
		<RecentListens items={featured ? items : []} />

		{#if liked.length > 0}
			<section aria-labelledby="home-liked-heading">
				<header class="shelf-heading">
					<h2 id="home-liked-heading">Liked ({liked.length})</h2>
					<a href="/library/liked">Open Liked</a>
				</header>
				<ul class="liked-tracks" role="list">
					{#each liked.slice(0, 5) as item (libraryItemKey(item))}
						<li><a href={trackHref(item)}>{displayTitle(item)}</a></li>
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
	.home { inline-size: 100%; max-inline-size: none; padding-block-end: var(--nt-space-4); }
	h1 { font-size: clamp(1.8rem, 1.4rem + 2vi, 2.9rem); margin-block: var(--nt-space-4); }
	h2 { font-size: 1.2rem; margin-block: 0; }
	.featured {
		display: grid;
		justify-items: start;
		align-content: center;
		gap: var(--nt-space-2);
		min-block-size: 14rem;
		padding: clamp(1rem, 3vi, 2rem);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius-pane);
		background: linear-gradient(115deg, var(--nt-bg-raised), var(--nt-accent-tint));
		overflow-wrap: anywhere;
	}
	.featured h2 { font-size: clamp(1.9rem, 1.4rem + 2.5vi, 3rem); line-height: 1.05; }
	.featured p { margin: 0; color: var(--nt-fg-muted); }
	.featured .nt-button { margin-block-start: var(--nt-space-2); }
	.shelf-heading {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		justify-content: space-between;
		gap: var(--nt-space-2);
		margin-block: var(--nt-space-4) var(--nt-space-2);
	}
	.discovery-cards {
		display: grid;
		grid-template-columns: repeat(5, minmax(0, 1fr));
		gap: var(--nt-space-3);
		list-style: none;
		margin: 0;
		padding: 0;
	}
	.discovery-cards a {
		display: grid;
		gap: var(--nt-space-1);
		padding: var(--nt-space-2);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius-pane);
		background: var(--nt-bg-raised);
		color: var(--nt-fg);
		text-decoration: none;
		overflow-wrap: anywhere;
	}
	.discovery-cards a:hover { background: var(--nt-surface-hover); }
	.discovery-cards img {
		display: block;
		inline-size: 100%;
		aspect-ratio: 1;
		border-radius: var(--nt-radius-md);
		background: var(--nt-accent-tint);
	}
	.discovery-cards span { color: var(--nt-fg-muted); font-size: .85rem; }
	.activity { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: var(--nt-space-4); }
	.activity > :global(section:only-child) { grid-column: 1 / -1; }
	.liked-tracks { list-style: none; padding: 0; overflow-wrap: anywhere; }
	.liked-tracks li { padding: var(--nt-space-2); border-block-end: 1px solid var(--nt-border); }
	@media (width <= 799px) {
		.activity { grid-template-columns: minmax(0, 1fr); }
		.featured { min-block-size: 11rem; }
		.discovery-cards {
			grid-template-columns: none;
			grid-auto-flow: column;
			grid-auto-columns: minmax(7.5rem, 43%);
			overflow-x: auto;
			padding: 4px;
			scroll-snap-type: inline proximity;
		}
		.discovery-cards li { scroll-snap-align: start; }
	}
</style>
