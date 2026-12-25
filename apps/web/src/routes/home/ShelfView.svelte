<script lang="ts">
	import '#lib/design/signed-in.css';
	import { onDestroy } from 'svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { ApiClient, ApiError } from '#lib/api/client.js';
	import { observeAccountSession } from '#lib/auth-fence.js';
	import { artistImagePath } from '#lib/catalogue/client.js';
	import MediaCard from '#lib/catalogue/MediaCard.svelte';
	import { artAt, libraryArt } from '#lib/library/art.js';
	import { libraryItemKey, toLibraryItems, type LibraryItem } from '#lib/library/cache.js';
	import { loadCollections, type Collection } from '#lib/library/collections.js';
	import { displayArtist, displayTitle } from '#lib/library/order.js';
	import { albumHref, SHELVES, trackHref, type ShelfId } from './links.js';

	let { shelf }: { shelf: ShelfId } = $props();

	type View = { kind: 'loading' | 'sign-in' | 'error' | 'unsupported' } | { kind: 'tracks'; items: LibraryItem[] } | { kind: 'collections'; rows: Collection[] };
	let view = $state.raw<View>({ kind: 'loading' });
	let abort: AbortController | undefined;
	const account = observeAccountSession(() => { abort?.abort(); view = { kind: 'sign-in' }; });
	onDestroy(() => { abort?.abort(); account.dispose(); });

	async function load(which: ShelfId) {
		abort?.abort();
		const { signal } = (abort = new AbortController());
		view = { kind: 'loading' };
		try {
			const owner = await account.capture();
			if (signal.aborted) return;
			if (!owner) return void (view = { kind: navigator.locks ? 'error' : 'unsupported' });
			const client = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, signal, session: { owner } });
			const next: View = which === 'library'
				? { kind: 'tracks', items: toLibraryItems(await client.get<unknown>('/v1/library')) ?? [] }
				: { kind: 'collections', rows: await loadCollections(client, which) };
			if (!signal.aborted) view = next;
		} catch (cause) {
			if (!signal.aborted) view = { kind: cause instanceof ApiError && cause.status === 401 ? 'sign-in' : 'error' };
		}
	}

	$effect(() => void load(shelf));
</script>

<svelte:head>
	<title>{SHELVES[shelf]} — NNTune</title>
</svelte:head>

<main class="nt-workbench-page nt-signed-page shelf" id="main-content">
	<h1 class="nt-workbench-title">{SHELVES[shelf]}</h1>

	{#if view.kind === 'loading'}
		<p role="status">Loading your library…</p>
	{:else if view.kind === 'sign-in'}
		<p><a href="/login">Sign in</a> to see your library.</p>
	{:else if view.kind === 'unsupported'}
		<p role="status">Your library requires a browser with Web Locks support.</p>
	{:else if view.kind === 'error'}
		<p role="alert">Could not load your library.</p>
		<button type="button" onclick={() => void load(shelf)}>Retry</button>
	{:else if view.kind === 'tracks' && view.items.length > 0}
		<div class="grid">
			{#each view.items as item (libraryItemKey(item))}
				<MediaCard title={displayTitle(item)} lines={displayArtist(item) ? [displayArtist(item) ?? ''] : []} art={libraryArt(item, 250)} href={trackHref(item)} />
			{/each}
		</div>
	{:else if view.kind === 'collections' && view.rows.length > 0}
		<div class="grid">
			{#each view.rows as row (row.id)}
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
