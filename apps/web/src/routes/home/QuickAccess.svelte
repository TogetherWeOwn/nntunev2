<script lang="ts">
	import Icon from '#lib/design/Icon.svelte';
	import Artwork from '#lib/player/Artwork.svelte';
	import type { Tile } from './quick-access.js';

	let { tiles }: { tiles: readonly Tile[] } = $props();
</script>

<ul class="grid" role="list" aria-label="Quick access">
	{#each tiles as tile (tile.key)}
		<li>
			<a class="tile" href={tile.href}>
				{#if tile.liked}
					<span class="art liked" aria-hidden="true"><Icon name="heart-filled" size={24} /></span>
				{:else}
					<span class="thumb" aria-hidden="true"><Artwork src={tile.art} class={tile.round ? 'art round' : 'art'} /></span>
				{/if}
				<span class="name">{tile.title}</span>
			</a>
		</li>
	{/each}
</ul>

<style>
	.grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(100%, 15rem), 1fr)); gap: var(--nt-space-px-8); margin: 0; padding: 0; list-style: none; }
	.tile { display: flex; align-items: center; gap: var(--nt-space-px-12); overflow: hidden; border-radius: var(--nt-radius-pane); background: var(--nt-surface-tint); color: var(--nt-fg); font-weight: var(--nt-weight-strong); text-decoration: none; transition: background var(--nt-dur-fade) ease-out; }
	.tile:hover, .tile:focus-visible { background: var(--nt-surface-tint-hover); }
	.thumb { display: flex; flex: none; }
	.tile :global(.art) { flex: none; inline-size: 3.5rem; block-size: 3.5rem; object-fit: cover; }
	.tile :global(.round) { border-radius: 50%; }
	.liked { display: grid; place-items: center; background: linear-gradient(135deg, var(--nt-accent), var(--nt-surface-hover)); color: var(--nt-accent-fg); }
	.name { display: -webkit-box; overflow: hidden; padding-inline-end: var(--nt-space-px-12); line-clamp: 2; -webkit-line-clamp: 2; -webkit-box-orient: vertical; }
	@media (width <= 40rem) { .grid { grid-template-columns: repeat(2, minmax(0, 1fr)); } .name { font-size: var(--nt-text-sm); } }
</style>
