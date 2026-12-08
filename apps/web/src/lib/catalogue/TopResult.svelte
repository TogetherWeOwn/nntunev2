<script lang="ts">
	import Artwork from '../player/Artwork.svelte';

	let { title, label, art, href, round = false }: { title: string; label: string; art: string | null; href: string; round?: boolean } = $props();
</script>

<article class="top" class:round>
	<Artwork src={art} sizes="5.75rem" alt={`${title} artwork`} class="image" />
	<a class="title" {href}>{title}</a>
	<p class="label">{label}</p>
</article>

<style>
	.top { position: relative; display: grid; align-content: start; gap: var(--nt-space-px-4); min-block-size: 14rem; padding: var(--nt-space-px-20); border-radius: var(--nt-radius-pane); background: var(--nt-surface-tint); transition: background var(--nt-dur-fade) ease-out; }
	.top:hover, .top:focus-within { background: var(--nt-surface-tint-hover); }
	.top :global(.image) { inline-size: 5.75rem; block-size: 5.75rem; margin-block-end: var(--nt-space-px-16); object-fit: cover; border-radius: var(--nt-radius-pane); box-shadow: 0 8px 24px rgb(0 0 0 / 0.35); }
	.round :global(.image) { border-radius: 50%; }
	.title { overflow: hidden; color: var(--nt-fg); font-size: var(--nt-text-3xl); font-weight: var(--nt-weight-display); line-height: var(--nt-leading-3xl); text-decoration: none; text-overflow: ellipsis; white-space: nowrap; }
	.title::after { content: ''; position: absolute; inset: 0; }
	.title:focus-visible { outline-offset: -2px; }
	.label { margin: 0; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
</style>
