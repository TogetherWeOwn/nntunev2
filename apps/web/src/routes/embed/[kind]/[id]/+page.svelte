<script lang="ts">
	import Icon from '#lib/design/Icon.svelte';
	import { shareCard } from '#lib/share-pages/meta.js';
	import { shareUrl } from '#lib/share/target.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();
	const card = $derived(shareCard(data.kind, data.share));
	const listen = $derived(shareUrl(data.origin, { kind: data.kind, id: data.id }));
</script>

<svelte:head>
	<title>{card.title} — NNTune</title>
	<meta name="robots" content="noindex" />
</svelte:head>

<main id="main-content">
	<article>
		{#if card.art}
			<img src={card.art} alt="" width="500" height="500" />
		{:else}
			<span class="placeholder"><Icon name="mark" size={40} /></span>
		{/if}
		<div class="text">
			<h1>{card.title}</h1>
			<p>{card.line}</p>
		</div>
		<footer>
			<span class="wordmark">NNTune</span>
			<a href={listen} target="_blank" rel="noopener">Listen on NNTune</a>
		</footer>
	</article>
</main>

<style>
	/* A transparent iframe over a host with another colour scheme gets an opaque canvas. */
	:global(:root:root) { color-scheme: normal; }
	:global(body) { background: transparent; }

	main { min-block-size: 100dvh; display: grid; }
	article {
		display: grid;
		grid-template: 'cover text' 1fr 'cover footer' auto / auto minmax(0, 1fr);
		gap: var(--nt-space-px-8) var(--nt-space-px-12);
		padding: var(--nt-space-px-12);
		border-radius: var(--nt-radius-dialog);
		background: var(--nt-shell-pane);
		color: var(--nt-fg);
		overflow: hidden;
	}
	img, .placeholder {
		grid-area: cover;
		inline-size: 7.5rem;
		block-size: 7.5rem;
		aspect-ratio: 1;
		border-radius: var(--nt-radius-pane);
		object-fit: cover;
	}
	.placeholder { display: grid; place-items: center; background: var(--nt-accent); color: var(--nt-accent-fg); }
	.text { grid-area: text; align-self: center; display: grid; gap: var(--nt-space-px-4); min-inline-size: 0; }
	h1 {
		margin: 0;
		font-size: var(--nt-text-lg);
		line-height: 1.25;
		display: -webkit-box;
		-webkit-line-clamp: 2;
		line-clamp: 2;
		-webkit-box-orient: vertical;
		overflow: hidden;
		overflow-wrap: anywhere;
	}
	p { margin: 0; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
	footer { grid-area: footer; display: flex; align-items: center; justify-content: space-between; gap: var(--nt-space-px-8); }
	.wordmark { font-size: var(--nt-text-sm); font-weight: var(--nt-weight-display); letter-spacing: -.04em; }
	a {
		padding: var(--nt-space-px-6) var(--nt-space-px-12);
		border-radius: var(--nt-radius-pill);
		background: var(--nt-accent);
		color: var(--nt-accent-fg);
		font-size: var(--nt-text-sm);
		font-weight: var(--nt-weight-strong);
		text-decoration: none;
		white-space: nowrap;
	}
	a:hover { background: color-mix(in srgb, var(--nt-accent) 86%, var(--nt-accent-fg)); }

	@media (max-aspect-ratio: 1/1) {
		article {
			grid-template: 'cover' auto 'text' 1fr 'footer' auto / minmax(0, 1fr);
			align-content: start;
			padding: var(--nt-space-px-16);
		}
		img, .placeholder { inline-size: min(100%, calc(100dvh - 9.5rem)); block-size: auto; justify-self: center; }
	}
</style>
