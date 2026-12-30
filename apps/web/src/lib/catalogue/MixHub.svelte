<script lang="ts">
	import '#lib/design/signed-in.css';
	import MixCard from '#lib/catalogue/MixCard.svelte';
	import { playAll } from '#lib/catalogue/play.js';
	import { getAppPlayer } from '#lib/player/appPlayerContext.js';
	import type { Mix } from '#lib/catalogue/mixes-client.js';
	import { mixGroups } from '#lib/catalogue/mixes.js';
	import { loadMixesWhileMounted, mixes } from '#lib/catalogue/mixes.svelte.js';
	import Shelf from '#lib/catalogue/Shelf.svelte';
	import { page } from '$app/state';
	import { signInHref } from '#lib/return-path.js';
	import ErrorReference from '#lib/shell/ErrorReference.svelte';
	import EmptyState from '#lib/ui/EmptyState.svelte';

	const player = getAppPlayer();
	loadMixesWhileMounted();
	const view = $derived(mixes.state);
	const groups = $derived(view.kind === 'ready' ? mixGroups(view.data.mixes) : { daily: [], more: [] });
	const play = (mix: Mix) => mixes.act((session) => playAll(player, mix.tracks, undefined, session));
</script>

<svelte:head><title>Made For You — NNTune</title></svelte:head>

<main class="nt-workbench-page nt-signed-page made" id="main-content" aria-busy={view.kind === 'idle' || view.kind === 'loading'}>
	<h1 class="nt-workbench-title">Made For You</h1>
	{#if view.kind === 'ready'}
		{#if groups.daily.length || groups.more.length}
			{#if groups.daily.length}
				<Shelf title="Daily Mixes" wrap>{#each groups.daily as mix (mix.id)}<MixCard {mix} onplay={() => play(mix)} />{/each}</Shelf>
			{/if}
			{#if groups.more.length}
				<Shelf title="More made for you" wrap>{#each groups.more as mix (mix.id)}<MixCard {mix} onplay={() => play(mix)} />{/each}</Shelf>
			{/if}
		{:else if view.data.reason === 'tailored_off'}
			<EmptyState icon="list-music" title="Your mixes are off" hint="Turn on Tailored recommendations in Privacy to get them." action={{ label: 'Open Privacy', href: '/account/privacy' }} />
		{:else}
			<EmptyState icon="list-music" title="Your mixes will show up here" hint="Play a few songs and we’ll start building them." action={{ label: 'Find songs', href: '/search' }} />
		{/if}
	{:else if view.kind === 'signin'}
		<p class="notice">Sign in to see your mixes. <a href={signInHref(page.url)}>Sign in</a> and we will bring you back.</p>
	{:else if view.kind === 'error'}
		<section class="notice" role="alert">
			<p>Your mixes didn’t load. Something went wrong on our side.</p>
			{#if view.reference}<p><ErrorReference reference={view.reference} /></p>{/if}
			<button type="button" onclick={() => void mixes.load(true)}>Try again</button>
		</section>
	{:else}
		<div class="loading" role="status"><span class="nt-visually-hidden">Loading your mixes</span>{#each { length: 6 } as _}<i class="skeleton"></i>{/each}</div>
	{/if}
</main>

<style>
	.made { display: grid; align-content: start; gap: var(--nt-space-px-24); }
	.made > h1 { margin-block-end: 0; }
	section.notice { display: grid; justify-items: start; gap: var(--nt-space-px-12); margin: 0; padding: 0; border: 0; background: none; }
	.notice p { margin: 0; color: var(--nt-fg-muted); }
	.loading { display: grid; grid-template-columns: repeat(auto-fill, minmax(10rem, 1fr)); gap: var(--nt-space-px-8); }
	.skeleton { display: block; aspect-ratio: 4 / 5; border-radius: var(--nt-radius-pane); background: var(--nt-surface-tint); animation: pulse 1.4s ease-in-out infinite alternate; }
	@keyframes pulse { to { opacity: 0.55; } }
	@media (prefers-reduced-motion: reduce) { .skeleton { animation: none; } }
</style>
