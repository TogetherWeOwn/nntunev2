<script lang="ts">
	import { onMount } from 'svelte';
	import { page } from '$app/state';
	import Icon from '#lib/design/Icon.svelte';
	import { signInHref } from '#lib/return-path.js';
	import type { MissingShare } from '#lib/share-pages/signed-in.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();
	const { card, meta, open } = $derived(data);
	const song = $derived(data.kind === 'track');
	const signInHint = $derived(song ? 'Sign in to listen or request this song.' : 'Sign in to listen on NNTune.');

	let missing = $state.raw<MissingShare>();

	onMount(() => {
		const lifetime = new AbortController();
		const stop = import('#lib/share-pages/signed-in.js').then(({ forwardSignedIn }) =>
			forwardSignedIn(data.kind, data.id, page.url.searchParams.get('t'), lifetime.signal, (found) => (missing = found)));
		return () => {
			lifetime.abort();
			void stop.then((dispose) => dispose?.());
		};
	});
</script>

<svelte:head>
	<title>{meta.title}</title>
	{#each meta.named as [name, content] (name)}<meta {name} {content} />{/each}
	<link rel="canonical" href={meta.canonical} />
	{#each meta.og as [property, content] (property)}<meta {property} {content} />{/each}
</svelte:head>

<main class="nt-public-container nt-public-page nt-public-page--narrow" id="main-content">
	<article class="nt-public-card share" class:artist={data.kind === 'artist'}>
		{#if card.art}
			<img src={card.art} alt="" width="500" height="500" />
		{:else}
			<span class="placeholder"><Icon name="mark" size={48} /></span>
		{/if}
		<hgroup>
			<h1>{card.title}</h1>
			<p>{card.line}</p>
		</hgroup>
		{#if missing?.hidden}
			<section class="request" aria-labelledby="request-heading">
				<h2 id="request-heading">This song isn’t in NNTune yet</h2>
				<p class="hint">You’ve chosen to hide songs we don’t have. <a href="/settings">Change this in Settings</a></p>
			</section>
		{:else if missing && data.mbid && data.title}
			<section class="request" aria-labelledby="request-heading">
				<h2 id="request-heading">This song isn’t in NNTune yet</h2>
				{#await import('#lib/catalogue/RequestButton.svelte') then { default: RequestButton }}
					<RequestButton kind="recording" mbid={data.mbid} release={missing.release} place={missing.place} title={data.title} label="Request this" compactOnMobile={false} />
				{/await}
			</section>
		{:else}
			<p class="hint">{signInHint}</p>
			<div class="nt-public-actions">
				<a class="nt-button" href={open}>Open in NNTune</a>
				<a class="nt-button nt-button--ghost" href={signInHref({ pathname: open, search: '' })}>Sign in</a>
			</div>
		{/if}
	</article>
</main>

<style>
	:global(.nt-public-topbar):has(+ main .request) :global(a[href="/login"]) { display: none; }
	.share { display: grid; justify-items: start; gap: var(--nt-space-px-16); }
	img, .placeholder { inline-size: min(100%, 15rem); block-size: auto; aspect-ratio: 1; border-radius: var(--nt-radius-pane); object-fit: cover; }
	.artist img { border-radius: 50%; }
	.placeholder { display: grid; place-items: center; background: var(--nt-accent); color: var(--nt-accent-fg); }
	hgroup { display: grid; gap: var(--nt-space-px-4); min-inline-size: 0; }
	hgroup p, .hint { margin: 0; color: var(--nt-fg-muted); }
	.request { display: grid; justify-items: start; gap: var(--nt-space-px-12); }
	.request h2 { margin: 0; font-size: var(--nt-text-lg); }
</style>
