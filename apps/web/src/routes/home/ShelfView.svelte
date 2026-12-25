<script lang="ts">
	import '#lib/design/signed-in.css';
	import { artistImagePath } from '#lib/catalogue/client.js';
	import MediaCard from '#lib/catalogue/MediaCard.svelte';
	import { artAt, libraryArt } from '#lib/library/art.js';
	import { libraryItemKey, toLibraryItems, type LibraryItem } from '#lib/library/cache.js';
	import { loadCollections, type Collection } from '#lib/library/collections.js';
	import { displayArtist, displayTitle } from '#lib/library/order.js';
	import { useListenerLoad } from '#lib/listener/index.svelte.js';
	import { albumHref, SHELVES, trackHref, type ShelfId } from './links.js';

	let { shelf }: { shelf: ShelfId } = $props();

	type ShelfData = { kind: 'tracks'; items: LibraryItem[] } | { kind: 'collections'; rows: Collection[] };
	const loaded = useListenerLoad<ShelfId, ShelfData>(
		() => shelf,
		async (owner, which, signal) => which === 'library'
			? { kind: 'tracks', items: toLibraryItems(await owner.api.get<unknown>('/v1/library', undefined, signal)) ?? [] }
			: { kind: 'collections', rows: await loadCollections(owner.api, which, signal) },
		{ unsupportedWithoutLocks: true }
	);
	const view = $derived(loaded.view);
</script>

<svelte:head>
	<title>{SHELVES[shelf]} — NNTune</title>
</svelte:head>

<main class="nt-workbench-page nt-signed-page shelf" id="main-content">
	<h1 class="nt-workbench-title">{SHELVES[shelf]}</h1>

	{#if view.kind === 'loading'}
		<p role="status">Loading your library…</p>
	{:else if view.kind === 'signin'}
		<p><a href="/login">Sign in</a> to see your library.</p>
	{:else if view.kind === 'unsupported'}
		<p role="status">Your library requires a browser with Web Locks support.</p>
	{:else if view.kind === 'error'}
		<p role="alert">Could not load your library.</p>
		<button type="button" onclick={loaded.retry}>Retry</button>
	{:else if view.kind === 'ready' && view.data.kind === 'tracks' && view.data.items.length > 0}
		<div class="grid">
			{#each view.data.items as item (libraryItemKey(item))}
				<MediaCard title={displayTitle(item)} lines={displayArtist(item) ? [displayArtist(item) ?? ''] : []} art={libraryArt(item, 250)} href={trackHref(item)} />
			{/each}
		</div>
	{:else if view.kind === 'ready' && view.data.kind === 'collections' && view.data.rows.length > 0}
		<div class="grid">
			{#each view.data.rows as row (row.id)}
				{#if row.kind === 'Album'}
					<MediaCard title={row.title} lines={[row.creator]} art={artAt(row.artPath, 250)} color={row.color} href={albumHref(row)}
					save={row.releaseGroupMbid ? { kind: 'album', id: row.releaseGroupMbid, title: row.title, subtitle: row.creator, artPath: row.artPath } : undefined} />
				{:else}
					<MediaCard title={row.title} lines={['Artist']} art={artistImagePath(row.id, 250)} href={`/artist/${row.id}`} round
					save={{ kind: 'artist', id: row.id, title: row.title, subtitle: 'Artist', artPath: artistImagePath(row.id, 250) }} />
				{/if}
			{/each}
		</div>
	{:else}
		<p class="nt-signed-empty">Nothing here yet. <a href="/search">Find songs</a> to build your library.</p>
	{/if}
</main>

<style>
	.shelf { display: grid; align-content: start; gap: var(--nt-space-px-24); }
	.shelf > :global(*) { margin-block: 0; }
	.grid { display: grid; grid-template-columns: repeat(auto-fill, 11rem); gap: var(--nt-space-px-8); margin-inline: calc(-1 * var(--nt-space-px-12)); }
</style>
