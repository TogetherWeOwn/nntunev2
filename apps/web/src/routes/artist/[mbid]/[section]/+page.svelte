<script lang="ts">
	import { page } from '$app/state';
	import { artistImagePath, isMbid, readArtistSection, type ArtistSection } from '#lib/catalogue/client.js';
	import MediaCard from '#lib/catalogue/MediaCard.svelte';
	import { artAt } from '#lib/library/art.js';
	import { useListenerLoad } from '#lib/listener/index.svelte.js';
	import ErrorReference from '#lib/shell/ErrorReference.svelte';

	const titles = { 'appears-on': 'Appears on', 'fans-also-like': 'Fans also like' } as const;

	const mbid = $derived(page.params.mbid ?? '');
	const name = $derived<ArtistSection['section'] | null>(page.params.section === 'appears-on' || page.params.section === 'fans-also-like' ? page.params.section : null);
	const heading = $derived(name ? titles[name] : 'Artist');

	const sectionLoad = useListenerLoad(
		() => ({ id: mbid, section: name }),
		(owner, { id, section }, signal) => readArtistSection(owner, id, section!, signal),
		{ missingOn404: true, skip: ({ id, section }) => (!isMbid(id) || !section ? 'missing' : false) }
	);
	const view = $derived(sectionLoad.view);
</script>

<svelte:head>
	<title>{view.kind === 'ready' ? `${heading} · ${view.data.artist.name} — NNTune` : `${heading} — NNTune`}</title>
</svelte:head>

<main class="section nt-workbench-page" id="main-content" aria-busy={view.kind === 'loading'}>
	{#if view.kind === 'ready'}
		{@const found = view.data}
		<header>
			<h1>{titles[found.section]}</h1>
			<a href={`/artist/${mbid}`}>{found.artist.name}</a>
		</header>
		{#if found.items.length}
			<div class="grid">
				{#if found.section === 'appears-on'}
					{#each found.items as album (album.mbid)}
						<MediaCard title={album.title} lines={[[album.year, album.type].filter(Boolean).join(' · '), album.artist ?? ''].filter(Boolean)} art={artAt(album.art_url, 250)} href={`/album/${album.mbid}`} />
					{/each}
				{:else}
					{#each found.items as artist (artist.mbid)}
						<MediaCard round title={artist.name} lines={['Artist']} art={artistImagePath(artist.mbid, 250)} href={`/artist/${artist.mbid}`} />
					{/each}
				{/if}
			</div>
		{:else}
			<p class="note">Nothing here yet.</p>
		{/if}
	{:else if view.kind === 'loading'}
		<h1>{heading}</h1>
		<p class="note" role="status">Loading…</p>
	{:else if view.kind === 'error'}
		<h1>Couldn’t load {heading}</h1>
		<p class="note" role="alert">Something went wrong.{#if view.reference} <ErrorReference reference={view.reference} />{/if}</p>
		<button type="button" onclick={sectionLoad.retry}>Try again</button>
	{:else if view.kind === 'signin'}
		<h1>Sign in to see {heading}</h1>
		<p class="note"><a href="/login">Sign in</a></p>
	{:else}
		<h1>Artist not found</h1>
		<p class="note">This artist isn’t in the catalogue. <a href="/search">Search for another</a></p>
	{/if}
</main>

<style>
	.section { display: grid; gap: var(--nt-space-px-16); align-content: start; padding-block: var(--nt-space-px-24) var(--nt-space-px-48); }
	header { display: grid; gap: var(--nt-space-px-4); }
	h1 { margin: 0; font-size: var(--nt-text-3xl); font-weight: var(--nt-weight-display); letter-spacing: -0.02em; }
	header a { color: var(--nt-fg-muted); font-weight: var(--nt-weight-strong); text-decoration: none; }
	header a:hover { text-decoration: underline; }
	.grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(11rem, 1fr)); gap: var(--nt-space-px-8); }
	.grid > :global(.card) { inline-size: auto; }
	.note { margin: 0; color: var(--nt-fg-muted); }
	button { justify-self: start; min-block-size: var(--nt-control-sm); padding: 0 var(--nt-space-px-16); border: 1px solid var(--nt-fg-muted); border-radius: var(--nt-radius-pill); background: transparent; color: var(--nt-fg); font: inherit; cursor: pointer; }
</style>
