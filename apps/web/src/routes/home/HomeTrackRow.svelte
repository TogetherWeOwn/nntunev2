<script lang="ts">
	import { formatDuration } from '#lib/format.js';
	import { libraryArt } from '#lib/library/art.js';
	import type { LibraryItem } from '#lib/library/cache.js';
	import { displayArtist, displayTitle } from '#lib/library/order.js';
	import Artwork from '#lib/player/Artwork.svelte';
	import Icon from '#lib/design/Icon.svelte';

	let {
		item,
		href,
		liked = false
	}: { item: LibraryItem; href: string; liked?: boolean } = $props();
	const duration = $derived(
		typeof item.duration_ms === 'number' &&
			Number.isFinite(item.duration_ms) &&
			item.duration_ms > 0
			? formatDuration(item.duration_ms / 1000)
			: null
	);
</script>

<a {href} class="track-row">
	<span class="cover" aria-hidden="true"><Artwork src={libraryArt(item, 250)} /></span>
	<span class="metadata">
		<strong>{displayTitle(item)}</strong>
		{#if displayArtist(item)}<small>{displayArtist(item)}</small>{/if}
	</span>
	{#if liked}<span class="liked" aria-hidden="true"><Icon name="heart-filled" size={15} /></span>
	{:else if duration}<small>{duration}</small>{/if}
	<Icon name="play" size={15} />
</a>

<style>
	.track-row {
		display: grid;
		grid-template-columns: 2.4rem minmax(0, 1fr) auto auto;
		align-items: center;
		gap: 0.6rem;
		padding: 0.36rem 0.62rem;
		color: var(--nt-fg);
		text-decoration: none;
	}
	.track-row:hover {
		background: var(--nt-surface-hover);
	}
	.track-row:focus-visible {
		outline-offset: -2px;
	}
	.cover :global(img),
	.cover :global([data-testid='track-artwork-fallback']) {
		display: block;
		inline-size: 100%;
		aspect-ratio: 1;
		border-radius: 0.35rem;
		object-fit: cover;
	}
	.metadata {
		display: grid;
		min-inline-size: 0;
	}
	strong,
	small {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	strong {
		font-size: 0.83rem;
	}
	small {
		color: var(--nt-fg-muted);
		font-size: 0.75rem;
	}
	.liked {
		display: grid;
		place-items: center;
		inline-size: 1.65rem;
		aspect-ratio: 1;
		border-radius: 50%;
		background: var(--nt-accent-tint);
		color: var(--nt-accent);
	}
</style>
