<script lang="ts">
	import { onMount, tick } from 'svelte';
	import { page } from '$app/state';
	import { artistView, cardId, cardLines, saveIds } from '#lib/catalogue/artist-view.svelte.js';
	import ArtistStates from '#lib/catalogue/ArtistStates.svelte';
	import DiscographyRelease from '#lib/catalogue/DiscographyRelease.svelte';
	import MediaCard from '#lib/catalogue/MediaCard.svelte';
	import Icon from '#lib/design/Icon.svelte';
	import ContextMenu from '#lib/interactions/ContextMenu.svelte';
	import { menuAt, type MenuRequest } from '#lib/interactions/context-menu.js';
	import { artAt } from '#lib/library/art.js';
	import { catalogueVisibility } from '#lib/settings/catalogue-visibility.svelte.js';

	const mbid = $derived(page.params.mbid ?? '');
	const artist = artistView(() => mbid);
	const detail = $derived(artist.detail);
	const viewKey = 'nntune:discography-view';
	let grid = $state(false);
	let byTitle = $state(false);
	let menu = $state.raw<MenuRequest | null>(null);
	const releases = $derived.by(() => {
		const items = artist.current && detail ? detail.albums.filter(artist.current.match) : [];
		return byTitle ? items.sort((a, b) => a.title.localeCompare(b.title, undefined, { sensitivity: 'base' })) : items;
	});
	let limit = $derived(Math.min(releases.length, 2));

	onMount(() => {
		try { grid = localStorage.getItem(viewKey) === 'grid'; } catch {}
	});

	function layout(showGrid: boolean) {
		grid = showGrid;
		try { localStorage.setItem(viewKey, grid ? 'grid' : 'list'); } catch {}
	}

	function loadMore(node: HTMLElement) {
		const observer = new IntersectionObserver(([entry]) => {
			if (entry.isIntersecting && node.isConnected && !node.matches(':focus')) limit += 2;
		}, { rootMargin: '400px' });
		observer.observe(node);
		return () => observer.disconnect();
	}

	async function showMore(button: HTMLButtonElement) {
		const last = button.previousElementSibling;
		limit += 2;
		await tick();
		last?.nextElementSibling?.querySelector<HTMLAnchorElement>('h2 a')?.focus();
	}
</script>

<svelte:head>
	<title>{detail ? `${detail.artist.name} discography — NNTune` : 'Discography — NNTune'}</title>
</svelte:head>

<main class="nt-workbench-page discography" id="main-content" aria-busy={artist.view.kind === 'loading'}>
	{#if detail}
		<header class:compact={grid}>
			<h1><a href={`/artist/${mbid}`}>{detail.artist.name}</a></h1>
			{#if artist.current}
				<div class="tools">
					<button type="button" aria-haspopup="menu" aria-label={`Release type: ${artist.current.label}`}
						onclick={(event) => menu = menuAt(event.currentTarget, 'Release type', artist.tabs.map(tab => ({
							label: tab.label, checked: tab === artist.current, run: () => artist.pick(tab.id)
						})))}>
						{artist.current.label}<Icon name="chevron-down" size={16} />
					</button>
					<button type="button" aria-haspopup="menu" aria-label={`Sort and view: ${byTitle ? 'Title' : 'Release date'}, ${grid ? 'Grid' : 'List'}`}
						onclick={(event) => menu = menuAt(event.currentTarget, 'Sort and view', [
							{ label: 'Release date', checked: !byTitle, run: () => byTitle = false },
							{ label: 'Title', checked: byTitle, run: () => byTitle = true },
							{ label: 'List', checked: !grid, run: () => layout(false) },
							{ label: 'Grid', checked: grid, run: () => layout(true) }
						])}>
						{byTitle ? 'Title' : 'Release date'}
						{#if grid}<svg width="16" height="16" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true"><path d="M1 1h6v6H1zM9 1h6v6H9zM1 9h6v6H1zM9 9h6v6H9z"/></svg>
						{:else}<Icon name="list-music" size={16} />{/if}
					</button>
				</div>
			{/if}
		</header>
		{#if artist.current}
			<section class:grid aria-label="Releases">
				{#if grid}
					{@const lines = cardLines(releases)}
					{#each releases as album (cardId(album))}
						<MediaCard title={album.title} lines={lines(album)} art={artAt(album.art_url, 250)} href={`/album/${cardId(album)}`}
							save={{ kind: 'album', ...saveIds(album), title: album.title, subtitle: album.artist ?? detail.artist.name, artPath: album.art_url }} />
					{/each}
				{:else}
					{#each releases.slice(0, limit) as album (cardId(album))}
						<DiscographyRelease {album} act={artist.act} />
					{/each}
					{#if limit < releases.length}
						{#key limit}
							<button type="button" class="more" {@attach loadMore} onclick={(event) => showMore(event.currentTarget)}>More releases</button>
						{/key}
					{/if}
				{/if}
			</section>
		{:else}
			<p>
				{#if catalogueVisibility.showUnavailable}Nothing in the catalogue for this artist yet.
				{:else}Nothing to play from this artist yet. <a href="/settings">Show songs we don’t have yet</a>{/if}
			</p>
		{/if}
	{:else if artist.view.kind !== 'ready'}
		<ArtistStates view={artist.view} onretry={artist.retry} />
	{/if}
</main>
{#if menu}<ContextMenu request={menu} onclose={() => menu = null} />{/if}

<style>
	header, .tools, button { display: flex; align-items: center; gap: var(--nt-space-px-8); }
	header { flex-wrap: wrap; justify-content: space-between; margin-block: var(--nt-space-px-32) var(--nt-space-px-48); }
	header.compact { margin-block-end: var(--nt-space-px-8); }
	h1 { margin: 0; font-size: var(--nt-text-2xl); letter-spacing: -0.035em; overflow-wrap: anywhere; }
	h1 a { color: inherit; text-decoration: none; }
	h1 a:hover { text-decoration: underline; }
	button { border: 0; background: none; color: var(--nt-fg-muted); font: inherit; font-size: var(--nt-text-sm); cursor: pointer; min-block-size: var(--nt-control-sm); }
	button:hover { color: var(--nt-fg); }
	.more { margin: auto; }
	section { display: grid; gap: var(--nt-space-px-48); grid-template-columns: minmax(0, 1fr); }
	.grid { grid-template-columns: repeat(auto-fill, minmax(min(100%, 11.5rem), 1fr)); gap: var(--nt-space-px-8); margin-inline: calc(-1 * var(--nt-space-px-12)); }
	.grid > :global(article) { inline-size: auto; min-inline-size: 0; }
	.grid :global(.title) { display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; line-clamp: 2; white-space: normal; overflow-wrap: anywhere; }
	@media (width <= 40rem) {
		header { margin-block: 0 var(--nt-space-px-24); }
		.tools { inline-size: 100%; justify-content: space-between; }
		.grid { grid-template-columns: repeat(2, minmax(0, 1fr)); }
	}
	@media (pointer: coarse) { button { min-block-size: var(--nt-target-coarse); } }
</style>
