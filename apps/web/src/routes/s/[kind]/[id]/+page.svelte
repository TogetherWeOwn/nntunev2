<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { ApiClient } from '#lib/api/client.js';
	import { observeAccountSession } from '#lib/auth-fence.js';
	import RequestButton from '#lib/catalogue/RequestButton.svelte';
	import Icon from '#lib/design/Icon.svelte';
	import { forwardTarget, realPage } from '#lib/share-pages/forward.js';
	import { shareCard, shareMeta } from '#lib/share-pages/meta.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();
	const card = $derived(shareCard(data.kind, data.share));
	const meta = $derived(shareMeta(data.origin, data.kind, data.id, card));
	const open = $derived(realPage(data.kind, data.id));
	const song = $derived(data.kind === 'track');
	const signInHint = $derived(song ? 'Sign in to listen or request this song.' : 'Sign in to listen on NNTune.');

	let missing = $state(false);

	onMount(() => {
		const lifetime = new AbortController();
		const account = observeAccountSession(() => lifetime.abort());
		void (async () => {
			try {
				const owner = await account.capture();
				if (!owner) return;
				const client = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } });
				await client.readSessionBinding(lifetime.signal);
				const to = await forwardTarget(client, data.kind, data.id, page.url.searchParams.get('t'), lifetime.signal);
				if (lifetime.signal.aborted) return;
				if (to) await goto(to, { replaceState: true });
				else missing = true;
			} catch {
				// Signed out or unreachable: the landing already works for a visitor.
			}
		})();
		return () => {
			lifetime.abort();
			account.dispose();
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
		{#if missing && data.share}
			<section class="request" aria-labelledby="request-heading">
				<h2 id="request-heading">This song isn’t in NNTune yet</h2>
				<RequestButton kind="recording" mbid={data.share.mbid} title={data.share.title} label="Request this" />
			</section>
		{:else}
			<p class="hint">{signInHint}</p>
			<div class="nt-public-actions">
				<a class="nt-button" href={open}>Open in NNTune</a>
				<a class="nt-button nt-button--ghost" href="/login">Sign in</a>
			</div>
		{/if}
	</article>
</main>

<style>
	.share { display: grid; justify-items: start; gap: var(--nt-space-px-16); }
	img, .placeholder { inline-size: min(100%, 15rem); block-size: auto; aspect-ratio: 1; border-radius: var(--nt-radius-pane); object-fit: cover; }
	.artist img { border-radius: 50%; }
	.placeholder { display: grid; place-items: center; background: var(--nt-accent); color: var(--nt-accent-fg); }
	hgroup { display: grid; gap: var(--nt-space-px-4); min-inline-size: 0; }
	hgroup p, .hint { margin: 0; color: var(--nt-fg-muted); }
	.request { display: grid; justify-items: start; gap: var(--nt-space-px-12); }
	.request h2 { margin: 0; font-size: var(--nt-text-lg); }
</style>
