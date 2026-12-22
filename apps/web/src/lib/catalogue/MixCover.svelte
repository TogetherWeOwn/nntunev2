<script lang="ts">
	import Artwork from '../player/Artwork.svelte';
	import type { Mix } from './mixes-client.js';
	import { mixCovers, mixTint } from './mixes.js';

	let { mix, sizes = '9.5rem' }: { mix: Mix; sizes?: string } = $props();
	const covers = $derived(mixCovers(mix, 250));
	const tint = $derived(mixTint(mix.id));
</script>

<div class="tile" aria-hidden="true" style:--angle="{tint.angle}deg" style:--strength="{tint.strength}%">
	{#if covers.length === 4}
		<div class="mosaic">{#each covers as src (src)}<Artwork {src} {sizes} />{/each}</div>
	{:else if covers.length}
		<Artwork src={covers[0]} {sizes} class="single" />
	{/if}
	<span class="name">{mix.title}</span>
</div>

<style>
	.tile { position: relative; display: grid; inline-size: 100%; block-size: 100%; overflow: hidden; border-radius: inherit; container-type: inline-size; background: linear-gradient(var(--angle), color-mix(in srgb, var(--nt-accent) var(--strength), #000), color-mix(in srgb, var(--nt-accent) 25%, #000)); }
	.mosaic { display: grid; grid-template-columns: 1fr 1fr; }
	.mosaic :global(img) { inline-size: 100%; object-fit: cover; }
	.tile :global(.single) { position: absolute; inset: 0; inline-size: 100%; block-size: 100%; object-fit: cover; }
	.name { position: absolute; inset: auto 0 0; padding: 38% var(--nt-space-px-12) var(--nt-space-px-8) var(--nt-space-px-12); background: linear-gradient(to top, color-mix(in srgb, var(--nt-accent) var(--strength), #000) 35%, transparent); color: #fff; font-size: clamp(0.875rem, 9cqi, 2rem); font-weight: var(--nt-weight-display); line-height: 1.1; letter-spacing: -0.02em; text-shadow: 0 1px 2px rgb(0 0 0 / 0.4); overflow-wrap: anywhere; }
</style>
