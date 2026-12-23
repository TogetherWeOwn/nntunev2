<script lang="ts">
	import { page } from '$app/state';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { ApiClient, ApiError } from '#lib/api/client.js';
	import { artistImagePath, isMbid, readArtistSection, type ArtistSection } from '#lib/catalogue/client.js';
	import MediaCard from '#lib/catalogue/MediaCard.svelte';
	import { artAt } from '#lib/library/art.js';
	import ErrorReference from '#lib/shell/ErrorReference.svelte';

	type View = { kind: 'loading' } | { kind: 'missing' } | { kind: 'error'; reference?: string } | { kind: 'ready'; section: ArtistSection };
	const titles = { 'appears-on': 'Appears on', 'fans-also-like': 'Fans also like' } as const;

	const mbid = $derived(page.params.mbid ?? '');
	const name = $derived<ArtistSection['section'] | null>(page.params.section === 'appears-on' || page.params.section === 'fans-also-like' ? page.params.section : null);
	const heading = $derived(name ? titles[name] : 'Artist');
	let view = $state.raw<View>({ kind: 'loading' });
	let attempt = $state(0);

	$effect(() => {
		void attempt;
		const [id, section] = [mbid, name];
		if (!isMbid(id) || !section) return void (view = { kind: 'missing' });
		view = { kind: 'loading' };
		const abort = new AbortController();
		readArtistSection(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL }), id, section, abort.signal).then(
			(loaded) => { if (!abort.signal.aborted) view = { kind: 'ready', section: loaded }; },
			(cause) => {
				if (abort.signal.aborted) return;
				view = cause instanceof ApiError && cause.status === 404 ? { kind: 'missing' }
					: { kind: 'error', reference: cause instanceof ApiError ? cause.requestId : undefined };
			}
		);
		return () => abort.abort();
	});
</script>

<svelte:head>
	<title>{view.kind === 'ready' ? `${heading} · ${view.section.artist.name} — NNTune` : `${heading} — NNTune`}</title>
</svelte:head>

<main class="section nt-workbench-page" id="main-content" aria-busy={view.kind === 'loading'}>
	{#if view.kind === 'ready'}
		{@const found = view.section}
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
		<button type="button" onclick={() => attempt++}>Try again</button>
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
