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
	import { libraryArt } from '#lib/library/art.js';
	import Artwork from '#lib/player/Artwork.svelte';
	import Icon from '#lib/design/Icon.svelte';
	import HomeTrackRow from './HomeTrackRow.svelte';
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

<main class="nt-workbench-page home" id="main-content">
	<h1 class="nt-workbench-title">Home</h1>

	{#if featured}
		<section class="featured" aria-labelledby="home-featured">
			<div class="hero-copy">
				<p class="nt-workbench-eyebrow"><Icon name="disc-3" size={18} /> From your library</p>
				<h2 id="home-featured">{displayTitle(featured)}</h2>
				{#if displayArtist(featured)}
					<p class="hero-meta">{displayArtist(featured)}{#if typeof featured.year === 'number'} · {featured.year}{/if}</p>
				{/if}
				<div class="hero-actions">
					<a class="nt-button" href={trackHref(featured)}><Icon name="play" size={18} /> Open track</a>
					{#if typeof featured.release === 'string' && featured.release.trim()}
						<a class="nt-button nt-button--ghost" href={'/library?' + new URLSearchParams({ album: featured.release })}>
							<Icon name="disc-3" size={18} /> View album
						</a>
					{/if}
				</div>
			</div>
		</section>
	{/if}

	<section aria-labelledby="home-discovery-heading">
		<header class="shelf-heading">
			<h2 class="nt-workbench-heading" id="home-discovery-heading" tabindex="-1" bind:this={discoveryHeading}>Discover your library</h2>
			{#if featured}<a href="/library">Browse library <Icon name="arrow-right" size={18} /></a>{/if}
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
						<a class="nt-cover-card" href={trackHref(item)}>
							<span class="nt-cover-card-art" aria-hidden="true">
								<Artwork src={libraryArt(item, 250)} />
								<span class="nt-cover-card-play"><Icon name="play" size={16} /></span>
							</span>
							<span class="nt-cover-card-text">
								<strong title={displayTitle(item)}>{displayTitle(item)}</strong>
								{#if displayArtist(item)}<small>{displayArtist(item)}</small>{/if}
							</span>
						</a>
					</li>
				{/each}
			</ul>
		{/if}
	</section>

	<div class="activity">
		<RecentListens items={featured ? items : []} {trackHref} />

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
	.home > h1 { margin-block-end: 1.25rem; }
	.featured {
		--hero-shade: linear-gradient(90deg, #10172c 1%, #10172ce8 24%, #151b3670 62%, #111c3020 100%);
		display: flex;
		align-items: center;
		block-size: clamp(13rem, 18.8cqw, 17rem);
		padding: clamp(1.2rem, 3cqw, 2.5rem);
		border-radius: 1rem;
		background: var(--hero-shade), #131b2b url('/home-feature.webp') center 56% / cover no-repeat;
		color: #f3f5ff;
	}
	.hero-copy { max-inline-size: 30rem; }
	.hero-copy .nt-workbench-eyebrow { display: flex; align-items: center; gap: .45rem; margin: 0; color: #b6c9ff; }
	.hero-copy h2 {
		overflow-wrap: anywhere;
		margin: .52rem 0 .45rem;
		font-size: clamp(2.2rem, 1.1rem + 3.15cqw, 4rem);
		font-weight: 800;
		letter-spacing: -.062em;
		line-height: .99;
	}
	.hero-meta { margin: 0; color: #e0e7f6; font-size: .92rem; }
	.hero-actions { display: flex; flex-wrap: wrap; gap: .6rem; margin-block-start: 1.05rem; }
	.hero-actions a {
		display: inline-flex;
		align-items: center;
		gap: .48rem;
		min-block-size: 2.36rem;
		padding: 0 .8rem;
		border-radius: .55rem;
		background: #b7c9ff;
		color: #10172c;
		font-size: .81rem;
	}
	.hero-actions .nt-button--ghost { border-color: #b4c5f45c; background: #141d33bd; color: #f3f5ff; }
	.shelf-heading {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: .65rem;
		margin-block: 1.55rem .7rem;
	}
	.shelf-heading a { display: inline-flex; align-items: center; gap: .38rem; min-block-size: 2rem; font-size: .82rem; font-weight: 700; text-decoration: none; }
	.shelf-heading a:hover { text-decoration: underline; }
	.discovery-cards {
		display: grid;
		grid-template-columns: repeat(5, minmax(0, 1fr));
		gap: 1rem;
		list-style: none;
		margin: 0;
		padding: 0;
	}
	.activity { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 1.2rem; margin-block-start: 1.2rem; }
	.activity > :global(section:only-child) { grid-column: 1 / -1; }
	.activity .shelf-heading { margin-block-start: 0; }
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
	@media (width <= 799px) {
		.activity { grid-template-columns: minmax(0, 1fr); }
		.discovery-cards {
			grid-template-columns: none;
			grid-auto-flow: column;
			grid-auto-columns: 44%;
			gap: .56rem;
			overflow: auto;
			padding: 3px .08rem .34rem;
			scroll-snap-type: inline proximity;
		}
		.discovery-cards li { scroll-snap-align: start; }
	}
	@media (width <= 40rem) {
		.home > h1 { margin-block-end: .85rem; }
		.featured {
			--hero-shade: linear-gradient(90deg, #11192cec 1%, #10172cba 38%, #111c3012);
			block-size: 13.9rem; padding: 1rem; background-position: center, 66% center;
		}
		.hero-copy h2 { max-inline-size: 11rem; }
		.hero-actions { gap: .36rem; margin-block-start: .85rem; }
		.hero-actions a { min-block-size: 2.45rem; padding-inline: .6rem; font-size: .76rem; }
		.shelf-heading { margin-block: 1.2rem .52rem; }
		.shelf-heading a { font-size: .74rem; }
	}
</style>
