<script lang="ts">
	import type { Snippet } from 'svelte';

	let { title, href, controls, wrap = false, children }: { title: string; href?: string; controls?: Snippet; /** Lay the cards out as a wrapping grid instead of one scrolling row. */ wrap?: boolean; children: Snippet } = $props();
	const id = $props.id();
</script>

<section class="shelf" aria-labelledby={id}>
	<header>
		<h2 {id}>{title}</h2>
		{#if href}<a {href} aria-label={`Show all ${title}`}>Show all</a>{/if}
	</header>
	{@render controls?.()}
	<div class="row" class:wrap>{@render children()}</div>
</section>

<style>
	section.shelf { display: grid; gap: var(--nt-space-px-8); margin: 0; padding: 0; border: 0; background: none; }
	header { display: flex; align-items: baseline; justify-content: space-between; gap: var(--nt-space-px-16); }
	h2 { margin: 0; font-size: var(--nt-text-2xl); font-weight: var(--nt-weight-strong); }
	header a { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); text-decoration: none; }
	header a:hover { text-decoration: underline; }
	.row { display: flex; gap: var(--nt-space-px-8); margin-inline: calc(-1 * var(--nt-space-px-12)); padding-inline: var(--nt-space-px-12); overflow-x: auto; scroll-snap-type: x proximity; scroll-padding-inline: var(--nt-space-px-12); scrollbar-width: none; }
	.row::-webkit-scrollbar { display: none; }
	.row > :global(*) { flex: none; scroll-snap-align: start; }
	.row.wrap { display: grid; grid-template-columns: repeat(auto-fill, minmax(10rem, 1fr)); overflow: visible; }
	.row.wrap > :global(*) { inline-size: auto; }
</style>
