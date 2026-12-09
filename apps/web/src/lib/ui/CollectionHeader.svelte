<script lang="ts">
	/**
	 * The big header of a collection page (album, playlist, Liked Songs, artist, track): a cover, an
	 * eyebrow, a huge title and a meta line, over a gradient that runs from the cover's dominant
	 * colour, sampled on a canvas, down to the pane. It falls back to the accent tint when the cover
	 * cannot be read (no cover, still loading, or a cross-origin image without CORS headers).
	 *
	 * eyebrow  "Playlist", "Album", "Single", "Song"
	 * title    the collection's name
	 * artUrl   cover URL; `round` crops it to a circle (artists)
	 * cover    replaces the cover, e.g. the Liked Songs heart tile; no colour is sampled then, and
	 *          `tint` can pick the gradient's colour instead (any CSS colour)
	 * name     replaces the title text inside the heading, e.g. the playlist rename field
	 * meta     the meta line: owner or artist, year, "N songs, H hr M min"; the parts get "·" between
	 */
	import type { Snippet } from 'svelte';
	import Icon from '../design/Icon.svelte';
	import Artwork from '../player/Artwork.svelte';
	import { sampleCoverColour } from './cover-colour.js';

	let { eyebrow, title, artUrl = null, round = false, cover, tint, name, meta, description, onedit, editLabel = 'Edit details' }: {
		eyebrow: string; title: string; artUrl?: string | null; round?: boolean;
		cover?: Snippet; tint?: string; name?: Snippet; meta?: Snippet; description?: string; onedit?: () => void; editLabel?: string;
	} = $props();

	let sampled = $state<string | null>(null);
	const colour = $derived(tint ?? sampled ?? 'var(--nt-accent)');
	const size = $derived(title.length > 40 ? 'long' : title.length > 20 ? 'medium' : 'short');

	$effect(() => {
		const src = artUrl;
		sampled = null;
		if (!src) return;
		const abort = new AbortController();
		void sampleCoverColour(src, abort.signal).then((found) => { if (!abort.signal.aborted) sampled = found; });
		return () => abort.abort();
	});
</script>

<header class="collection" style:--hero={colour}>
	{#snippet face()}
		{#if cover}{@render cover()}{:else}<Artwork src={artUrl} sizes="(max-width: 40rem) 15rem, 14.5rem" eager alt="" class="image" />{/if}
	{/snippet}
	<!-- <svelte:element> costs every first load more than two tags do -->
	{#if onedit}
		<button type="button" class="cover edit" class:round aria-label={editLabel} onclick={onedit}>{@render face()}<span class="hover">{editLabel}</span></button>
	{:else}
		<div class="cover" class:round>{@render face()}</div>
	{/if}
	<div class="head">
		<p class="eyebrow">{eyebrow}</p>
		<h1 class={size}>{#if name}{@render name()}{:else if onedit}<button type="button" class="title-edit" onclick={onedit}>{title}</button>{:else}{title}{/if}</h1>
		{#if description}<p class="description">{description}</p>{/if}
		{#if meta}<p class="meta">{@render meta()}</p>{/if}
	</div>
</header>

<style>
	.collection { position: relative; isolation: isolate; display: grid; grid-template-columns: 14.5rem minmax(0, 1fr); align-items: end; gap: var(--nt-space-px-24); }
	.collection::before { content: ''; position: absolute; z-index: -1; inset-block: -1.9rem -1.5rem; inset-inline: calc(-1 * var(--nt-workbench-gutter)); background: linear-gradient(to bottom, color-mix(in srgb, var(--hero) 55%, var(--nt-shell-pane)), var(--nt-shell-pane)); }
	.cover { inline-size: 14.5rem; aspect-ratio: 1; border-radius: var(--nt-radius-sm); overflow: hidden; box-shadow: 0 16px 24px rgb(0 0 0 / 0.3), 0 6px 8px rgb(0 0 0 / 0.2); }
	.cover.round { border-radius: 50%; }
	.cover.edit { position: relative; display: block; padding: 0; border: 0; background: none; color: inherit; cursor: pointer; }
	.hover { position: absolute; inset: 0; display: grid; place-content: center; justify-items: center; gap: var(--nt-space-px-8); background: rgb(0 0 0 / 0.6); color: #fff; font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); opacity: 0; }
	.cover.edit:is(:hover, :focus-visible) .hover { opacity: 1; }
	.cover.edit:focus-visible, .title-edit:focus-visible { outline: 2px solid var(--nt-focus-ring); outline-offset: 2px; }
	h1 button.title-edit { min-block-size: 0; max-inline-size: 100%; padding: 0; justify-content: flex-start; border: 0; background: none; color: inherit; font: inherit; letter-spacing: inherit; line-height: inherit; text-align: inherit; cursor: pointer; overflow: hidden; overflow-wrap: anywhere; display: -webkit-box; line-clamp: 2; -webkit-line-clamp: 2; -webkit-box-orient: vertical; }
	.description { margin: 0; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); overflow-wrap: anywhere; display: -webkit-box; line-clamp: 2; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; }
	.cover :global(.image), .cover > :global(*:not(.hover)) { inline-size: 100%; block-size: 100%; object-fit: cover; }
	.head { display: grid; gap: var(--nt-space-px-8); min-inline-size: 0; }
	.eyebrow, .meta { margin: 0; font-size: var(--nt-text-sm); }
	.eyebrow { font-weight: var(--nt-weight-strong); }
	h1 { margin: 0; overflow: hidden; overflow-wrap: anywhere; font-weight: var(--nt-weight-display); letter-spacing: -0.04em; line-height: var(--nt-leading-display); display: -webkit-box; line-clamp: 2; -webkit-line-clamp: 2; -webkit-box-orient: vertical; }
	h1.short { font-size: clamp(2.25rem, 1rem + 5.2vw, 5.5rem); }
	h1.medium { font-size: clamp(2rem, 1rem + 3.4vw, 3.75rem); }
	h1.long { font-size: clamp(1.75rem, 1rem + 2vw, 2.5rem); }
	.meta { display: flex; flex-wrap: wrap; align-items: center; gap: var(--nt-space-px-4) var(--nt-space-px-8); }
	.meta > :global(* + *)::before { content: '·'; margin-inline-end: var(--nt-space-px-8); }
	.meta :global(a) { color: var(--nt-fg); font-weight: var(--nt-weight-strong); text-decoration: none; }
	.meta :global(a:hover) { text-decoration: underline; }
	@media (width <= 56rem) { .collection { grid-template-columns: 10rem minmax(0, 1fr); } .cover { inline-size: 10rem; } }
	@media (width <= 40rem) {
		.collection { grid-template-columns: minmax(0, 1fr); justify-items: center; text-align: center; }
		.collection::before { inset-block-start: -1.12rem; inset-inline: -0.85rem; }
		.cover { inline-size: 15rem; }
		.meta { justify-content: center; }
	}
</style>
