<script lang="ts">
	import { artAt } from '../library/art.js';
	import Artwork from '../player/Artwork.svelte';
	import { cardId } from './artist-view.svelte.js';
	import type { CatalogueAlbum } from './client.js';

	let { album }: { album: CatalogueAlbum } = $props();
	const id = $props.id();
</script>

<section class="latest" aria-labelledby={id}>
	<Artwork src={artAt(album.art_url, 250)} sizes="6rem" alt="" class="image" />
	<div>
		<h2 id={id}>Latest release</h2>
		<a href={`/album/${cardId(album)}`}>{album.title}</a>
		<p>{[album.year, album.type].filter(Boolean).join(' · ')}</p>
	</div>
</section>

<style>
	.latest { position: relative; display: flex; align-items: center; gap: var(--nt-space-px-16); inline-size: fit-content; max-inline-size: 100%; padding: var(--nt-space-px-12); border-radius: var(--nt-radius-pane); background: var(--nt-surface-tint); transition: background var(--nt-dur-fade) ease-out; }
	.latest:hover, .latest:focus-within { background: var(--nt-surface-tint-hover); }
	.latest :global(.image) { flex: none; inline-size: 6rem; block-size: 6rem; object-fit: cover; border-radius: var(--nt-radius-md); }
	h2 { margin: 0; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); }
	a { color: var(--nt-fg); font-size: var(--nt-text-xl); font-weight: var(--nt-weight-strong); text-decoration: none; overflow-wrap: anywhere; }
	a::after { content: ''; position: absolute; inset: 0; }
	a:hover { text-decoration: underline; }
	p { margin: 0; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
</style>
