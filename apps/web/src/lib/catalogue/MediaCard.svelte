<script lang="ts">
	import Icon from '../design/Icon.svelte';
	import Artwork from '../player/Artwork.svelte';
	import type { TrackRequestKind } from '../api/client.js';
	import RequestButton from './RequestButton.svelte';

	let { title, lines = [], art, color = null, href, round = false, available = true, onplay, request }: {
		title: string; lines?: readonly string[]; art: string | null; color?: string | null; href: string; round?: boolean; available?: boolean;
		onplay?: () => void; request?: { kind: TrackRequestKind; mbid: string };
	} = $props();
</script>

<article class="card" class:round>
	<div class="art">
		<Artwork src={art} {color} sizes="9.5rem" alt={`${title} artwork`} class="image" />
		{#if !available}<span class="chip">Not in catalogue</span>{/if}
		<div class="action">
			{#if available && onplay}
				<button type="button" class="play" aria-label={`Play ${title}`} onclick={onplay}><Icon name="play" size={20} /></button>
			{:else if !available && request}
				<RequestButton {...request} {title} round />
			{/if}
		</div>
	</div>
	<a class="title" {href}>{title}</a>
	{#each lines.slice(0, 2) as line}<p class="line">{line}</p>{/each}
</article>

<style>
	.card { position: relative; display: grid; align-content: start; gap: var(--nt-space-px-4); inline-size: 11rem; padding: var(--nt-space-px-12); border-radius: var(--nt-radius-pane); transition: background var(--nt-dur-fade) ease-out; }
	.card:hover, .card:focus-within { background: var(--nt-surface-hover); }
	.art { position: relative; margin-block-end: var(--nt-space-px-8); aspect-ratio: 1; }
	.art :global(.image) { inline-size: 100%; block-size: 100%; object-fit: cover; border-radius: var(--nt-radius-pane); box-shadow: 0 8px 24px rgb(0 0 0 / 0.35); }
	.round .art :global(.image) { border-radius: 50%; }
	.title { overflow: hidden; color: var(--nt-fg); font-size: var(--nt-text-base); font-weight: var(--nt-weight-strong); line-height: var(--nt-leading-base); min-block-size: 1lh; text-decoration: none; text-overflow: ellipsis; white-space: nowrap; }
	.title::after { content: ''; position: absolute; inset: 0; }
	.title:hover { text-decoration: underline; }
	.title:focus-visible { outline-offset: -2px; }
	.line { display: -webkit-box; margin: 0; overflow: hidden; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); line-height: var(--nt-leading-sm); min-block-size: 1lh; line-clamp: 2; -webkit-line-clamp: 2; -webkit-box-orient: vertical; }
	.chip { position: absolute; inset: var(--nt-space-px-8) auto auto var(--nt-space-px-8); padding: var(--nt-space-px-2) var(--nt-space-px-8); border-radius: var(--nt-radius-pill); background: rgb(0 0 0 / 0.7); color: #fff; font-size: var(--nt-text-xs); }
	.action { position: absolute; z-index: 1; inset: auto var(--nt-space-px-8) var(--nt-space-px-8) auto; opacity: 0; transform: translateY(8px); transition: opacity var(--nt-dur-panel) var(--nt-ease-enter), transform var(--nt-dur-panel) var(--nt-ease-enter); }
	.card:hover .action, .card:focus-within .action { opacity: 1; transform: none; }
	.card button.play { display: grid; place-items: center; inline-size: var(--nt-control); block-size: var(--nt-control); min-block-size: 0; padding: 0; border: 0; border-radius: 50%; background: var(--nt-accent); color: var(--nt-accent-fg); box-shadow: 0 8px 8px rgb(0 0 0 / 0.3); cursor: pointer; }
	.card button.play:hover { transform: scale(1.04); }
	@media (hover: none) { .action { display: none; } }
	@media (prefers-reduced-motion: reduce) { .action { transform: none; } }
</style>
