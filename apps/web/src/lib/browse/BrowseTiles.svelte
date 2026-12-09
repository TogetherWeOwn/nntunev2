<script lang="ts">
	import Icon from '../design/Icon.svelte';
	import { visibleTiles } from './tiles.js';

	let { heading = 'Browse all' }: { heading?: string } = $props();
	const id = $props.id();
</script>

<div role="group" aria-labelledby={id}>
	<h2 {id}>{heading}</h2>
	<ul role="list">
		{#each visibleTiles() as tile (tile.id)}
			<li>
				<a href={tile.href} style:--hue={tile.hue}>
					<span class="title">{tile.title}</span>
					<span class="icon"><Icon name={tile.icon} size={56} /></span>
				</a>
			</li>
		{/each}
	</ul>
</div>

<style>
	h2 { margin: 0 0 var(--nt-space-px-16); font-size: var(--nt-text-2xl); font-weight: var(--nt-weight-strong); }
	ul { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(100%, 10rem), 1fr)); gap: var(--nt-space-px-16); margin: 0; padding: 0; list-style: none; }
	a {
		--tile: var(--nt-accent);
		position: relative; display: block; overflow: hidden; box-sizing: border-box; min-block-size: 7.5rem; padding: var(--nt-space-px-16);
		border-radius: var(--nt-radius-pane); background: var(--tile); color: var(--nt-accent-fg); text-decoration: none;
		transition: transform var(--nt-dur-fade) ease-out;
	}
	@supports (color: oklch(from red l c h)) {
		a { --tile: oklch(from var(--nt-accent) 0.42 0.13 calc(h + var(--hue))); color: oklch(from var(--tile) 0.98 0.01 h); }
	}
	a:hover { transform: scale(1.02); }
	a:focus-visible { outline: var(--nt-focus-ring-width) solid var(--nt-focus-ring); outline-offset: var(--nt-focus-ring-offset); }
	.title { position: relative; display: block; max-inline-size: 85%; font-size: var(--nt-text-xl); font-weight: var(--nt-weight-display); letter-spacing: -0.02em; line-height: var(--nt-leading-sm); overflow-wrap: anywhere; }
	.icon { position: absolute; inset: auto calc(-1 * var(--nt-space-px-8)) calc(-1 * var(--nt-space-px-4)) auto; display: grid; opacity: 0.35; transform: rotate(25deg); }
	@media (width <= 50rem) { .title { font-size: var(--nt-text-lg); } }
	@media (prefers-reduced-motion: reduce) { a:hover { transform: none; } }
</style>
