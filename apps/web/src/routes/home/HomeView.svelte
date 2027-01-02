<script lang="ts">
	import { onDestroy, onMount, tick, untrack } from 'svelte';
	import { browserStorage, invalidateLibraryCache, libraryItemKey, type LibraryItem } from '#lib/library/cache.js';
	import { mountLibraryRefresher } from '#lib/library/mount-refresher.js';
	import { displayArtist, displayTitle } from '#lib/library/order.js';
	import { createLibraryRefresher } from '#lib/library/refresh.js';
	import { listener } from '#lib/listener/index.svelte.js';
	import { artistImagePath } from '#lib/catalogue/client.js';
	import MediaCard from '#lib/catalogue/MediaCard.svelte';
	import MixShelf from '#lib/catalogue/MixShelf.svelte';
	import Shelf from '#lib/catalogue/Shelf.svelte';
	import { artAt, libraryArt } from '#lib/library/art.js';
	import { albumHref, loadCollections, type Collection } from '#lib/library/collections.js';
	import { loadRecentPlays } from '#lib/library/recent-plays.js';
	import { memberPlaylists } from '#lib/library/member-playlists.svelte.js';
	import { saved } from '#lib/library/saved.svelte.js';
	import { signingIn } from '#lib/auth-fence.js';
	import { mixes, openMixLibrary, type MixLibrary } from '#lib/catalogue/mixes.svelte.js';
	import NewReleasesShelf from './NewReleasesShelf.svelte';
	import DaylistCard from './DaylistCard.svelte';
	import QuickAccess from './QuickAccess.svelte';
	import { shelfHref, trackHref } from './links.js';
	import { greeting, quickTiles, type Tile } from './quick-access.js';

	let items = $state<LibraryItem[]>([]);
	let loading = $state(true);
	let loadError = $state<string | null>(null);
	let libraryUnavailable = $state(false);
	let requiresSignIn = $state(false);
	let accessRefused = $state(false);
	let stateBox = $state<HTMLDivElement>();

	let recentIds = $state<string[]>([]);
	let collections = $state<Collection[]>([]);
	let selection = $state.raw<MixLibrary | null>(null);
	let pending: AbortController | undefined;
	let stopWatchingOwner: (() => void) | undefined;

	// Runs again when the listener's follows change, and when a refused save puts one back.
	$effect.pre(() => {
		const library = selection;
		if (library?.following) untrack(() => void mixes.load(true, library));
	});

	function clearShelves() {
		pending?.abort();
		selection = null;
		recentIds = [];
		collections = [];
		mixes.clear();
	}

	/** Every sign-in or sign-out ends the session, also one that fails. Only a success tells the refresher, so after a failure the server is asked whose library this is. */
	async function reloadAfterAttempt() {
		// A sign-out in this tab takes the lock just after it ends the session.
		await tick();
		await signingIn();
		if (requiresSignIn) return;
		void memberPlaylists.load();
		void refresher.refresh(fetch, true);
	}

	onDestroy(() => {
		pending?.abort();
		stopWatchingOwner?.();
	});

	const refresher = createLibraryRefresher({
		sessionStorage: () => browserStorage('session'),
		invalidateLibraryCache,
		retryVerification: true,
		onStateChange: (state, update) => {
			items = state.items;
			loading = state.loading;
			loadError = state.loadError;
			libraryUnavailable = state.libraryUnavailable;
			requiresSignIn = state.requiresSignIn;
			accessRefused = update.authBoundary && !state.verificationSuspended && !state.requiresSignIn;
			if (update.authBoundary) clearShelves();
			// The listing below can fail while the rest of the account answers.
			if (state.loadError && !update.authBoundary) void loadShelves(update.isCurrent);
			void update.runIfCurrent?.(() => void loadShelves(update.isCurrent));
		}
	});

	$effect(() => {
		void listener.revision;
		untrack(() => void memberPlaylists.load());
	});

	onMount(() => mountLibraryRefresher(refresher));

	async function loadShelves(current: () => boolean): Promise<void> {
		pending?.abort();
		const { signal } = (pending = new AbortController());
		const owner = await listener.acquire(signal);
		if (!owner?.isCurrent() || signal.aborted || !current()) return;
		stopWatchingOwner?.();
		stopWatchingOwner = owner.onRetire(() => {
			clearShelves();
			void reloadAfterAttempt();
		});
		const client = owner.api;
		const active = () => !signal.aborted && owner.isCurrent() && current();

		// The initial Home refresh can establish Library scope after the
		// sidebar mounted. Hydrate its toggle state before showing save actions.
		saved.sync();

		// Home can remount while the shared saved list still contains the last listener.
		// Derive both filters and Quick access from one current account read.
		void openMixLibrary(owner.session, client, signal).then((library) => {
			if (active()) selection = library;
		}, () => {
			if (!active()) return;
			selection = null;
			mixes.clear();
		});

		const [plays, albums, artists] = await Promise.all([
			loadRecentPlays(client, signal).catch(() => []),
			loadCollections(client, 'albums', signal).catch(() => []),
			loadCollections(client, 'artists', signal).catch(() => []),
			saved.settled()
		]);
		if (!active()) return;
		recentIds = [...new Set(plays.map((play) => play.trackId))].slice(0, 12);
		collections = [...albums, ...artists];
	}

	const notice = $derived(loading || requiresSignIn || accessRefused || loadError !== null || libraryUnavailable || items.length === 0);
	const preview = $derived(items.slice(0, 12));
	const byId = $derived(new Map(items.map((item) => [item.id, item])));
	const recent = $derived(recentIds.flatMap((id) => byId.get(id) ?? []));
	const albums = $derived(collections.filter((row) => row.kind === 'Album'));
	const artists = $derived(collections.filter((row) => row.kind === 'Artist'));
	const recentTiles = $derived(recent.map((item): Tile => ({
		key: `track:${item.id}`, title: displayTitle(item), href: trackHref(item), art: libraryArt(item, 250)
	})));
	const tiles = $derived(quickTiles(selection?.items ?? [], selection ? memberPlaylists.playlists : [], recentTiles));
	const hello = greeting(new Date().getHours());

	function retryDiscovery(event: MouseEvent): void {
		if (document.activeElement === event.currentTarget) stateBox?.focus();
		loading = true;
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

	{#if !requiresSignIn && !accessRefused}<DaylistCard />{/if}

	{#if selection}<MixShelf />{/if}

	{#if recent.length > 0}
		<Shelf title="Recently played" href="/library/recent">
			{#each recent as item (item.id)}
				{@render trackCard(item)}
			{/each}
		</Shelf>
	{/if}

	{#if selection}<NewReleasesShelf {selection} />{/if}

	<Shelf title="Discover your library" href={notice ? undefined : shelfHref('library')}>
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
		<Shelf title="Albums in your library" href={shelfHref('albums')}>
			{#each albums as row (row.id)}
				<MediaCard title={row.title} lines={[row.creator]} art={artAt(row.artPath, 250)} color={row.color} href={albumHref(row)}
					save={row.releaseGroupMbid ? { kind: 'album', id: row.releaseGroupMbid, title: row.title, subtitle: row.creator, artPath: row.artPath } : undefined} />
			{/each}
		</Shelf>
	{/if}

	{#if artists.length > 0}
		<Shelf title="Artists in your library" href={shelfHref('artists')}>
			{#each artists as row (row.id)}
				<MediaCard title={row.title} lines={['Artist']} art={artistImagePath(row.id, 250)} href={`/artist/${row.id}`} round
					save={{ kind: 'artist', id: row.id, title: row.title, subtitle: 'Artist', artPath: artistImagePath(row.id, 250) }} />
			{/each}
		</Shelf>
	{/if}
</main>

<style>
	.home { display: grid; align-content: start; gap: var(--nt-space-px-24); }
	.home > h1 { margin-block-end: 0; }
	.state { flex: none; max-inline-size: 32rem; color: var(--nt-fg-muted); }
	.state p { margin: 0; }
</style>
